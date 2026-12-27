use super::progress::{Progress, ffmpeg_stderr, run_child};
use hephaestus_platform::CommandWindow;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use std::{
    fs::{self, File},
    io::{BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use tempfile::NamedTempFile;
#[path = "cuts.rs"]
mod cuts;
#[path = "fast.rs"]
mod fast;
#[path = "models.rs"]
pub(super) mod models;
#[path = "quality.rs"]
mod quality;
#[path = "task_ui.rs"]
mod task_ui;

use hephaestus_ort::inference_threads;

struct VocalSession {
    session: ort::session::Session,
    _model_dir: Option<tempfile::TempDir>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Export {
    operation: String,
    source: PathBuf,
    output: PathBuf,
    ffmpeg: Option<PathBuf>,
    home: Option<PathBuf>,
    separator: Option<PathBuf>,
    model_dir: Option<PathBuf>,
    profile: Option<String>,
    engine: Option<String>,
    device: Option<String>,
    format: Option<String>,
    video: Option<PathBuf>,
    video_stream: Option<usize>,
    keyframe_suffix: Option<String>,
    #[serde(default)]
    stream: u32,
    range: Option<Span>,
    #[serde(default)]
    overwrite: bool,
    #[serde(default)]
    interactive: bool,
    #[serde(default)]
    allow_profile_install: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Span {
    start_ms: u64,
    end_ms: u64,
    #[serde(default)]
    line_count: usize,
}

pub(super) fn tool(spec: &Option<PathBuf>, name: &str) -> PathBuf {
    spec.clone()
        .unwrap_or_else(|| hephaestus_platform::tool(name))
}

fn waveform(
    r: &Export,
    temp: &mut File,
    progress: &mut Progress,
    duration: Option<u64>,
) -> Result<(), String> {
    let (minima, total) = decode_waveform(r, progress, duration)?;
    write_waveform(temp, r.range.as_ref(), minima, total)
}

fn decode_waveform(
    r: &Export,
    progress: &mut Progress,
    duration: Option<u64>,
) -> Result<(Vec<[i16; 2]>, u64), String> {
    let mut cmd = Command::new(tool(&r.ffmpeg, "ffmpeg"));
    cmd.hidden()
        .args(["-hide_banner", "-nostdin", "-v", "error", "-i"])
        .arg(&r.source);
    if let Some(s) = &r.range {
        let duration = s
            .end_ms
            .checked_sub(s.start_ms)
            .filter(|v| *v > 0)
            .ok_or("Invalid waveform span.")?;
        cmd.args([
            "-ss",
            &format!("{:.3}", s.start_ms as f64 / 1000.),
            "-t",
            &format!("{:.3}", duration as f64 / 1000.),
        ]);
    }
    let log = crate::audio_cache()
        .and_then(tempfile::tempfile_in)
        .map_err(|e| e.to_string())?;
    let mut process = cmd
        .args([
            "-map",
            &format!("0:a:{}", r.stream),
            "-vn",
            "-ac",
            "1",
            "-af",
            "aresample=first_pts=0",
            "-ar",
            "48000",
            "-f",
            "s16le",
            "pipe:1",
        ])
        .stdout(Stdio::piped())
        .stderr(log.try_clone().map_err(|e| e.to_string())?)
        .spawn()
        .map_err(|e| e.to_string())?;
    let _tracking = crate::monitor::track(&process);
    let mut decoder = BufReader::new(process.stdout.take().unwrap());
    let mut minima = Vec::new();
    let mut total = 0u64;
    let mut pair = [i16::MAX, i16::MIN];
    let mut bytes = [0u8; 96 * 256];
    let result = (|| -> std::io::Result<()> {
        let mut used = 0;
        loop {
            let n = decoder.read(&mut bytes[used..])?;
            let len = used + n;
            let previous = total;
            for b in bytes[..len].chunks_exact(2) {
                let sample = i16::from_le_bytes([b[0], b[1]]);
                pair = [pair[0].min(sample), pair[1].max(sample)];
                total += 1;
                if total % 48 == 0 {
                    minima.push(pair);
                    pair = [i16::MAX, i16::MIN];
                }
            }
            if previous / 48000 != total / 48000 {
                progress.media("Building the waveform", total * 1000 / 48, duration);
            }
            if n == 0 {
                if len % 2 != 0 {
                    return Err(std::io::Error::other("Incomplete PCM sample."));
                }
                break;
            }
            used = len % 2;
            if used != 0 {
                bytes[0] = bytes[len - 1];
            }
        }
        Ok(())
    })();
    drop(decoder);
    let status = process.wait().map_err(|e| e.to_string())?;
    result.map_err(|e| e.to_string())?;
    if !status.success() {
        use std::io::{Seek, SeekFrom};
        let mut log = log;
        let mut text = String::new();
        let _ = log.seek(SeekFrom::Start(0));
        let _ = log.take(8192).read_to_string(&mut text);
        return Err(format!("FFmpeg: {text}"));
    }
    if total == 0 {
        return Err("Audio stream is empty.".into());
    }
    if total % 48 != 0 {
        minima.push(pair);
    }
    Ok((minima, total))
}

fn write_waveform(
    temp: &mut File,
    range: Option<&Span>,
    mut minima: Vec<[i16; 2]>,
    total: u64,
) -> Result<(), String> {
    let mut header = json!({"type":"waveform","version":1,"sampleRate":48000,"channels":1,"bits":16,"amplitudeFormat":"s16","amplitudeMin":-32768,"amplitudeMax":32767,"pointLayout":"interleavedMinMax","durationMs":(total+24)/48,"totalSamples":total});
    if let Some(s) = range {
        header["sourceStartMs"] = s.start_ms.into();
        header["sourceEndMs"] = (s.start_ms as f64 + total as f64 / 48.).into();
        header["sourceDurationMs"] = (total as f64 / 48.).into();
        header["sourceLineCount"] = s.line_count.into();
        header["durationMs"] = (total as f64 / 48.).into();
    }
    let mut text = header.to_string();
    text.pop();
    let mut writer = BufWriter::new(temp);
    let write = (|| -> std::io::Result<()> {
        write!(writer, "{text},\"levels\":[")?;
        let mut scale = 1usize;
        loop {
            if scale > 1 {
                writer.write_all(b",")?;
            }
            write!(
                writer,
                "{{\"scale\":{scale},\"pointMs\":{scale},\"samplesPerPoint\":{},\"points\":{},\"peaks\":",
                48 * scale,
                minima.len()
            )?;
            serde_json::to_writer(&mut writer, minima.as_flattened())?;
            writer.write_all(b"}")?;
            if minima.len() == 1 {
                break;
            }
            for i in 0..minima.len().div_ceil(2) {
                let a = minima[2 * i];
                let b = minima.get(2 * i + 1).copied().unwrap_or(a);
                minima[i] = [a[0].min(b[0]), a[1].max(b[1])];
            }
            minima.truncate(minima.len().div_ceil(2));
            scale *= 2;
        }
        writer.write_all(b"]}\n")?;
        writer.flush()
    })();
    write.map_err(|e| e.to_string())
}

pub(super) fn waveform_lines(
    input: Value,
    lines: &[(u64, u64, usize)],
    progress: &mut Progress,
) -> Result<Value, String> {
    let mut r: Export = serde_json::from_value(input).map_err(|e| e.to_string())?;
    let first = lines
        .iter()
        .map(|s| s.0)
        .min()
        .ok_or("Select dialogue first.")?;
    let last = lines.iter().map(|s| s.1).max().unwrap();
    r.range = Some(Span {
        start_ms: first,
        end_ms: last,
        line_count: lines.len(),
    });
    prepare(&mut r)?;
    fs::create_dir_all(&r.output).map_err(|e| e.to_string())?;
    let stage = tempfile::tempdir_in(&r.output).map_err(|e| e.to_string())?;
    let stem = r
        .source
        .file_stem()
        .ok_or("Invalid audio file name.")?
        .to_string_lossy();
    let mut files = Vec::with_capacity(lines.len());
    for (i, (a, b, _)) in lines.iter().enumerate() {
        let name = format!("{stem}_{}_{a}_{b}.waveform.json", i + 1);
        check_destination(&r, &r.output.join(&name))?;
        files.push(stage.path().join(name));
    }
    progress.stage(0, 75, "Building the waveform")?;
    let (peaks, samples) =
        decode_waveform(&r, progress, Some((last - first).saturating_mul(1000)))?;
    progress.stage(75, 99, "Writing waveforms")?;
    for (i, (&(a, b, n), path)) in lines.iter().zip(&files).enumerate() {
        if crate::monitor::cancelled() {
            return Err("Cancelled.".into());
        }
        let start = a - first;
        let end = (b - first).min(peaks.len() as u64);
        if start >= end {
            return Err(format!(
                "Line {} starts beyond the end of the audio.",
                i + 1
            ));
        }
        let span = Span {
            start_ms: a,
            end_ms: b,
            line_count: n,
        };
        let count = (end * 48).min(samples) - start * 48;
        let mut file = File::create_new(path).map_err(|e| e.to_string())?;
        write_waveform(
            &mut file,
            Some(&span),
            peaks[start as usize..end as usize].to_vec(),
            count,
        )?;
        progress.fraction((i + 1) as f64 / lines.len() as f64, "Writing waveforms");
    }
    progress.stage(99, 100, "Saving outputs")?;
    publish(&r, stage, files)
}

fn keyframes(r: &Export, temp: &mut File, progress: &mut Progress) -> Result<(), String> {
    let ffmpeg = tool(&r.ffmpeg, "ffmpeg");
    let metadata = probe(&ffmpeg, &r.source, "V").unwrap_or_default();
    let track = r.video_stream.unwrap_or_else(|| default_video(&metadata));
    cuts::run(r, temp, progress, track, &metadata)
}

fn signal_stem(raw: &str) -> Result<&str, String> {
    let lower = raw.to_ascii_lowercase();
    let start = if lower.starts_with("vocals_") { 7 } else { 0 };
    let end = if lower.ends_with(" - vocals") {
        raw.len() - 9
    } else if lower.ends_with("_vocals") {
        raw.len() - 7
    } else {
        raw.len()
    };
    raw.get(start..end)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Invalid signal file name.".into())
}

fn signals(
    r: &Export,
    temp: &Path,
    stem: &str,
    progress: &mut Progress,
    duration: Option<u64>,
) -> Result<Vec<PathBuf>, String> {
    let home = r.home.as_deref().unwrap_or(Path::new("."));
    let graph = matches!(r.operation.as_str(), "all" | "signals");
    let (start, end) = progress.window();
    let split = if graph {
        start + (u16::from(end - start) * 4 / 5) as u8
    } else {
        end
    };
    progress.stage(start, split, "Decoding timing audio")?;
    let mut paths = super::signals::write(
        &r.source,
        temp,
        stem,
        home,
        &tool(&r.ffmpeg, "ffmpeg"),
        r.stream,
        &r.operation,
        progress,
        duration,
    )
    .map_err(|e| e.to_string())?;
    if graph {
        let graph = temp.join(format!("{stem}.waveform.json"));
        let mut file = File::create(&graph).map_err(|e| e.to_string())?;
        progress.stage(split, end, "Building the waveform")?;
        waveform(r, &mut file, progress, duration)?;
        paths.push(graph);
    }
    Ok(paths)
}

#[cfg(unix)]
fn lock_publication(folder: &Path) -> std::io::Result<File> {
    let dir = File::open(folder)?;
    let start = std::time::Instant::now();
    loop {
        match dir.try_lock() {
            Ok(()) => return Ok(dir),
            Err(std::fs::TryLockError::WouldBlock) if start.elapsed().as_secs() < 30 => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "Timed out waiting to publish in the output folder.",
                ));
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(e),
        }
    }
}

#[cfg(windows)]
fn lock_publication(folder: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::{
        Foundation::ERROR_SHARING_VIOLATION, Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE,
    };

    let path = folder.join(".hephaestus-timing.lock");
    let start = Instant::now();
    loop {
        match File::options()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
            .open(&path)
        {
            Ok(file) => return Ok(file),
            Err(e)
                if e.kind() == std::io::ErrorKind::AlreadyExists
                    || e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) =>
            {
                if start.elapsed() >= Duration::from_secs(30) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "Timed out waiting to publish in the output folder.",
                    ));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(e),
        }
    }
}

