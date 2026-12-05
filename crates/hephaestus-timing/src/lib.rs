mod loud;
mod mdx;
mod automatic;
mod export;
mod monitor;
mod progress;
mod signals;
use rustfft::{FftPlanner, num_complex::Complex32};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    fs::{self, File},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

mod ui;
mod vad;

#[derive(Clone, Deserialize)]
pub struct Line {
    id: usize,
    start_ms: i64,
    end_ms: i64,
    text: String,
    #[serde(default)]
    chars: Option<usize>,
}

#[derive(Deserialize)]
struct Request {
    audio: PathBuf,
    #[serde(default)]
    ffmpeg: Option<PathBuf>,
    #[serde(default)]
    home: Option<PathBuf>,
    #[serde(default)]
    stream: u32,
    #[serde(default)]
    keyframes: Vec<i64>,
    lines: Vec<Line>,
    #[serde(default)]
    vocals: Option<PathBuf>,
}

#[derive(Clone, Serialize)]
struct Proposal {
    id: usize,
    start_ms: i64,
    end_ms: i64,
    cps: f64,
}

struct Scene {
    line: Line,
    proposed: Proposal,
    start: i64,
    end: i64,
    speech: Vec<(i64, i64)>,
    keys: Vec<i64>,
    peaks: Vec<Vec<[i16; 2]>>,
    sample_count: usize,
    spectrogram: Vec<u8>,
    columns: usize,
}

fn audible(
    ffmpeg: &Option<PathBuf>,
    src: &Path,
    start: i64,
    end: i64,
    stream: u32,
) -> Result<Vec<i16>, String> {
    let mut command = Command::new(export::tool(ffmpeg, "ffmpeg"));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let result = command
        .args([
            "-nostdin",
            "-hide_banner",
            "-v",
            "error",
            "-ss",
            &format!("{:.3}", start as f64 / 1000.),
            "-i",
        ])
        .arg(src)
        .args([
            "-t",
            &format!("{:.3}", (end - start) as f64 / 1000.),
            "-map",
            &format!("0:a:{stream}"),
            "-ac",
            "1",
            "-af",
            "aresample=first_pts=0",
            "-ar",
            "16000",
            "-f",
            "s16le",
            "pipe:1",
        ])
        .output()
        .map_err(|e| e.to_string())?;
    if !result.status.success() {
        return Err(String::from_utf8_lossy(&result.stderr).into_owned());
    }
    Ok(result
        .stdout
        .chunks_exact(2)
        .map(|v| i16::from_le_bytes([v[0], v[1]]))
        .collect())
}

fn pyramid(pcm: &[i16]) -> Vec<Vec<[i16; 2]>> {
    let mut values: Vec<_> = pcm
        .chunks(16)
        .map(|c| [*c.iter().min().unwrap(), *c.iter().max().unwrap()])
        .collect();
    let mut levels = Vec::new();
    while !values.is_empty() {
        let next = if values.len() > 1 {
            values
                .chunks(2)
                .map(|p| {
                    [
                        p.first().unwrap()[0].min(p.last().unwrap()[0]),
                        p.first().unwrap()[1].max(p.last().unwrap()[1]),
                    ]
                })
                .collect()
        } else {
            Vec::new()
        };
        levels.push(values);
        values = next;
    }
    levels
}

struct Spectrum {
    fft: Arc<dyn rustfft::Fft<f32>>,
    hann: [f32; 512],
    bins: [usize; 96],
    data: Vec<Complex32>,
    scratch: Vec<Complex32>,
}

impl Spectrum {
    fn new() -> Self {
        let fft = FftPlanner::<f32>::new().plan_fft_forward(512);
        let scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
        Self {
            fft,
            hann: std::array::from_fn(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / 511.).cos()),
            bins: std::array::from_fn(|y| (1. + (y as f32 / 95.).powf(2.) * 254.) as usize),
            data: vec![Complex32::default(); 512],
            scratch,
        }
    }

    fn render(&mut self, pcm: &[i16]) -> (Vec<u8>, usize) {
        let columns = pcm.len().div_ceil(160).clamp(1, 900);
        let mut pixels = vec![0; columns * self.bins.len()];
        for x in 0..columns {
            let pos = x * pcm.len() / columns;
            for (i, value) in self.data.iter_mut().enumerate() {
                let sample = (pos + i).checked_sub(256).and_then(|index| pcm.get(index));
                *value = Complex32::new(sample.map_or(0., |v| f32::from(*v) / 32768.) * self.hann[i], 0.);
            }
            self.fft.process_with_scratch(&mut self.data, &mut self.scratch);
            for (y, &bin) in self.bins.iter().enumerate() {
                let db = 20. * (self.data[bin].norm() / 256.).max(0.0001).log10();
                pixels[(95 - y) * columns + x] = ((db + 80.) * 255. / 80.).clamp(0., 255.) as u8;
            }
        }
        (pixels, columns)
    }
}

