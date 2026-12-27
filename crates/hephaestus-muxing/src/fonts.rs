use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};
use std::io::Read;
use ttf_parser::{Face, Tag, fonts_in_collection, name_id};

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd)]
struct Style {
    family: String,
    weight: u16,
    italic: bool,
}

#[derive(Default)]
pub struct Coverage(BTreeMap<Style, BTreeSet<char>>);

fn weight(value: i16) -> u16 {
    match value {
        -1 | 1 => 700,
        100..=1000 => value as u16,
        _ => 400,
    }
}

fn text_field<'a>(format: &[String], fields: &[&'a str], key: &str) -> Result<&'a str, String> {
    format
        .iter()
        .position(|v| v == key)
        .and_then(|i| fields.get(i))
        .copied()
        .ok_or_else(|| format!("Missing ASS field: {key}"))
}

pub(super) fn tags(block: &str) -> Vec<&str> {
    let mut start = None;
    let mut depth = 0usize;
    let mut result = Vec::new();
    for (pos, ch) in block.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '\\' if depth == 0 => {
                if let Some(begin) = start {
                    result.push(&block[begin..pos]);
                }
                start = Some(pos + 1);
            }
            _ => {}
        }
    }
    if let Some(begin) = start {
        result.push(&block[begin..]);
    }
    result
}

fn normalize_name(name: &str) -> String {
    name.trim().trim_start_matches('@').to_lowercase()
}

impl Coverage {
    fn dialogue(&mut self, mut text: &str, base: &Style, styles: &BTreeMap<String, Style>) {
        let mut style = base.clone();
        let mut drawing = false;
        while !text.is_empty() {
            if let Some(block) = text.strip_prefix('{')
                && let Some((overrides, rest)) = block.split_once('}')
            {
                for tag in tags(overrides) {
                    let tag = tag.trim();
                    if let Some(name) = tag.strip_prefix("fn") {
                        style.family = if name.trim().is_empty() {
                            base.family.clone()
                        } else {
                            normalize_name(name)
                        };
                    } else if let Some(name) = tag.strip_prefix('r') {
                        style = styles.get(name.trim()).unwrap_or(base).clone();
                        drawing = false;
                    } else if tag == "p" {
                        drawing = false;
                    } else if tag == "b" {
                        style.weight = base.weight;
                    } else if tag == "i" {
                        style.italic = base.italic;
                    } else if let Some(value) =
                        tag.strip_prefix('b').and_then(|v| v.trim().parse().ok())
                    {
                        style.weight = weight(value);
                    } else if let Some(value) = tag
                        .strip_prefix('i')
                        .and_then(|v| v.trim().parse::<i16>().ok())
                    {
                        style.italic = value != 0;
                    } else if let Some(value) = tag
                        .strip_prefix('p')
                        .and_then(|v| v.trim().parse::<i16>().ok())
                    {
                        drawing = value > 0;
                    }
                }
                text = rest;
                continue;
            }
            let (ch, width) = if text.starts_with("\\N") || text.starts_with("\\n") {
                text = &text[2..];
                continue;
            } else if text.starts_with("\\h") {
                ('\u{a0}', 2)
            } else if text.starts_with("\\{") || text.starts_with("\\}") {
                (char::from(text.as_bytes()[1]), 2)
            } else {
                let ch = text.chars().next().unwrap();
                (ch, ch.len_utf8())
            };
            if !drawing
                && !ch.is_control()
                && !matches!(ch, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}')
            {
                self.0.entry(style.clone()).or_default().insert(ch);
            }
            text = &text[width..];
        }
    }