fn check_destination(r: &Export, out: &Path) -> Result<(), String> {
    if out.exists() && (!r.overwrite || !out.is_file()) {
        return Err(format!("Output already exists: {}", out.display()));
    }
    if out.is_symlink() {
        return Err(format!(
            "Refusing to replace a symbolic link: {}",
            out.display()
        ));
    }
    #[cfg(windows)]
    if out.is_file() {
        use std::os::windows::fs::OpenOptionsExt;
        File::options()
            .read(true)
            .share_mode(0)
            .open(out)
            .map_err(|e| format!("Cannot replace {}: {e}", out.display()))?;
    }
    if let Ok(dest) = out.canonicalize() {
        if std::iter::once(&r.source)
            .chain(r.video.iter())
            .any(|p| p.canonicalize().is_ok_and(|s| s == dest))
        {
            return Err("An output would replace an input.".into());
        }
    }
    Ok(())
}

fn publish(r: &Export, temp: tempfile::TempDir, paths: Vec<PathBuf>) -> Result<Value, String> {
    let _lock = lock_publication(&r.output).map_err(|e| e.to_string())?;
    let backup = temp.path().join("previous");
    fs::create_dir(&backup).map_err(|e| e.to_string())?;
    let outputs = paths
        .iter()
        .map(|p| r.output.join(p.file_name().unwrap()))
        .collect::<Vec<_>>();
    for out in &outputs {
        check_destination(r, out)?;
    }
    let mut applied: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (src, out) in paths.iter().zip(&outputs) {
        let previous = backup.join(out.file_name().unwrap());
        let commit = (|| -> std::io::Result<()> {
            if out.is_file() {
                fs::copy(out, &previous)?;
            }
            if r.overwrite {
                fs::rename(src, out)?;
            } else {
                fs::hard_link(src, out).or_else(|_| {
                    use std::fs::OpenOptions;
                    let mut dest = OpenOptions::new().create_new(true).write(true).open(out)?;
                    if let Err(e) = std::io::copy(&mut File::open(src)?, &mut dest) {
                        drop(dest);
                        fs::remove_file(out)?;
                        return Err(e);
                    }
                    Ok(())
                })?;
            }
            Ok(())
        })();
        if let Err(error) = commit {
            let mut failures = Vec::new();
            for (dest, bak) in applied.into_iter().rev() {
                let restored = if Path::new(&bak).is_file() {
                    fs::rename(&bak, &dest)
                } else {
                    fs::remove_file(&dest)
                };
                if let Err(e) = restored {
                    failures.push(format!("{}: {e}", dest.display()));
                }
            }
            if !failures.is_empty() {
                let location = temp.keep();
                return Err(format!(
                    "{error}. Could not restore {}. Backups: {}",
                    failures.join(", "),
                    location.join("previous").display()
                ));
            }
            return Err(error.to_string());
        }
        applied.push((out.to_owned(), previous));
    }
    Ok(json!({"outputs":outputs}))
}

