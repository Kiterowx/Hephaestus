use super::{
    Composer, Request, execute, fonts, identify, is_ass, media_command, package_request,
    read_ass_text, resolve, session,
};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    sync::LazyLock,
};

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tagged {
    pub group: String,
    pub series: String,
    #[serde(default)]
    pub episode: String,
    #[serde(default)]
    pub credit: String,
    #[serde(default)]
    pub bd: bool,
}

const RENDER_KEYS: [&str; 11] = [
    "scripttype",
    "collisions",
    "playresx",
    "playresy",
    "layoutresx",
    "layoutresy",
    "timer",
    "wrapstyle",
    "scaledborderandshadow",
    "ycbcr matrix",
    "kerning",
];

const FIELDS: [&str; 10] = [
    "layer", "start", "end", "style", "name", "marginl", "marginr", "marginv", "effect", "text",
];

const EVENT_FORMAT: &str =
    "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text";

fn pattern(value: &str) -> Regex {
    Regex::new(value).unwrap()
}

static OVERRIDE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"^(?:fn|r|(?:[1-4]?[ac]|alpha|an|[biuspkqK]|k[fto]|pbo|be|blur|[xy]?(?:bord|shad)|f(?:s(?:c[xy]|p)?|r[xyz]?|a[xy]|e)|(?:i?clip|pos|org|move|fad[e]?|t))(?:[^a-zA-Z]|$))")
});
static CRC: LazyLock<Regex> = LazyLock::new(|| pattern(r"\[\s*(?:[0-9a-f]{8}|16x9|4x3)\s*\]"));
static SEASON: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?:^|\W)(?:s|t|season|temporada)\s*0*(\d+)\s*[-_. ]*e(?:p(?:isode|isodio)?)?\s*0*(\d+(?:\.\d+)?)(?:v\d+)?(?:\D|$)",
    )
});
static CROSS: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?:^|\D)(\d{1,2})x(\d+(?:\.\d+)?)(?:\D|$)"));
static LABEL: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?:^|\W)(?:ep(?:isode|isodio)?|cap(?:itulo)?|chapter|ch|e)\s*[#.:_ -]*0*(\d+(?:\.\d+)?)(?:v\d+)?(?:\W|$)",
    )
});
static NUMBERED: LazyLock<Regex> = LazyLock::new(|| pattern(r"^(\d+(?:\.\d+)?)(?:v\d+)?$"));
static SCENE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?:^|\s)[-–—]\s*(\d+(?:\.\d+)?)(?:v\d+)?(?:\s|[\[(]|$)"));
static SERIES: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)^(.+?)\s+(?:[-–—]\s*\d|S\d+E\d+)"));
static PREFIX: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\s*\[([^\]]+)\]\s*"));
static BD: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)\bBD(?:Rip)?\b"));

fn number(value: &str) -> Option<String> {
    let (integer, fraction) = value.split_once('.').unwrap_or((value, ""));
    let integer: u64 = integer.parse().ok()?;
    let fraction = fraction.trim_end_matches('0');
    Some(if fraction.is_empty() {
        integer.to_string()
    } else {
        format!("{integer}.{fraction}")
    })
}

