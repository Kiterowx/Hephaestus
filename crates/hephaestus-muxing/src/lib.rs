mod attachments;
mod fonts;
mod session;
mod tagged;
pub use session::{Composer, Row, session};

use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::{OsStr, OsString},
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::Command,
    process::Stdio,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    tracks: Vec<Track>,
    chapters: Option<Chapters>,
    #[serde(default)]
    fonts: Vec<PathBuf>,
    #[serde(default)]
    attachments: Vec<PathBuf>,
    #[serde(default)]
    font_dirs: Vec<PathBuf>,
    system_fonts: Option<bool>,
    tagged: Option<tagged::Tagged>,
}

struct Muxed {
    pending: tempfile::TempPath,
    info: Value,
    warning: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Chapters {
    File(PathBuf),
    Source(PathBuf),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Track {
    source: PathBuf,
    id: u64,
    language: Option<String>,
    name: Option<String>,
    default: Option<bool>,
    forced: Option<bool>,
    hearing_impaired: Option<bool>,
}

struct Media {
    path: PathBuf,
    info: Value,
}

fn is_ass(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ass") || ext.eq_ignore_ascii_case("ssa"))
}

fn read_ass_text(path: &Path) -> Result<String, String> {
    let data = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if data.starts_with(&[0xff, 0xfe]) || data.starts_with(&[0xfe, 0xff]) {
        if data.len() % 2 != 0 {
            return Err("Truncated UTF-16 ASS".into());
        }
        let words: Vec<_> = data[2..]
            .chunks_exact(2)
            .map(|v| {
                if data[0] == 0xff {
                    u16::from_le_bytes([v[0], v[1]])
                } else {
                    u16::from_be_bytes([v[0], v[1]])
                }
            })
            .collect();
        String::from_utf16(&words).map_err(|e| e.to_string())
    } else {
        String::from_utf8(data).map_err(|e| e.to_string())
    }
}

fn lock_input(path: &Path) -> Result<fs::File, String> {
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1);
    }
    options
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn media_command(name: &str) -> Result<Command, String> {
    let exe = env::current_exe().map_err(|e| e.to_string())?;
    let base = exe
        .parent()
        .and_then(Path::parent)
        .ok_or("Invalid installation folder")?;
    let program = base
        .join("tools/bin")
        .join(format!("{name}{}", env::consts::EXE_SUFFIX));
    if !program.is_file() {
        return Err(format!("{name} is missing. Install Muxing in Hephaestus."));
    }
    Ok(Command::new(
        program.canonicalize().map_err(|e| e.to_string())?,
    ))
}

fn execute(command: &mut Command) -> Result<Vec<u8>, String> {
    execute_with_warnings(command, None)
}

fn execute_with_warnings(
    command: &mut Command,
    warning: Option<&mut String>,
) -> Result<Vec<u8>, String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let name = command.get_program().to_string_lossy().into_owned();
    session::check_cancel()?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{name}: {e}"))?;
    #[cfg(windows)]
    let _job = match session::child_job(&child) {
        Ok(job) => job,
        Err(message) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(message);
        }
    };
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    std::thread::scope(|scope| {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let read_out = scope.spawn(move || stdout.read_to_end(&mut out).map(|_| out));
        let read_err = scope.spawn(move || stderr.read_to_end(&mut err).map(|_| err));
        let status = loop {
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                break status;
            }
            if let Err(reason) = session::check_cancel() {
                let _ = child.kill();
                let _ = child.wait();
                return Err(reason);
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        };
        let stdout = read_out
            .join()
            .map_err(|_| "Cannot read process output")?
            .map_err(|e| e.to_string())?;
        let stderr = read_err
            .join()
            .map_err(|_| "Cannot read process errors")?
            .map_err(|e| e.to_string())?;
        if !status.success() {
            let details = [
                String::from_utf8_lossy(&stdout),
                String::from_utf8_lossy(&stderr),
            ];
            let message = details
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            match (status.code(), warning) {
                (Some(1), Some(report))
                    if details[0]
                        .lines()
                        .any(|line| line.starts_with("Multiplexing took ")) =>
                {
                    *report = message
                        .lines()
                        .filter_map(|line| line.strip_prefix("#GUI#warning "))
                        .collect::<Vec<_>>()
                        .join("\n");
                    if report.is_empty() {
                        return Err(format!("{name} ({status}): {message}"));
                    }
                }
                _ => return Err(format!("{name} ({status}): {message}")),
            }
        }
        Ok(stdout)
    })
}