fn ffprobe(ffmpeg: &Path) -> PathBuf {
    let sibling = ffmpeg.with_file_name(format!("ffprobe{}", std::env::consts::EXE_SUFFIX));
    if sibling.is_file() {
        sibling
    } else {
        tool(&None, "ffprobe")
    }
}

pub(super) fn probe(ffmpeg: &Path, source: &Path, stream: &str) -> Option<Value> {
    let out = Command::new(ffprobe(ffmpeg))
        .hidden()
        .args(["-v", "error", "-select_streams", stream, "-show_entries", "stream=duration:stream_disposition=default:stream_tags=duration,language:format=duration,format_name", "-of", "json"])
        .arg(source).output().ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice(&out.stdout).ok()
}

pub(super) fn default_video(metadata: &Value) -> usize {
    metadata["streams"]
        .as_array()
        .and_then(|tracks| tracks.iter().position(|t| t["disposition"]["default"] == 1))
        .unwrap_or(0)
}

fn media_duration_us(ffmpeg: &Path, source: &Path, stream: &str) -> Option<u64> {
    duration_us(&probe(ffmpeg, source, stream)?, 0)
}

pub(super) fn duration_us(metadata: &Value, index: usize) -> Option<u64> {
    let stream = metadata["streams"].get(index)?;
    let seconds = stream["duration"]
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
        .or_else(|| {
            let tag = stream["tags"]
                .as_object()?
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("duration"))?
                .1
                .as_str()?;
            tag.split(':')
                .try_fold(0., |s, part| Some(s * 60. + part.parse::<f64>().ok()?))
        })
        .or_else(|| metadata["format"]["duration"].as_str()?.parse::<f64>().ok())?;
    (seconds.is_finite() && seconds > 0.).then_some((seconds * 1_000_000.) as u64)
}