fn padded(episode: &str) -> Option<String> {
    let (integer, fraction) = match episode.split_once('.') {
        Some((integer, fraction)) => (integer, Some(fraction)),
        None => (episode, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(integer) || fraction.is_some_and(|f| !digits(f)) {
        return None;
    }
    let integer: u64 = integer.parse().ok()?;
    Some(match fraction {
        Some(fraction) => format!("{integer:02}.{fraction}"),
        None => format!("{integer:02}"),
    })
}

fn episode(stem: &str) -> Option<String> {
    let value = CRC.replace_all(&stem.to_lowercase(), " ").replace('_', " ");
    if let Some(found) = SEASON.captures(&value).or_else(|| CROSS.captures(&value)) {
        return number(&found[2]);
    }
    let labels: BTreeSet<String> = LABEL
        .captures_iter(&value)
        .filter_map(|found| number(&found[1]))
        .collect();
    if !labels.is_empty() {
        return (labels.len() == 1)
            .then(|| labels.into_iter().next())
            .flatten();
    }
    NUMBERED
        .captures(value.trim())
        .or_else(|| SCENE.captures(&value))
        .and_then(|found| number(&found[1]))
}

pub(super) fn language(value: &str) -> String {
    let value = value.trim();
    let mut parts = value.split('-');
    let valid = parts
        .next()
        .is_some_and(|p| (2..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphabetic()))
        && parts
            .all(|p| (1..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric()));
    if valid {
        value.to_owned()
    } else {
        "und".into()
    }
}

pub(super) fn infer(
    project: &mut Composer,
    anchor: &Path,
    script_name: &str,
    last_group: &str,
    script_dir: Option<&Path>,
) -> Option<PathBuf> {
    let stems: Vec<String> = [
        Some(anchor),
        (!script_name.is_empty()).then(|| Path::new(script_name)),
    ]
    .into_iter()
    .flatten()
    .filter_map(Path::file_stem)
    .map(|s| s.to_string_lossy().into_owned())
    .collect();
    let stem = stems.first().cloned().unwrap_or_default();
    let episodes: BTreeSet<String> = stems.iter().filter_map(|s| episode(s)).collect();
    project.episode = if episodes.len() == 1 {
        episodes.into_iter().next().unwrap_or_default()
    } else {
        String::new()
    };
    project.series = if project.episode.is_empty() {
        stem.clone()
    } else {
        anchor
            .parent()
            .and_then(Path::file_name)
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    if let Some(series) = stems.iter().find_map(|s| {
        SERIES
            .captures(&PREFIX.replace(s, ""))
            .map(|found| found[1].trim().to_owned())
    }) {
        project.series = series;
    }
    project.group = match last_group.trim() {
        "" => stems
            .iter()
            .find_map(|s| PREFIX.captures(s).map(|found| found[1].trim().to_owned()))
            .unwrap_or_default(),
        group => group.to_owned(),
    };
    project.bd = stems.iter().any(|s| BD.is_match(s));
    let mut names = vec![stem.clone(), format!("{stem}_Chapters")];
    if let Some(padded) = padded(&project.episode) {
        names.extend([
            project.episode.clone(),
            format!("{}_Chapters", project.episode),
            format!("{padded}_Chapters"),
            padded,
        ]);
    }
    let names = &names;
    let found: BTreeSet<PathBuf> = [anchor.parent(), script_dir]
        .into_iter()
        .flatten()
        .flat_map(move |dir| names.iter().map(move |n| dir.join(format!("{n}.xml"))))
        .filter(|p| p.is_file())
        .collect();
    if found.len() == 1 {
        found.into_iter().next()
    } else {
        None
    }
}

fn section_name(line: &str) -> Option<String> {
    let inner = line.trim().strip_prefix('[')?.strip_suffix(']')?;
    if inner.is_empty() || inner.contains(']') {
        return None;
    }
    Some(
        inner
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase(),
    )
}

fn sections(lines: &[&str]) -> Result<BTreeMap<String, (usize, usize)>, String> {
    let starts: Vec<(String, usize)> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, line)| section_name(line).map(|name| (name, i)))
        .collect();
    let mut result = BTreeMap::new();
    for (position, (name, start)) in starts.iter().enumerate() {
        let end = starts.get(position + 1).map_or(lines.len(), |next| next.1);
        if result.insert(name.clone(), (*start, end)).is_some() {
            return Err(format!("Duplicate section [{name}]."));
        }
    }
    Ok(result)
}

fn pair(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once(':')?;
    Some((key.trim(), value.trim_start_matches([' ', '\t'])))
}

fn parse_format(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(|f| f.split_whitespace().collect::<String>().to_lowercase())
        .collect()
}

fn style_name(value: &str) -> &str {
    let name = value.trim().trim_start_matches('*');
    if name.eq_ignore_ascii_case("default") {
        "Default"
    } else {
        name
    }
}

fn dialogues(lines: &[&str]) -> Result<Vec<[String; 10]>, String> {
    let &(start, end) = sections(lines)?
        .get("events")
        .ok_or("Missing [Events] section.")?;
    let mut order: Option<Vec<String>> = None;
    let mut records = Vec::new();
    for line in &lines[start + 1..end] {
        let Some((key, value)) = pair(line) else {
            continue;
        };
        if key.eq_ignore_ascii_case("format") {
            let format = parse_format(value);
            if format.last().map(String::as_str) != Some("text") {
                return Err("ASS event format must end in Text".into());
            }
            order = Some(format);
        } else if key.eq_ignore_ascii_case("dialogue") {
            let order = order
                .as_ref()
                .ok_or("A dialogue row precedes the [Events] format.")?;
            let parts: Vec<&str> = value.splitn(order.len(), ',').collect();
            if parts.len() != order.len() {
                return Err(format!("Invalid Dialogue record: {value}"));
            }
            records.push(FIELDS.map(|field| {
                order.iter().position(|f| f == field).map_or_else(
                    || {
                        if field == "layer" || field.starts_with("margin") {
                            "0".to_owned()
                        } else {
                            String::new()
                        }
                    },
                    |i| parts[i].to_owned(),
                )
            }));
        }
    }
    Ok(records)
}

fn clean_dialogue(mut text: &str, used: &mut BTreeSet<String>) -> Option<String> {
    let mut clean = String::with_capacity(text.len());
    let mut visible = false;
    let mut resets = Vec::new();
    while !text.is_empty() {
        if let Some(block) = text.strip_prefix('{')
            && let Some((overrides, rest)) = block.split_once('}')
        {
            let start = clean.len();
            for tag in fonts::tags(overrides) {
                if !OVERRIDE.is_match(tag) {
                    continue;
                }
                if clean.len() == start {
                    clean.push('{');
                }
                clean.push('\\');
                clean.push_str(tag);
                if let Some(name) = tag.strip_prefix('r').map(style_name).filter(|n| !n.is_empty()) {
                    resets.push(name);
                }
            }
            if clean.len() != start {
                clean.push('}');
            }
            text = rest;
            continue;
        }
        if text.starts_with('\\') && matches!(text.as_bytes().get(1), Some(b'N' | b'n' | b'h' | b'{' | b'}')) {
            visible |= matches!(text.as_bytes()[1], b'{' | b'}');
            clean.push_str(&text[..2]);
            text = &text[2..];
        } else {
            let ch = text.chars().next().unwrap();
            visible |= !ch.is_whitespace();
            clean.push(ch);
            text = &text[ch.len_utf8()..];
        }
    }
    if !visible {
        return None;
    }
    used.extend(resets.into_iter().map(str::to_owned));
    Some(clean)
}

fn banner(effect: &str) -> bool {
    let effect = effect.trim().to_lowercase();
    ["banner", "scroll up", "scroll down"].iter().any(|prefix| {
        effect
            .strip_prefix(*prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(';'))
    })
}

fn prepare(source: &Path, target: &Path, title: &str, credit: &str) -> Result<(), String> {
    let text = read_ass_text(source)?;
    let lines: Vec<&str> = text.trim_start_matches('\u{feff}').lines().collect();
    let ranges = sections(&lines)?;
    let &(info_start, info_end) = ranges
        .get("script info")
        .ok_or("Missing [Script Info] section.")?;
    let &(style_start, style_end) = ranges
        .get("v4+ styles")
        .ok_or("Missing [V4+ Styles] section.")?;
    let mut used = BTreeSet::new();
    let mut events = Vec::new();
    for mut event in dialogues(&lines)? {
        let Some(text) = clean_dialogue(&event[9], &mut used) else {
            continue;
        };
        let style = style_name(&event[3]).to_owned();
        if !style.is_empty() {
            used.insert(style);
        }
        event[4].clear();
        if !banner(&event[8]) {
            event[8].clear();
        }
        event[9] = text;
        events.push(format!("Dialogue: {}", event.join(",")));
    }
    if events.is_empty() {
        return Err("The subtitle file contains no visible events.".into());
    }
    let mut order: Option<Vec<String>> = None;
    let mut defined = BTreeSet::new();
    let mut styles = Vec::new();
    for line in &lines[style_start + 1..style_end] {
        if let Some((key, value)) = pair(line) {
            if key.eq_ignore_ascii_case("format") {
                order = Some(parse_format(value));
            } else if key.eq_ignore_ascii_case("style") {
                let order = order
                    .as_ref()
                    .ok_or("A style precedes the [V4+ Styles] format.")?;
                let index = order
                    .iter()
                    .position(|f| f == "name")
                    .ok_or("The style format must contain Name.")?;
                let parts: Vec<&str> = value.splitn(order.len(), ',').collect();
                if parts.len() != order.len() {
                    return Err(format!("Invalid Style record: {value}"));
                }
                let name = style_name(parts[index]).to_owned();
                let keep = used.contains(&name);
                defined.insert(name);
                if !keep {
                    continue;
                }
            } else {
                continue;
            }
            styles.push(line.to_string());
        }
    }
    let missing: Vec<&str> = used
        .iter()
        .filter(|name| !defined.contains(*name))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "Events reference missing styles: {}",
            missing.join(", ")
        ));
    }
    let mut body = vec!["[Script Info]".to_owned()];
    body.extend(
        lines[info_start + 1..info_end]
            .iter()
            .filter(|line| {
                RENDER_KEYS.contains(
                    &line
                        .split(':')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_lowercase()
                        .as_str(),
                )
            })
            .map(|line| line.to_string()),
    );
    body.push(format!("Title: {title}"));
    if !credit.is_empty() {
        body.push(format!("Original Script: {credit}"));
    }
    body.extend(["".to_owned(), "[V4+ Styles]".to_owned()]);
    body.extend(styles);
    body.extend([
        "".to_owned(),
        "[Events]".to_owned(),
        EVENT_FORMAT.to_owned(),
    ]);
    body.extend(events);
    fs::write(target, format!("\u{feff}{}\n", body.join("\n").trim_end()))
        .map_err(|e| format!("{}: {e}", target.display()))
}