fn identify(file: &Path) -> Result<Value, String> {
    let result = execute(media_command("mkvmerge")?.arg("-J").arg(file))?;
    let info: Value =
        serde_json::from_slice(&result).map_err(|e| format!("{}: {e}", file.display()))?;
    if info["container"]["supported"] != true || info["tracks"].as_array().is_none() {
        return Err(format!("Unsupported media: {}", file.display()));
    }
    Ok(info)
}

fn resolve(base: &Path, path: &Path) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err("Empty source path".into());
    }
    base.join(path)
        .canonicalize()
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn string_path(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("Invalid Unicode path: {}", path.display()))
}

fn read_attachments(
    media: &Media,
    folder: &Path,
    dirs: &mut Vec<PathBuf>,
    attachments: &mut Vec<attachments::FileToAttach>,
) -> Result<(), String> {
    let mut extract = media_command("mkvextract")?;
    extract.arg(&media.path).arg("attachments");
    let mut count = 0;
    for item in media.info["attachments"].as_array().into_iter().flatten() {
        let Some(filename) = item["file_name"].as_str() else {
            continue;
        };
        let path = Path::new(filename);
        let basename = path
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or("Invalid attachment name")?;
        if basename != filename || filename.contains([':', '/', '\\']) {
            return Err(format!("Invalid attachment name: {filename}"));
        }
        let id = item["id"].as_u64().ok_or("Missing attachment ID")?;
        let dir = folder.join(id.to_string());
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let extracted = if fonts::font_extension(path) {
            let extracted = dir.join(basename);
            dirs.push(dir);
            extracted
        } else {
            let extracted = dir.join("payload");
            attachments.push(attachments::FileToAttach {
                path: extracted.clone(),
                name: basename.into(),
                mime: item["content_type"].as_str().map(String::from),
                description: item["description"].as_str().map(String::from),
            });
            extracted
        };
        extract.arg(format!("{id}:{}", extracted.display()));
        count += 1;
    }
    if count > 0 {
        execute(&mut extract)?;
    }
    Ok(())
}

fn check_subtitle(
    media: &Media,
    track: &Value,
    stage: &Path,
    coverage: &mut fonts::Coverage,
) -> Result<(), String> {
    if is_ass(&media.path) {
        return coverage.read_ass(&media.path);
    }
    if matches!(
        track["properties"]["codec_id"].as_str(),
        Some("S_TEXT/ASS" | "S_TEXT/SSA")
    ) {
        let id = track["id"].as_u64().ok_or("Missing ASS track ID")?;
        let file = stage.join(format!("{id}.ass"));
        execute(
            media_command("mkvextract")?
                .arg(&media.path)
                .arg("tracks")
                .arg(format!("{id}:{}", file.display())),
        )?;
        coverage.read_ass(&file)?;
    }
    Ok(())
}

fn has_chapters(info: &Value) -> bool {
    info["chapters"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|c| c["num_entries"].as_u64().unwrap_or(0) > 0)
}