fn energy_intervals(pcm: &[i16], offset: i64) -> Vec<(i64, i64)> {
    let mut regions: Vec<(i64, i64)> = Vec::new();
    for (i, chunk) in pcm.chunks(160).enumerate() {
        if chunk.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / (chunk.len() as f64)
            < 64f64.powi(2)
        {
            continue;
        }
        let t = offset + i as i64 * 10;
        if let Some(last) = regions.last_mut()
            && t <= last.1 + 40
        {
            last.1 = t + 10;
        } else {
            regions.push((t, t + 10));
        }
    }
    regions
}

impl Request {
    fn review(&mut self) -> Result<Vec<Scene>, String> {
        if self.lines.is_empty() {
            return Err("Select at least one dialogue line.".into());
        }
        let mut seen = std::collections::HashSet::new();
        if self.lines.iter().any(|l| {
            l.start_ms < 0
                || l.end_ms <= l.start_ms
                || l.end_ms > i64::from(i32::MAX)
                || !seen.insert(l.id)
        }) {
            return Err("Selected times or line identifiers are invalid.".into());
        }
        self.keyframes.sort_unstable();
        self.keyframes.dedup();
        let mut voice = self.home.as_deref().map(vad::Voice::load).transpose()?;
        let mut spectrum = Spectrum::new();
        let mut order: Vec<_> = self.lines.iter().collect();
        order.sort_by_key(|l| l.start_ms);
        let mut ends: Vec<_> = order.iter().map(|l| l.end_ms).collect();
        ends.sort_unstable();
        let mut scenes = Vec::new();
        let mut i = 0;
        while i < order.len() {
            let start = (order[i].start_ms - 750).max(0);
            let mut end = order[i].end_ms + 750;
            let mut j = i + 1;
            while j < order.len()
                && order[j].start_ms - 750 <= end
                && order[j].end_ms - start <= 120000
            {
                end = end.max(order[j].end_ms + 750);
                j += 1;
            }
            let source = self.vocals.as_deref().unwrap_or(&self.audio);
            let pcm = audible(
                &self.ffmpeg,
                source,
                start,
                end,
                if self.vocals.is_some() {
                    0
                } else {
                    self.stream
                },
            )?;
            let regions = if let Some(vad) = voice.as_mut() {
                vad.intervals(&pcm, start)?
            } else {
                energy_intervals(&pcm, start)
            };
            for line in &order[i..j] {
                let left = (line.start_ms - 750).max(start);
                let right = (line.end_ms + 750).min(end);
                let lo = ((left - start) * 16) as usize;
                let hi = (((right - start) * 16) as usize).min(pcm.len());
                let samples = &pcm[lo.min(hi)..hi];
                let speech: Vec<_> = regions
                    .iter()
                    .filter(|(s, e)| *s < right && *e > left)
                    .copied()
                    .collect();
                let relevant: Vec<_> = speech
                    .iter()
                    .filter(|(s, e)| *s < line.end_ms && *e > line.start_ms)
                    .collect();
                let mut a = line.start_ms;
                let mut b = line.end_ms;
                if let (Some(first), Some(last)) = (relevant.first(), relevant.last()) {
                    a = (first.0 - 120).max(left);
                    b = (last.1 + 180).min(right);
                }
                let keys: Vec<_> = self
                    .keyframes
                    .iter()
                    .copied()
                    .filter(|t| *t >= left && *t <= right)
                    .collect();
                let snap = |t: i64| {
                    keys.iter()
                        .min_by_key(|v| (**v - t).abs())
                        .filter(|v| (**v - t).abs() <= 60)
                        .copied()
                        .unwrap_or(t)
                };
                let pair = (snap(a), snap(b));
                if !relevant.is_empty() && pair.0 < pair.1 {
                    (a, b) = pair;
                }
                let preceding = ends.partition_point(|&end| end <= line.start_ms);
                if preceding > 0 {
                    a = a.max((ends[preceding - 1] + line.start_ms) / 2);
                }
                let following = order.partition_point(|next| next.start_ms < line.end_ms);
                if let Some(next) = order.get(following) {
                    b = b.min((line.end_ms + next.start_ms) / 2);
                }
                if b <= a {
                    (a, b) = (line.start_ms, line.end_ms);
                }
                let (spectrogram, columns) = spectrum.render(samples);
                let chars = line
                    .chars
                    .unwrap_or_else(|| line.text.chars().filter(|c| !c.is_whitespace()).count());
                let proposed = Proposal {
                    id: line.id,
                    start_ms: a,
                    end_ms: b,
                    cps: chars as f64 * 1000. / (b - a).max(1) as f64,
                };
                scenes.push(Scene {
                    line: (*line).clone(),
                    proposed,
                    start: left,
                    end: right,
                    speech,
                    keys,
                    peaks: pyramid(samples),
                    sample_count: samples.len(),
                    spectrogram,
                    columns,
                });
            }
            i = j;
        }
        Ok(scenes)
    }
}

pub fn check_voice(home: &Path) -> Result<(), String> {
    vad::Voice::load(home).map(|_| ())
}