    pub fn read_ass(&mut self, path: &Path) -> Result<(), String> {
        let text = super::read_ass_text(path)?;
        let mut section = String::new();
        let mut styles = BTreeMap::new();
        let mut events = Vec::new();
        let mut format: Vec<String> = Vec::new();
        for line in text.trim_start_matches('\u{feff}').lines() {
            let line = line.trim_start();
            if line.starts_with('[') && line.trim_end().ends_with(']') {
                section = line.trim_end().to_ascii_lowercase();
                format.clear();
                continue;
            }
            let Some((kind, value)) = line.split_once(':') else {
                continue;
            };
            if kind.eq_ignore_ascii_case("format") {
                format = value
                    .split(',')
                    .map(|f| f.trim().to_ascii_lowercase())
                    .collect();
            } else if matches!(section.as_str(), "[v4+ styles]" | "[v4 styles]")
                && kind.eq_ignore_ascii_case("style")
            {
                let fields: Vec<_> = value.split(',').collect();
                let field = |name| text_field(&format, &fields, name);
                styles.insert(
                    field("name")?.trim().trim_start_matches('*').to_owned(),
                    Style {
                        family: normalize_name(field("fontname")?),
                        weight: weight(field("bold")?.trim().parse().unwrap_or(0)),
                        italic: field("italic")?.trim().parse::<i16>().unwrap_or(0) != 0,
                    },
                );
            } else if section == "[events]" && kind.eq_ignore_ascii_case("dialogue") {
                if format.last().map(String::as_str) != Some("text") {
                    return Err("ASS event format must end in Text".into());
                }
                let fields: Vec<_> = value.splitn(format.len(), ',').collect();
                events.push((
                    text_field(&format, &fields, "style")?.trim(),
                    text_field(&format, &fields, "text")?,
                ));
            }
        }
        for (name, text) in events {
            let name = name.trim_start_matches('*');
            let style = styles
                .get(if name.eq_ignore_ascii_case("Default") {
                    "Default"
                } else {
                    name
                })
                .or_else(|| styles.get("Default"))
                .ok_or_else(|| format!("Unknown ASS style: {name}"))?;
            self.dialogue(text, style, &styles);
        }
        Ok(())
    }
}

pub fn font_extension(path: &Path) -> bool {
    path.extension().and_then(|s| s.to_str()).is_some_and(|s| {
        matches!(
            s.to_ascii_lowercase().as_str(),
            "ttf" | "otf" | "ttc" | "otc"
        )
    })
}

fn axis(face: &Face<'_>, tag: &[u8; 4], value: f32) -> bool {
    face.variation_axes()
        .into_iter()
        .any(|a| a.tag == Tag::from_bytes(tag) && (a.min_value..=a.max_value).contains(&value))
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum NameMatch {
    Family,
    Face,
    Alias,
}

fn style_distance(face: &Face<'_>, style: &Style) -> u32 {
    let mut weight = match face.weight().to_number() {
        0 if face.is_bold() => 700,
        0 => 400,
        4 => 350,
        5 => 400,
        n @ 1..=9 => n * 100,
        n => n,
    };
    if axis(face, b"wght", style.weight as f32) {
        weight = style.weight;
    } else if style.weight.saturating_sub(weight) > 150 && !face.is_bold() {
        weight += 120;
    }
    let italic = face.is_italic() || face.is_oblique();
    let slant = if style.italic == italic || axis(face, b"ital", u8::from(style.italic) as f32) {
        0
    } else if style.italic {
        1
    } else {
        4
    };
    u32::from(style.weight.abs_diff(weight)) * 73 / 256 + slant
}

fn system_directories() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let absolute = |key: &str| {
        env::var_os(key)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    #[cfg(windows)]
    for (var, subdir) in [
        ("WINDIR", "Fonts"),
        ("LOCALAPPDATA", "Microsoft/Windows/Fonts"),
    ] {
        if let Some(root) = absolute(var) {
            dirs.push(root.join(subdir));
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = absolute("HOME") {
            dirs.push(home.join("Library/Fonts"));
        }
        dirs.extend(["/Library/Fonts", "/System/Library/Fonts"].map(PathBuf::from));
    }
    #[cfg(target_os = "linux")]
    {
        let user =
            absolute("XDG_DATA_HOME").or_else(|| Some(absolute("HOME")?.join(".local/share")));
        if let Some(root) = user {
            dirs.push(root.join("fonts"));
        }
        if let Some(home) = absolute("HOME") {
            dirs.push(home.join(".fonts"));
        }
        let data = env::var_os("XDG_DATA_DIRS")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        dirs.extend(
            env::split_paths(&data)
                .filter(|p| p.is_absolute())
                .map(|p| p.join("fonts")),
        );
    }
    dirs
}

fn font_tree(root: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![root.to_owned()];
    let mut files = Vec::new();
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() && !kind.is_symlink() {
                dirs.push(entry.path());
            } else if font_extension(&entry.path()) && entry.path().is_file() {
                files.push(entry.path());
            }
        }
    }
    files.sort();
    files
}