fn package(spec: &Path, output: &Path) -> Result<(), String> {
    let spec = spec
        .canonicalize()
        .map_err(|e| format!("{}: {e}", spec.display()))?;
    let base = spec.parent().ok_or("Missing request directory")?;
    let payload = fs::read_to_string(&spec).map_err(|e| e.to_string())?;
    let req: Request =
        serde_json::from_str(payload.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    println!("{}", mux(req, base, output, None)?);
    Ok(())
}

fn mux(
    req: Request,
    base: &Path,
    output: &Path,
    snapshot_source: Option<(&Path, &Path)>,
) -> Result<Value, String> {
    if req.tagged.is_some() {
        return tagged::release(req, base, output, snapshot_source);
    }
    if output.exists() {
        return Err(format!("Output already exists: {}", output.display()));
    }
    let dest_dir = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let muxed = package_request(req, base, dest_dir, snapshot_source)?;
    session::check_cancel()?;
    muxed
        .pending
        .persist_noclobber(output)
        .map_err(|e| e.to_string())?;
    Ok(serde_json::json!({"path": output, "warning": muxed.warning}))
}

fn package_request(
    mut req: Request,
    base: &Path,
    dest_dir: &Path,
    snapshot_source: Option<(&Path, &Path)>,
) -> Result<Muxed, String> {
    if req.tracks.is_empty() {
        return Err("Select at least one track".into());
    }
    let release = req.tagged.is_some();
    let dest_dir = dest_dir
        .canonicalize()
        .map_err(|e| format!("Output directory: {e}"))?;
    let stage = tempfile::tempdir_in(&dest_dir).map_err(|e| e.to_string())?;
    let pending = tempfile::Builder::new()
        .suffix(".mkv")
        .tempfile_in(&dest_dir)
        .map_err(|e| e.to_string())?
        .into_temp_path();
    let mut inputs: Vec<Media> = Vec::new();
    let mut leases = Vec::new();
    let mut sources = BTreeMap::new();
    let mut selected = BTreeSet::new();
    let mut order = Vec::new();
    let mut expected = Vec::new();
    let mut coverage = fonts::Coverage::default();
    for track in &mut req.tracks {
        track.source = resolve(base, &track.source)?;
        if !selected.insert((track.source.clone(), track.id)) {
            return Err(format!(
                "Duplicate track {}: {}",
                track.id,
                track.source.display()
            ));
        }
        let index = if let Some(idx) = sources.get(&track.source) {
            *idx
        } else {
            let idx = inputs.len();
            leases.push(lock_input(&track.source)?);
            inputs.push(Media {
                path: track.source.clone(),
                info: identify(&track.source)?,
            });
            sources.insert(track.source.clone(), idx);
            fs::create_dir(stage.path().join(idx.to_string())).map_err(|e| e.to_string())?;
            idx
        };
        let media = &inputs[index];
        let found = media.info["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["id"].as_u64() == Some(track.id))
            .ok_or_else(|| format!("Track {} not found in {}", track.id, track.source.display()))?;
        let kind = found["type"].as_str().ok_or("Missing track type")?;
        if !matches!(kind, "video" | "audio" | "subtitles") {
            return Err(format!("Unsupported track type: {kind}"));
        }
        if kind == "subtitles" {
            check_subtitle(
                media,
                found,
                &stage.path().join(index.to_string()),
                &mut coverage,
            )?;
        }
        order.push(format!("{index}:{}", track.id));
        expected.push((kind.to_owned(), found["codec"].clone()));
    }
    let mut arguments = vec![
        "-o".into(),
        string_path(&pending)?,
        "--track-order".into(),
        order.join(","),
        "--no-date".into(),
        "--disable-track-statistics-tags".into(),
    ];
    if release {
        arguments.extend(["--title".into(), String::new()]);
    }
    let mut chapter_source = None;
    let mut chapter_only = None;
    match &req.chapters {
        Some(Chapters::File(path)) => {
            let path = resolve(base, path)?;
            leases.push(lock_input(&path)?);
            arguments.extend(["--chapters".into(), string_path(&path)?])
        }
        Some(Chapters::Source(path)) => {
            let path = resolve(base, path)?;
            if let Some(index) = sources.get(&path) {
                if !has_chapters(&inputs[*index].info) {
                    return Err("The selected source has no chapters".into());
                }
                chapter_source = Some(path);
            } else {
                leases.push(lock_input(&path)?);
                chapter_only = Some(path);
            }
        }
        None => {}
    }
    let mut dirs = req
        .font_dirs
        .iter()
        .map(|p| resolve(base, p))
        .collect::<Result<Vec<_>, _>>()?;
    let mut explicit = req
        .fonts
        .iter()
        .map(|p| resolve(base, p))
        .collect::<Result<Vec<_>, _>>()?;
    let mut files = Vec::new();
    for (index, media) in inputs.iter().enumerate() {
        let mut by_type: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for (track, (kind, _)) in req
            .tracks
            .iter()
            .zip(&expected)
            .filter(|(t, _)| t.source == media.path)
        {
            by_type.entry(kind).or_default().push(track.id.to_string());
            if release {
                arguments.extend(["--compression".into(), format!("{}:none", track.id)]);
            }
            for (option, value) in [
                ("--language", &track.language),
                ("--track-name", &track.name),
            ] {
                if let Some(v) = value {
                    if option == "--language" && v.trim().is_empty() {
                        continue;
                    }
                    arguments.extend([option.into(), format!("{}:{v}", track.id)]);
                }
            }
            for (option, value) in [
                ("--default-track-flag", track.default),
                ("--forced-display-flag", track.forced),
                ("--hearing-impaired-flag", track.hearing_impaired),
            ] {
                if let Some(v) = value {
                    arguments.extend([option.into(), format!("{}:{}", track.id, u8::from(v))]);
                }
            }
        }
        for (kind, take, skip) in [
            ("video", "--video-tracks", "--no-video"),
            ("audio", "--audio-tracks", "--no-audio"),
            ("subtitles", "--subtitle-tracks", "--no-subtitles"),
        ] {
            match by_type.get(kind) {
                Some(ids) => arguments.extend([take.into(), ids.join(",")]),
                None => arguments.push(skip.into()),
            }
        }
        if chapter_source.as_ref() != Some(&media.path) {
            arguments.push("--no-chapters".into());
        }
        arguments.extend([
            "--no-attachments".into(),
            "--no-global-tags".into(),
            "--no-track-tags".into(),
            "--no-buttons".into(),
            string_path(&media.path)?,
        ]);
        let folder = stage.path().join(index.to_string());
        if is_ass(&media.path) {
            let source = snapshot_source
                .filter(|(snapshot, original)| *snapshot == media.path && original.is_file())
                .map_or(media.path.as_path(), |(_, original)| original);
            let _lease = lock_input(source)?;
            attachments::read_ass(source, &folder, &mut dirs, &mut files)?;
        } else {
            read_attachments(media, &folder, &mut dirs, &mut files)?;
        }
    }
    if let Some(path) = &chapter_only {
        arguments.extend([
            "--no-video".into(),
            "--no-audio".into(),
            "--no-subtitles".into(),
            "--no-buttons".into(),
            "--no-attachments".into(),
            "--no-global-tags".into(),
            "--no-track-tags".into(),
            string_path(path)?,
        ]);
    }
    for path in &req.attachments {
        let path = resolve(base, path)?;
        if fonts::font_extension(&path) {
            explicit.push(path);
        } else {
            files.push(attachments::FileToAttach::local(path)?);
        }
    }
    for (font, lease) in fonts::select(coverage, &explicit, dirs, req.system_fonts.unwrap_or(true))?
    {
        leases.push(lease);
        if !files.iter().any(|file| file.path == font) {
            files.push(attachments::FileToAttach::local(font)?);
        }
    }
    let attachments = attachments::Inventory::append(files, &mut arguments, &mut leases)?;
    let options = stage.path().join("options.json");
    fs::write(
        &options,
        serde_json::to_vec(&arguments).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let mut warning = String::new();
    execute_with_warnings(
        media_command("mkvmerge")?
            .args(["--ui-language", "en", "--gui-mode"])
            .arg(format!("@{}", options.display())),
        Some(&mut warning),
    )?;
    let info = identify(&pending)?;
    if chapter_only.is_some() && !has_chapters(&info) {
        return Err("The selected source has no chapters".into());
    }
    attachments.verify(&pending, &info, stage.path())?;
    let tracks = info["tracks"].as_array().unwrap();
    if tracks.len() != expected.len() || has_chapters(&info) != req.chapters.is_some() {
        return Err("Muxed track, attachment or chapter inventory differs from the request".into());
    }
    for ((actual, (kind, codec)), track) in tracks.iter().zip(&expected).zip(&req.tracks) {
        let p = &actual["properties"];
        let timed_text = kind == "subtitles"
            && codec.as_str() == Some("Timed Text")
            && actual["codec"] == "SubRip/SRT"
            && p["codec_id"] == "S_TEXT/UTF8";
        if actual["type"] != kind.as_str()
            || (actual["codec"] != *codec && !timed_text)
            || track
                .name
                .as_ref()
                .is_some_and(|name| name != p["track_name"].as_str().unwrap_or(""))
            || [
                ("default_track", track.default),
                ("forced_track", track.forced),
                ("flag_hearing_impaired", track.hearing_impaired),
            ]
            .iter()
            .any(|(key, want)| want.is_some_and(|v| v != p[key].as_bool().unwrap_or(false)))
        {
            return Err(format!(
                "Unexpected output track properties for input track {}",
                track.id
            ));
        }
    }
    Ok(Muxed {
        pending,
        info,
        warning,
    })
}

pub fn versions() -> Result<String, String> {
    let mut versions = Vec::new();
    for name in ["mkvmerge", "mkvextract"] {
        let bytes = execute(media_command(name)?.arg("--version"))?;
        versions.push(String::from_utf8_lossy(&bytes).trim().to_owned());
    }
    Ok(versions.join(" / "))
}

pub fn run(args: &[OsString]) -> Result<(), String> {
    let usage = "hephaestus muxing inspect <media>\nhephaestus muxing --request <json> --output <mkv or release directory>\nTracks follow request order. Each track has source, id and optional language, name, default, forced, hearing_impaired. Chapters accept {\"file\":\"chapters.xml\"} or {\"source\":\"video.mkv\"}. Supply attachments for additional files, and fonts, font_dirs or system_fonts to select font sources. Embedded non-font attachments are retained. Input paths are relative to the request.\nAdd \"tagged\":{\"group\":\"Group\",\"series\":\"Title\",\"episode\":\"5\",\"credit\":\"Name\",\"bd\":false} for a tagged release (episode, credit and bd are optional). Tagged tracks must be exactly one video, one audio and one subtitle whose source is an ASS file; they keep their requested order, flags, names and languages. An unnamed subtitle track uses the group name. The subtitle keeps rendering Script Info keys, gets Title \"Title - 05\" and Original Script from credit, drops comments, blank events, actor names, non-scroll effects and styles not referenced by events or \\r, and keeps its [Fonts]/[Graphics] attachments. Font folders under the video and subtitle folders are searched first. --output is the release directory; the file is named \"[Group] Title - 05 [BD 1080p HEVC AAC] [CRC32].mkv\" after verification and is never overwritten.\nPrints JSON: path and warning; tagged releases add crc32, sha256, fonts and group.";
    match args {
        [flag] if flag == "--help" || flag == "-h" => {
            println!("{usage}");
            Ok(())
        }
        [action, file] if action == "inspect" => {
            let path = Path::new(file).canonicalize().map_err(|e| e.to_string())?;
            println!("{}", identify(&path)?);
            Ok(())
        }
        [request, file, output, dest] if request == "--request" && output == "--output" => {
            package(Path::new(file), Path::new(dest))
        }
        _ => Err(usage.into()),
    }
}