fn convert(
    ffmpeg: &Path,
    source: &Path,
    stream: u32,
    target: &Path,
    args: &[&str],
    mut on_time: impl FnMut(u64),
) -> Result<(), String> {
    let mut cmd = Command::new(ffmpeg);
    cmd.hidden()
        .args([
            "-hide_banner",
            "-nostdin",
            "-v",
            "error",
            "-nostats",
            "-progress",
            "pipe:1",
            "-i",
        ])
        .arg(source)
        .args(["-map", &format!("0:a:{stream}"), "-vn"])
        .args(args)
        .arg(target);
    run_child(&mut cmd, "FFmpeg", |line| {
        if let Some(us) = line
            .strip_prefix("out_time_us=")
            .and_then(|time| time.parse().ok())
        {
            on_time(us);
        }
    })
}

fn vocal_resources(r: &Export, profile: &str) -> Result<PathBuf, String> {
    profile_files(
        r.separator.as_deref(),
        r.home.as_deref(),
        r.model_dir.as_deref(),
        profile,
    )
}

fn profile_files(
    separator: Option<&Path>,
    home: Option<&Path>,
    models: Option<&Path>,
    profile: &str,
) -> Result<PathBuf, String> {
    let model = [
        models.map(Path::to_owned),
        separator.map(|dir| dir.join("models")),
        hephaestus_ort::resource("providers/separator/models"),
        home.map(|p| p.join("providers/separator/models")),
    ]
    .into_iter()
    .flatten()
    .flat_map(|dir| [dir.join(profile), dir])
    .find(|dir| {
        let names = if profile == "quality" {
            quality::NAMES
        } else {
            fast::NAMES
        };
        names.iter().any(|name| dir.join(name).is_file())
    })
    .ok_or(if profile == "quality" {
        "Import BS-RoFormer 317 in Settings > Import model or select Fast (MDX-Net)."
    } else {
        "Install Fast or run hephaestus import-model FILE --home DIRECTORY with MDX-Net Inst HQ 5."
    })?;
    Ok(model)
}

