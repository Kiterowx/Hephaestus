use super::{Export, Progress, ffmpeg_stderr, tool};
use std::{
    fs::File,
    io::{self, BufWriter, Read, Write},
    os::windows::process::CommandExt,
    process::{Command, Stdio},
};

const BYTES: usize = 128 * 72 * 3;

fn difference(a: &[u8], b: &[u8]) -> f64 {
    let sum: u32 = a
        .iter()
        .zip(b)
        .map(|(&x, &y)| u32::from(x.abs_diff(y)))
        .sum();
    f64::from(sum) / BYTES as f64
}

fn analyze(mut input: impl Read) -> io::Result<Vec<usize>> {
    let mut frame = vec![0; BYTES];
    let mut previous = frame.clone();
    let mut before_jump = frame.clone();
    let mut jump = 0;
    let mut histogram = [0i32; 48];
    let mut scores = Vec::new();
    loop {
        let n = input.read(&mut frame)?;
        if n == 0 {
            break;
        }
        input.read_exact(&mut frame[n..])?;
        let mut bins = [0i32; 48];
        for pixel in frame.chunks_exact(3) {
            for c in 0..3 {
                bins[c * 16 + (pixel[c] >> 4) as usize] += 1;
            }
        }
        let distance: u32 = bins
            .iter()
            .zip(histogram)
            .map(|(&x, y)| x.abs_diff(y))
            .sum();
        let delta = difference(&frame, &previous);
        let score = delta * (0.5 + f64::from(distance) / (2 * BYTES) as f64);
        let i = scores.len();
        scores.push(if i == 0 { 0. } else { score });
        if i > 0 && score >= 10. {
            let tolerance = if i - jump == 1 { 0.2 } else { 0.08 };
            if jump > 0 && i - jump <= 4 && difference(&frame, &before_jump) < delta * tolerance {
                scores[jump] = 0.;
                scores[i] = 0.;
                jump = 0;
            } else {
                jump = i;
                std::mem::swap(&mut before_jump, &mut previous);
            }
        }
        histogram = bins;
        std::mem::swap(&mut previous, &mut frame);
    }
    if scores.is_empty() {
        return Err(io::Error::other("No video frames decoded."));
    }
    let mut isolated = vec![false; scores.len()];
    let mut i = 1;
    while i < scores.len() {
        if scores[i] < 30. {
            i += 1;
            continue;
        }
        let first = i;
        while i < scores.len() && scores[i] >= 30. {
            i += 1;
        }
        let quiet = if i - first == 1 { 6. } else { 1. };
        if i - first <= 3 && scores[first - 1] < quiet && scores.get(i).is_none_or(|&s| s < quiet) {
            isolated[first..i].fill(true);
        }
    }
    let mut cuts = vec![0];
    for i in 1..scores.len() {
        let score = scores[i];
        if score < 10. {
            continue;
        }
        let mut sum = 0.;
        let mut peak = 0f64;
        let mut count = 0;
        for j in i.saturating_sub(4)..(i + 5).min(scores.len()) {
            if i == j || (isolated[i] && isolated[j]) {
                continue;
            }
            sum += scores[j];
            peak = peak.max(scores[j]);
            count += 1;
        }
        if score >= peak * 1.25 && score * count as f64 >= sum * 3. {
            cuts.push(i);
        }
    }
    Ok(cuts)
}

fn decode(
    r: &Export,
    progress: &mut Progress,
    track: usize,
    duration: Option<u64>,
    cuda: bool,
) -> Result<Vec<usize>, String> {
    let mut cmd = Command::new(tool(&r.ffmpeg, "ffmpeg"));
    cmd.creation_flags(0x08000000).args([
        "-nostdin",
        "-v",
        "error",
        "-xerror",
        "-nostats",
        "-progress",
        "pipe:2",
    ]);
    let (filter, label) = if cuda {
        cmd.args(["-hwaccel", "cuda", "-hwaccel_output_format", "cuda"]);
        (
            "scale_cuda=128:72:format=yuv420p,hwdownload,format=yuv420p",
            "Detecting cuts (Rust / CUDA)",
        )
    } else {
        ("scale=128:72", "Detecting cuts (Rust / CPU)")
    };
    let mut child = cmd
        .arg("-i")
        .arg(&r.source)
        .args([
            "-map",
            &format!("0:V:{track}"),
            "-an",
            "-vf",
            filter,
            "-pix_fmt",
            "rgb24",
            "-fps_mode",
            "passthrough",
            "-enc_time_base",
            "1:1000000",
            "-f",
            "rawvideo",
            "pipe:1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    crate::monitor::track(&child);
    let frames = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || analyze(frames));
    let report = ffmpeg_stderr(child.stderr.take().unwrap(), |us| {
        progress.media(label, us, duration);
    });
    let status = child.wait().map_err(|e| e.to_string())?;
    let cuts = reader.join().map_err(|_| "Cut analysis stopped.")?;
    let report = report.map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("FFmpeg ({status}): {report}"));
    }
    if !report.is_empty() {
        return Err(format!("FFmpeg reported a video error: {report}"));
    }
    cuts.map_err(|e| e.to_string())
}

pub(super) fn run(
    r: &Export,
    temp: &mut File,
    progress: &mut Progress,
    track: usize,
    metadata: &serde_json::Value,
) -> Result<(), String> {
    let duration = super::duration_us(metadata, track);
    let check_packets = metadata["format"]["format_name"] == "mpegts"
        && r.source.metadata().is_ok_and(|file| {
            [188, 192, 204].iter().all(|size| file.len() % size != 0)
        });
    let cuts = if !check_packets && matches!(r.device.as_deref(), None | Some("cuda" | "auto")) {
        decode(r, progress, track, duration, true).or_else(|_| {
            let (start, end) = progress.window();
            progress.stage(start, end, "Retrying video decoding on CPU")?;
            decode(r, progress, track, duration, false)
        })?
    } else {
        decode(r, progress, track, duration, false)?
    };
    let mut out = BufWriter::new(temp);
    writeln!(out, "# keyframe format v1\nfps 0").map_err(|e| e.to_string())?;
    for i in cuts {
        writeln!(out, "{i}").map_err(|e| e.to_string())?;
    }
    out.flush().map_err(|e| e.to_string())
}