type Content = (Vec<[String; 10]>, Vec<String>, Vec<String>);

fn content(path: &Path) -> Result<Content, String> {
    let text = read_ass_text(path)?;
    let lines: Vec<&str> = text.trim_start_matches('\u{feff}').lines().collect();
    let mut events = dialogues(&lines)?;
    events.sort();
    let mut styles: Vec<String> = lines
        .iter()
        .filter(|line| line.starts_with("Style:"))
        .map(|line| line.to_string())
        .collect();
    styles.sort();
    let properties = sections(&lines)?
        .get("script info")
        .map_or_else(Vec::new, |&(start, end)| {
            lines[start + 1..end]
                .iter()
                .filter(|line| {
                    pair(line).is_some_and(|(key, _)| {
                        key.eq_ignore_ascii_case("title")
                            || key.eq_ignore_ascii_case("original script")
                    })
                })
                .map(|line| line.to_string())
                .collect()
        });
    Ok((events, styles, properties))
}

fn verify_subtitle(
    pending: &Path,
    info: &Value,
    prepared: &Path,
    stage: &Path,
) -> Result<(), String> {
    let track = info["tracks"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|t| t["type"] == "subtitles")
        .ok_or("Missing output subtitle track")?;
    if track["properties"]["codec_id"] != "S_TEXT/ASS" {
        return Err("The output subtitle track is not ASS.".into());
    }
    let id = track["id"].as_u64().ok_or("Missing subtitle track ID")?;
    let extracted = stage.join("mux.ass");
    execute(
        media_command("mkvextract")?
            .arg(pending)
            .arg("tracks")
            .arg(format!("{id}:{}", extracted.display())),
    )?;
    if content(prepared)? != content(&extracted)? {
        return Err("Subtitle events, styles, title or credit changed during muxing.".into());
    }
    Ok(())
}