pub fn check_vocal_profile(home: &Path, profile: &str, device: &str) -> Result<String, String> {
    if !matches!(profile, "fast" | "quality") || !matches!(device, "auto" | "cuda" | "cpu") {
        return Err("Unsupported separation profile or device.".into());
    }
    let model = profile_files(None, Some(home), None, profile)?;
    if profile == "fast" {
        let model = fast::verified_model(&model)?;
        let (_runtime, gpu) = fast::load_runtime(home, device)?;
        let (_, gpu) = fast::open_model(&model, gpu, device)?;
        return Ok(format!("MDX-Net ({})", if gpu { "CUDA" } else { "CPU" }));
    }
    let model = quality::verified_model(&model)?;
    let (_runtime, gpu) = fast::load_runtime(home, device)?;
    let (_, gpu) = quality::open_model(&model, gpu, device)?;
    Ok(format!(
        "BS-RoFormer, ONNX Runtime ({})",
        if gpu { "CUDA" } else { "CPU" }
    ))
}

fn separate(
    r: &Export,
    temp: &Path,
    ffmpeg: &Path,
    progress: &mut Progress,
) -> Result<PathBuf, String> {
    let profile = r.profile.as_deref().unwrap_or("quality");
    let device = r.device.as_deref().unwrap_or("auto");
    if !matches!(profile, "quality" | "fast") || !matches!(device, "auto" | "cpu" | "cuda") {
        return Err("Unsupported separation profile or device.".into());
    }
    if r.engine.as_deref().is_some_and(|engine| engine != "native") {
        return Err("Use the native engine for MDX-Net and BS-RoFormer.".into());
    }
    let model = vocal_resources(r, profile)?;
    fast::separate(r, &model, device, temp, ffmpeg, progress)
}