pub fn check_vocal_runtime(home: &Path) -> Result<String, String> {
    use std::os::windows::process::CommandExt;

    let (_, python) = export::separator_runtime(None, Some(home))
        .ok_or("Cannot locate the vocal separation runtime.")?;
    let result = export::python_command(&python)?
        .creation_flags(0x08000000)
        .args(["-I", "-B", "--version"])
        .output()
        .map_err(|e| e.to_string())?;
    if !result.status.success() {
        return Err(format!("The vocal separation runtime stopped with {}.", result.status));
    }
    Ok(String::from_utf8_lossy(&result.stdout).trim().to_owned())
}

pub fn run(args: &[OsString]) -> Result<(), String> {
    let usage = "hephaestus timing --request INPUT --output OUTPUT [--progress]\nFields: audio, lines [{id,start_ms,end_ms,text}], keyframes (ms), optional stream, ffmpeg, vocals and home (Silero VAD installation).\nExports use operation (waveform, keyframes, signals, isolate or all), source and output.\nFor vocals select profile (quality or fast), format (wav or opus), device, and optional separator and model_dir folders. Keyframes use adaptive cut detection and Aegisub keyframe format v1. Set video_stream to the zero-based video track index or use the default track. Use device=cpu to disable CUDA decoding. Add --progress to write export progress to stderr.";
    match args {
        [h] if h == "--help" => {
            println!("{usage}");
            Ok(())
        }
        [f, p, g, o, options @ ..] if f == "--request" && g == "--output" && (options.is_empty() || matches!(options, [flag] if flag == "--progress")) => {
            let p = Path::new(p);
            let raw:serde_json::Value=serde_json::from_reader(File::open(p).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
            if raw.get("operation").is_some() {
                let mut progress = if !options.is_empty() {
                    progress::Progress::new(std::io::stderr())
                } else {
                    progress::Progress::default()
                };
                let result = export::run(raw, p.parent().unwrap_or(Path::new(".")), &mut progress, None)?;
                fs::write(o, result.to_string()).map_err(|e| e.to_string())?;
                if !result.is_null() { progress.complete(); }
                return Ok(());
            }
            if raw["automatic"] == true {
                let result = automatic::open(raw)?;
                return fs::write(o, result.to_string()).map_err(|e| e.to_string());
            }
            let mut r: Request = serde_json::from_value(raw)
                .map_err(|e| e.to_string())?;
            if let Some(base) = p.parent() {
                r.audio = base.join(r.audio);
                r.vocals = r.vocals.map(|v| base.join(v));
                r.home = r.home.map(|v| base.join(v));
            }
            let result=r.review()?.into_iter().map(|s|serde_json::json!({"id":s.proposed.id,"start_ms":s.proposed.start_ms,"end_ms":s.proposed.end_ms,"cps":s.proposed.cps,"speech":s.speech,"peak_levels":s.peaks.len(),"spectrum_columns":s.columns})).collect::<Vec<_>>();
            fs::write(
                o,
                serde_json::to_vec(&serde_json::json!({"lines":result}))
                    .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())
        }
        [f, p] if f == "--session" => {
            let name = p
                .to_str()
                .and_then(|s| s.strip_prefix(r"\\.\pipe\hephaestus-"));
            if !name.is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())) {
                return Err("Invalid timing session.".into());
            }
            let mut file = File::options()
                .read(true)
                .write(true)
                .open(p)
                .map_err(|e| e.to_string())?;
            let mut progress = progress::Progress::default();
            let result = (|| {
                let mut buf = Vec::new();
                BufReader::new(&file)
                    .take(8 * 1024 * 1024 + 1)
                    .read_until(b'\n', &mut buf)
                    .map_err(|e| e.to_string())?;
                if buf.len() > 8 * 1024 * 1024 {
                    return Err("Timing request is too large.".into());
                }
                let raw:serde_json::Value=serde_json::from_slice(&buf).map_err(|e|e.to_string())?;
                if raw.get("operation").is_some() {
                    let background = if raw["interactive"].as_bool() == Some(true) {
                        File::options().read(true).write(true).open(format!("{}-background", p.to_string_lossy())).ok()
                    } else {
                        None
                    };
                    if background.is_none()
                        && let Ok(pipe) = File::options().write(true).open(format!("{}-progress", p.to_string_lossy()))
                    {
                        progress = progress::Progress::new(pipe);
                    }
                    return export::run(raw, Path::new("."), &mut progress, background);
                }
                if raw["automatic"] == true {
                    if automatic::is_tools(&raw)? {
                        let pipe = File::options()
                            .read(true)
                            .write(true)
                            .open(format!("{}-background", p.to_string_lossy()))
                            .map_err(|e| e.to_string())?;
                        return automatic::background(raw, pipe);
                    }
                    return automatic::open(raw);
                }
                let mut r: Request = serde_json::from_value(raw).map_err(|e| e.to_string())?;
                let scenes = r.review()?;
                ui::edit(r, scenes)
            })();
            let text = match &result {
                Ok(value) => value.to_string(),
                Err(e) => e.clone(),
            };
            if !result.as_ref().is_ok_and(|value| value.get("background").is_some()) {
                file.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
            }
            if result.as_ref().is_ok_and(|value| !value.is_null()) { progress.complete(); }
            result.map(|_| ())
        }
        _ => Err(usage.into()),
    }
}