fn hashes(path: &Path) -> Result<(String, String), String> {
    let mut file = fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let before = file.metadata().map_err(|e| e.to_string())?;
    let mut crc = crc32fast::Hasher::new();
    let mut sha = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        session::check_cancel()?;
        let n = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        crc.update(&buffer[..n]);
        sha.update(&buffer[..n]);
    }
    let after = fs::metadata(path).map_err(|e| e.to_string())?;
    if before.len() != after.len() || before.modified().ok() != after.modified().ok() {
        return Err(format!(
            "The file changed while being read: {}",
            path.display()
        ));
    }
    Ok((
        format!("{:08X}", crc.finalize()),
        sha.finalize().iter().map(|b| format!("{b:02x}")).collect(),
    ))
}

fn safe_name(value: &str) -> Result<String, String> {
    let name: String = value
        .chars()
        .map(|c| {
            if (c as u32) < 0x20 || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let name = name.trim().trim_end_matches(['.', ' ']);
    if name.is_empty() {
        return Err("Enter an output filename.".into());
    }
    Ok(name.to_owned())
}

fn release_name(
    title: &str,
    group: &str,
    bd: bool,
    info: &Value,
    crc: &str,
) -> Result<String, String> {
    let tracks = info["tracks"].as_array().ok_or("Missing output tracks")?;
    let properties = |kind: &str| {
        tracks
            .iter()
            .find(|t| t["type"] == kind)
            .map(|t| &t["properties"])
            .ok_or("Missing output track")
    };
    let (video, audio) = (properties("video")?, properties("audio")?);
    let height = video["pixel_dimensions"]
        .as_str()
        .and_then(|d| d.split_once('x'))
        .filter(|(w, h)| {
            [w, h]
                .iter()
                .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        })
        .map(|(_, h)| h)
        .ok_or("Could not determine the video resolution.")?;
    let video_id = video["codec_id"].as_str().unwrap_or("");
    let audio_id = audio["codec_id"].as_str().unwrap_or("");
    let video_codec = match video_id {
        "V_MPEG4/ISO/AVC" => Some("H.264"),
        "V_MPEGH/ISO/HEVC" => Some("HEVC"),
        "V_AV1" => Some("AV1"),
        "V_VP9" => Some("VP9"),
        "V_VP8" => Some("VP8"),
        "V_MPEG2" => Some("MPEG2"),
        "V_MPEG1" => Some("MPEG1"),
        "V_MPEG4/ISO/ASP" | "V_MPEG4/ISO/SP" => Some("MPEG4"),
        _ => None,
    };
    let audio_codec = match audio_id {
        "A_OPUS" => Some("OPUS"),
        "A_AAC" => Some("AAC"),
        "A_FLAC" => Some("FLAC"),
        "A_AC3" => Some("AC3"),
        "A_EAC3" => Some("EAC3"),
        "A_DTS" => Some("DTS"),
        "A_TRUEHD" => Some("TrueHD"),
        "A_VORBIS" => Some("Vorbis"),
        "A_ALAC" => Some("ALAC"),
        "A_MPEG/L3" => Some("MP3"),
        "A_MPEG/L2" => Some("MP2"),
        _ if audio_id.starts_with("A_AAC/") => Some("AAC"),
        _ if audio_id.starts_with("A_PCM/") => Some("PCM"),
        _ => None,
    };
    let (Some(video_codec), Some(audio_codec)) = (video_codec, audio_codec) else {
        return Err(format!("Unknown codec name: {video_id} / {audio_id}"));
    };
    let scan = if video["interlaced"].as_u64() == Some(1) {
        "i"
    } else {
        "p"
    };
    let mut tags = Vec::new();
    if bd {
        tags.push("BD".to_owned());
    }
    tags.extend([
        format!("{height}{scan}"),
        video_codec.into(),
        audio_codec.into(),
    ]);
    safe_name(&format!(
        "[{group}] {title} [{}] [{crc}].mkv",
        tags.join(" ")
    ))
}

fn font_folders(dir: &Path, found: &mut Vec<PathBuf>) -> Result<(), String> {
    session::check_cancel()?;
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(());
    };
    let mut has_fonts = false;
    let mut children = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if !name.starts_with('.') && name != "releases" {
                children.push(path);
            }
        } else if fonts::font_extension(&path) {
            has_fonts = true;
        }
    }
    if has_fonts && !found.iter().any(|p| p == dir) {
        found.push(dir.to_owned());
    }
    children.sort();
    for child in children {
        font_folders(&child, found)?;
    }
    Ok(())
}