fn group(r: &Export, progress: &mut Progress) -> Result<Value, String> {
    let raw = r
        .source
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or("Invalid source file name.")?;
    let separation = matches!(r.operation.as_str(), "isolate" | "all");
    let stem = if !separation { signal_stem(raw)? } else { raw };
    let format = r.format.as_deref().unwrap_or("opus");
    if !matches!(format, "opus" | "wav") {
        return Err("Choose WAV or Opus for vocals.".into());
    }
    let mut video = r.video.as_deref();
    if video.is_none()
        && !r.interactive
        && !r.allow_profile_install
        && r.operation == "all"
        && r.source
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|s| {
                matches!(
                    s.to_ascii_lowercase().as_str(),
                    "mkv" | "mp4" | "avi" | "mov" | "ts" | "m4v" | "webm"
                )
            })
    {
        video = Some(&r.source);
    }
    let suffix = r.keyframe_suffix.as_deref().unwrap_or("_keyframes.log");
    if suffix.is_empty()
        || suffix.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || video.is_some_and(|v| !v.is_file())
    {
        return Err("Invalid keyframe video or filename suffix.".into());
    }
    fs::create_dir_all(&r.output).map_err(|e| e.to_string())?;
    if video.is_some() && r.operation != "isolate" {
        check_destination(r, &r.output.join(format!("{stem}{suffix}")))?;
    }
    let tmp = tempfile::Builder::new()
        .prefix(".timing-")
        .tempdir_in(&r.output)
        .map_err(|e| e.to_string())?;
    let mut analysis = r.clone();
    let mut paths = Vec::new();
    let mut details = None;
    let mut duration = None;
    let ffmpeg = tool(&r.ffmpeg, "ffmpeg");
    let (encode_start, signals_start, keys_start) =
        match (separation, r.operation == "all", video.is_some()) {
            (true, true, true) => (76, 85, 96),
            (true, true, false) => (78, 88, 99),
            (true, false, _) => (88, 99, 99),
            (false, _, true) => (0, 0, 60),
            (false, _, false) => (0, 0, 99),
        };
    if separation {
        let vocal_name = format!("{stem} - Vocals.{format}");
        check_destination(r, &r.output.join(&vocal_name))?;
        progress.stage(0, encode_start, "Extracting audio")?;
        analysis.source = separate(r, tmp.path(), &ffmpeg, progress)?;
        analysis.stream = 0;
        let report = File::open(tmp.path().join("separation.json")).map_err(|e| e.to_string())?;
        let separation: Value = serde_json::from_reader(report).map_err(|e| e.to_string())?;
        duration = separation["audio_seconds"]
            .as_f64()
            .map(|s| (s * 1_000_000.) as u64);
        details = Some(separation);
        let vocals = tmp.path().join(vocal_name);
        let args: &[&str] = if format == "wav" {
            &[
                "-c:a",
                "pcm_s24le",
                "-map_metadata",
                "-1",
                "-fflags",
                "+bitexact",
            ]
        } else {
            &[
                "-ac",
                "2",
                "-ar",
                "48000",
                "-c:a",
                "libopus",
                "-b:a",
                "192k",
                "-vbr",
                "on",
                "-compression_level",
                "10",
                "-application",
                "audio",
                "-map_metadata",
                "-1",
            ]
        };
        progress.stage(encode_start, signals_start, "Encoding vocals")?;
        convert(&ffmpeg, &analysis.source, 0, &vocals, args, |us| {
            progress.media("Encoding vocals", us, duration);
        })?;
        paths.push(vocals);
    } else if progress.enabled() {
        duration = media_duration_us(&ffmpeg, &r.source, &format!("a:{}", r.stream));
    }
    if r.operation != "isolate" {
        progress.stage(signals_start, keys_start, "Decoding timing audio")?;
        paths.extend(signals(&analysis, tmp.path(), stem, progress, duration)?);
        if let Some(video) = video {
            progress.stage(keys_start, 99, "Generating keyframes")?;
            let log = tmp.path().join(format!("{stem}{suffix}"));
            let mut stream = File::create_new(&log).map_err(|e| e.to_string())?;
            let request = Export {
                source: video.to_owned(),
                output: log.clone(),
                ..r.clone()
            };
            keyframes(&request, &mut stream, progress)?;
            paths.push(log);
        }
    }
    paths.sort();
    progress.stage(99, 100, "Saving outputs")?;
    let mut result = publish(r, tmp, paths)?;
    if let Some(details) = details {
        result["separation"] = details;
    }
    Ok(result)
}