pub fn select(
    coverage: Coverage,
    explicit: &[PathBuf],
    directories: Vec<PathBuf>,
    system_fonts: bool,
) -> Result<Vec<(PathBuf, fs::File)>, String> {
    let mut pending = coverage.0;
    let mut mismatches = BTreeMap::new();
    let mut result = Vec::new();
    let mut seen = BTreeSet::new();
    let mut fallbacks = BTreeMap::<Style, (bool, u32, usize)>::new();
    let mut chosen = BTreeSet::new();
    let mut filenames = BTreeSet::new();
    let mut contents = BTreeSet::new();
    let mut candidates = explicit.to_vec();
    for dir in directories {
        let mut files = Vec::new();
        for entry in fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let path = entry.map_err(|e| e.to_string())?.path();
            if font_extension(&path) && path.is_file() {
                files.push(path);
            }
        }
        files.sort();
        candidates.extend(files);
    }
    if system_fonts {
        for dir in system_directories() {
            candidates.extend(font_tree(&dir));
        }
    }
    for (index, path) in candidates.iter().enumerate() {
        super::session::check_cancel()?;
        let required = index < explicit.len();
        if !required && pending.is_empty() {
            break;
        }
        if !seen.insert(path.canonicalize().map_err(|e| e.to_string())?) {
            if required {
                return Err(format!("Duplicate font attachment: {}", path.display()));
            }
            continue;
        }
        let mut handle = super::lock_input(path)?;
        let mut data = Vec::new();
        handle
            .read_to_end(&mut data)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let mut used = false;
        for face_index in 0..fonts_in_collection(&data).unwrap_or(1) {
            let face = match Face::parse(&data, face_index) {
                Ok(face) => face,
                Err(e) if required => return Err(format!("{}: {e}", path.display())),
                Err(_) => continue,
            };
            let mut names = BTreeMap::new();
            let postscript = face.tables().cff.is_some() || face.tables().cff2.is_some();
            for n in face.names() {
                let kind = match n.name_id {
                    name_id::FAMILY => NameMatch::Family,
                    name_id::FULL_NAME if !postscript => NameMatch::Face,
                    name_id::POST_SCRIPT_NAME if postscript => NameMatch::Face,
                    name_id::FULL_NAME
                    | name_id::POST_SCRIPT_NAME
                    | name_id::TYPOGRAPHIC_FAMILY
                    | name_id::WWS_FAMILY => NameMatch::Alias,
                    _ => continue,
                };
                let (name, kind) = if n.platform_id == ttf_parser::PlatformId::Macintosh
                    && n.encoding_id == 0
                    && n.name.is_ascii()
                {
                    (
                        String::from_utf8_lossy(n.name).into_owned(),
                        NameMatch::Alias,
                    )
                } else if let Some(name) = n.to_string() {
                    (name, kind)
                } else {
                    continue;
                };
                let entry = names.entry(normalize_name(&name)).or_insert(kind);
                *entry = (*entry).min(kind);
            }
            pending.retain(|style, chars| {
                let Some(&kind) = names.get(&style.family) else {
                    return true;
                };
                if let Some(ch) = chars
                    .iter()
                    .find(|c| face.glyph_index(**c).is_none_or(|g| g.0 == 0))
                {
                    mismatches.insert(style.clone(), format!("missing glyph U+{:04X}", *ch as u32));
                    return true;
                }
                let distance = if kind == NameMatch::Face {
                    0
                } else {
                    style_distance(&face, style)
                };
                let alias = kind == NameMatch::Alias;
                if !alias && distance == 0 {
                    chosen.insert(index);
                    fallbacks.remove(style);
                    used = true;
                    return false;
                }
                let candidate = (alias, distance, index);
                if fallbacks.get(style).is_none_or(|best| candidate < *best) {
                    fallbacks.insert(style.clone(), candidate);
                    used = true;
                }
                true
            });
        }
        if required || used {
            if required {
                chosen.insert(index);
            }
            result.push((index, path.to_owned(), handle, Sha256::digest(&data)));
        }
    }
    for (style, (_, _, index)) in fallbacks {
        pending.remove(&style);
        chosen.insert(index);
    }
    if let Some((style, _)) = pending.first_key_value() {
        let reason = mismatches
            .get(style)
            .map(String::as_str)
            .unwrap_or("font family not found");
        return Err(format!(
            "{} (weight {}, italic {}): {reason}",
            style.family, style.weight, style.italic
        ));
    }
    let mut selected = Vec::new();
    for (index, path, handle, digest) in result {
        if chosen.contains(&index) {
            let filename = path
                .file_name()
                .ok_or("Missing font filename")?
                .to_string_lossy()
                .to_lowercase();
            if !filenames.insert(filename) || !contents.insert(digest) {
                return Err(format!("Duplicate font attachment: {}", path.display()));
            }
            selected.push((path, handle));
        }
    }
    Ok(selected)
}