pub(super) fn release(
    mut req: Request,
    base: &Path,
    dir: &Path,
    snapshot_source: Option<(&Path, &Path)>,
) -> Result<Value, String> {
    let tag = req.tagged.clone().ok_or("Missing release details")?;
    let group = tag.group.trim().to_owned();
    if group.is_empty() {
        return Err("Enter a release group.".into());
    }
    if group
        .chars()
        .any(|c| (c as u32) < 0x20 || "[]<>:\"/\\|?*".contains(c))
    {
        return Err(
            "Remove control characters and any of [ ] < > : \" / \\ | ? * from the release group."
                .into(),
        );
    }
    let series = tag.series.trim();
    let credit = tag.credit.trim();
    let episode = tag.episode.trim();
    if series.is_empty() || series.contains(['\r', '\n']) || credit.contains(['\r', '\n']) {
        return Err("Check the title and credit.".into());
    }
    let title = if episode.is_empty() {
        series.to_owned()
    } else {
        let padded =
            padded(episode).ok_or("Enter an episode number or leave it blank for a film.")?;
        format!("{series} - {padded}")
    };
    let mut infos: BTreeMap<PathBuf, Value> = BTreeMap::new();
    let mut kinds = Vec::new();
    for track in &mut req.tracks {
        track.source = resolve(base, &track.source)?;
        if !infos.contains_key(&track.source) {
            let info = identify(&track.source)?;
            infos.insert(track.source.clone(), info);
        }
        kinds.push(
            infos[&track.source]["tracks"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|t| t["id"].as_u64() == Some(track.id))
                .and_then(|t| t["type"].as_str())
                .unwrap_or_default()
                .to_owned(),
        );
    }
    let mut sorted: Vec<&str> = kinds.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    if sorted != ["audio", "subtitles", "video"] {
        return Err(
            "A tagged release needs exactly one video, one audio and one subtitle track.".into(),
        );
    }
    let sub = kinds
        .iter()
        .position(|k| k == "subtitles")
        .ok_or("Missing subtitle track")?;
    let video = kinds
        .iter()
        .position(|k| k == "video")
        .ok_or("Missing video track")?;
    let subtitle = req.tracks[sub].source.clone();
    if !is_ass(&subtitle) {
        return Err("The release subtitle must be an ASS file.".into());
    }
    let original = snapshot_source
        .filter(|(snapshot, script)| *snapshot == subtitle.as_path() && script.is_file())
        .map_or_else(|| subtitle.clone(), |(_, script)| script.to_owned());
    let script_root = match snapshot_source {
        Some(_) if original == subtitle => None,
        _ => original.parent().map(Path::to_owned),
    };
    let roots: BTreeSet<PathBuf> = req.tracks[video]
        .source
        .parent()
        .map(Path::to_owned)
        .into_iter()
        .chain(script_root)
        .collect();
    for root in &roots {
        font_folders(root, &mut req.font_dirs)?;
    }
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let stage = tempfile::Builder::new()
        .prefix(".auto-mux-")
        .tempdir_in(dir)
        .map_err(|e| e.to_string())?;
    let prepared = stage.path().join("release.ass");
    prepare(&subtitle, &prepared, &title, credit)?;
    let prepared = prepared.canonicalize().map_err(|e| e.to_string())?;
    for (index, track) in req.tracks.iter_mut().enumerate() {
        if index == sub && track.name.as_deref().unwrap_or("").is_empty() {
            track.name = Some(group.clone());
        }
        track.default.get_or_insert(true);
        track.forced.get_or_insert(false);
        track.hearing_impaired.get_or_insert(false);
    }
    req.tracks[sub].source = prepared.clone();
    req.tracks[sub].id = 0;
    let muxed = package_request(req, base, dir, Some((&prepared, &original)))?;
    let info = &muxed.info;
    if info["container"]["properties"]["title"]
        .as_str()
        .is_some_and(|t| !t.is_empty())
        || ["global_tags", "track_tags"]
            .iter()
            .any(|key| info[*key].as_array().is_some_and(|a| !a.is_empty()))
    {
        return Err("The output contains unexpected metadata.".into());
    }
    verify_subtitle(&muxed.pending, info, &prepared, stage.path())?;
    let font_count = info["attachments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| {
            a["file_name"]
                .as_str()
                .is_some_and(|name| fonts::font_extension(Path::new(name)))
        })
        .count();
    let sums = hashes(&muxed.pending)?;
    let destination = dir.join(release_name(&title, &group, tag.bd, info, &sums.0)?);
    session::check_cancel()?;
    match muxed.pending.persist_noclobber(&destination) {
        Ok(()) => {}
        Err(e) if e.error.kind() == ErrorKind::AlreadyExists => {
            if hashes(&destination)? != sums {
                return Err("A different output file already exists with this name.".into());
            }
        }
        Err(e) => return Err(e.error.to_string()),
    }
    Ok(json!({
        "path": destination,
        "warning": muxed.warning,
        "crc32": sums.0,
        "sha256": sums.1,
        "fonts": font_count,
        "group": group,
    }))
}