pub(super) fn run(
    mut input: Value,
    base: &Path,
    progress: &mut Progress,
    background: Option<File>,
) -> Result<Value, String> {
    if let Some(fields) = input.as_object_mut() {
        if fields.get("operation").and_then(Value::as_str) == Some("keyframes")
            && let Some(track) = fields.remove("stream")
        {
            fields.entry("video_stream").or_insert(track);
        }
        if let Some(name) = fields.remove("detector") {
            if !name.is_null() && !matches!(name.as_str(), Some("rust")) {
                return Err("Unknown keyframe detector.".into());
            }
        }
    }
    let mut r: Export = serde_json::from_value(input).map_err(|e| e.to_string())?;
    if r.video_stream.is_some_and(|n| n > i32::MAX as usize) {
        return Err("Invalid video track number.".into());
    }
    r.source = base.join(r.source);
    r.output = base.join(r.output);
    for path in [
        &mut r.video,
        &mut r.home,
        &mut r.separator,
        &mut r.model_dir,
    ]
    .into_iter()
    .flatten()
    {
        *path = base.join(&*path);
    }
    if let Some(path) = &mut r.ffmpeg {
        if path.components().count() > 1 {
            *path = base.join(&*path);
        }
    }
    if r.interactive {
        if !matches!(
            r.operation.as_str(),
            "isolate" | "all" | "signals" | "retimes" | "spectral" | "envelope" | "keyframes"
        ) {
            return Err("Unsupported interactive export.".into());
        }
        if matches!(r.operation.as_str(), "isolate" | "all")
            && r.profile.is_none()
            && vocal_resources(&r, "quality").is_err()
            && vocal_resources(&r, "fast").is_ok()
        {
            r.profile = Some("fast".into());
        }
        if let Some(pipe) = background {
            return task_ui::run(r, pipe);
        }
        let Some(selected) = task_ui::select(r)? else {
            return Ok(Value::Null);
        };
        r = selected;
    }
    if let Some(install) = prepare(&mut r)? {
        return Ok(install);
    }
    execute(r, progress)
}

fn prepare(r: &mut Export) -> Result<Option<Value>, String> {
    if r.operation == "keyframes"
        && (r.output.is_dir()
            || (r.interactive && !r.output.exists() && r.output.extension().is_none()))
    {
        let suffix = r.keyframe_suffix.as_deref().unwrap_or("_keyframes.log");
        if suffix.is_empty() || suffix.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) {
            return Err("Invalid keyframe filename suffix.".into());
        }
        let stem = r
            .source
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or("Invalid video filename.")?;
        r.output.push(format!("{stem}{suffix}"));
    }
    if r.range.is_some() && r.operation != "waveform" {
        return Err("A time range is supported only for waveform export.".into());
    }
    if !r.source.is_file() || r.stream > 63 {
        return Err("Invalid input file or stream number.".into());
    }
    if r.source
        .canonicalize()
        .ok()
        .zip(r.output.canonicalize().ok())
        .is_some_and(|(a, b)| a == b)
    {
        return Err("Choose an output different from the source.".into());
    }
    if r.interactive && r.allow_profile_install && matches!(r.operation.as_str(), "isolate" | "all")
    {
        let profile = r.profile.as_deref().unwrap_or("quality");
        if matches!(profile, "quality" | "fast") && vocal_resources(r, profile).is_err() {
            r.interactive = false;
            return Ok(Some(json!({"install_vocal_profile": profile, "resume": r})));
        }
    }
    Ok(None)
}

fn execute(r: Export, progress: &mut Progress) -> Result<Value, String> {
    if matches!(
        r.operation.as_str(),
        "signals" | "retimes" | "spectral" | "envelope" | "isolate" | "all"
    ) {
        return group(&r, progress);
    }
    let parent = r.output.parent().ok_or("Invalid output path.")?;
    if r.output.is_dir()
        || r.output.file_name().is_none_or(|n| {
            n.to_string_lossy()
                .contains([':', '*', '?', '"', '<', '>', '|'])
        })
    {
        return Err("Invalid output filename.".into());
    }
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    check_destination(&r, &r.output)?;
    let mut temp = NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    match r.operation.as_str() {
        "waveform" => {
            progress.stage(0, 99, "Building the waveform")?;
            let duration = if !progress.enabled() {
                None
            } else if let Some(s) = &r.range {
                Some(s.end_ms.saturating_sub(s.start_ms) * 1000)
            } else {
                media_duration_us(
                    &tool(&r.ffmpeg, "ffmpeg"),
                    &r.source,
                    &format!("a:{}", r.stream),
                )
            };
            waveform(&r, temp.as_file_mut(), progress, duration)?
        }
        "keyframes" => {
            progress.stage(0, 99, "Generating keyframes")?;
            keyframes(&r, temp.as_file_mut(), progress)?
        }
        _ => return Err("Unknown timing export operation.".into()),
    }
    progress.stage(99, 100, "Saving output")?;
    temp.as_file().sync_all().map_err(|e| e.to_string())?;
    if r.overwrite {
        temp.persist(&r.output)
    } else {
        temp.persist_noclobber(&r.output)
    }
    .map_err(|e| e.to_string())?;
    Ok(json!({"outputs":[r.output]}))
}
