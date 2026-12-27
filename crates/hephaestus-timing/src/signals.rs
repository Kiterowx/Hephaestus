use crate::{
    progress::{Progress, ffmpeg_stderr},
    vad::Voice,
};
use hephaestus_platform::CommandWindow;
#[path = "spectrum.rs"]
mod spectrum;
use memmap2::Mmap;
use rustfft::{FftPlanner, num_complex::Complex32};
use std::{
    fs::File,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

type Error = Box<dyn std::error::Error + Send + Sync>;
type Result<T> = std::result::Result<T, Error>;

struct Audio {
    map: Mmap,
    gain: f32,
}

impl Audio {
    fn open(media: &Path, ffmpeg: &Path, folder: &Path, stream: u32, progress: &mut Progress, duration: Option<u64>) -> Result<Self> {
        let pcm = tempfile::tempfile_in(folder)?;
        let mut child = Command::new(ffmpeg)
            .hidden()
            .args([
                "-hide_banner",
                "-nostdin",
                "-v",
                "error",
                "-nostats",
                "-progress",
                "pipe:2",
                "-i",
            ])
            .arg(media)
            .args([
                "-map",
                &format!("0:a:{stream}"),
                "-vn",
                "-ac",
                "1",
                "-ar",
                "16000",
                "-af",
                "aresample=first_pts=0,highpass=f=70:poles=2",
                "-f",
                "s16le",
                "pipe:1",
            ])
            .stdout(pcm.try_clone()?)
            .stderr(Stdio::piped())
            .spawn()?;
        let _tracking = crate::monitor::track(&child);
        let diagnostics = ffmpeg_stderr(child.stderr.take().unwrap(), |us| {
            progress.media("Decoding timing audio", us, duration);
        });
        let status = child.wait()?;
        let diagnostics = diagnostics?;
        if !status.success() {
            return Err(format!("FFmpeg ({status}): {diagnostics}").into());
        }
        let bytes = pcm.metadata()?.len();
        if bytes < 2 || bytes % 2 != 0 {
            return Err("Audio stream contains no complete PCM samples or ends mid-sample.".into());
        }
        let map = unsafe { Mmap::map(&pcm)? };
        let mut freq = vec![0u64; 32769];
        for raw in map.chunks_exact(2) {
            freq[i16::from_le_bytes([raw[0], raw[1]]).unsigned_abs() as usize] += 1;
        }
        let rank = (map.len() / 2 - 1) as f64 * 0.999;
        let mut cumulative = 0;
        let mut values = [0u16; 2];
        for (i, count) in freq.iter().enumerate() {
            let end = cumulative + count;
            for (slot, needed) in [(0, rank.floor() as u64), (1, rank.ceil() as u64)] {
                if (cumulative..end).contains(&needed) {
                    values[slot] = i as u16;
                }
            }
            cumulative = end;
        }
        let peak = ((1. - rank.fract()) * f64::from(values[0])
            + rank.fract() * f64::from(values[1]))
            / 32768.;
        let max_sample = freq.iter().rposition(|&count| count > 0).unwrap_or(0) as f64 / 32768.;
        Ok(Self {
            map,
            gain: if peak > 1e-5 {
                (0.89125094 / peak).min(4.).min(1. / max_sample) as f32
            } else {
                1.
            },
        })
    }
    fn len(&self) -> usize {
        self.map.len() / 2
    }
    fn sample(&self, i: usize) -> f32 {
        let at = i * 2;
        let v = f32::from(i16::from_le_bytes([self.map[at], self.map[at + 1]])) / 32768.;
        (v * self.gain).clamp(-1., 1.)
    }
}

fn write_silence(audio: &Audio, stage: &Path, stem: &str, progress: &mut Progress) -> Result<()> {
    let mut peaks = Vec::new();
    for start in (0..audio.len()).step_by(80) {
        peaks.push(
            (start..(start + 80).min(audio.len()))
                .map(|i| audio.sample(i).abs())
                .fold(0., f32::max),
        );
        progress.samples("Detecting silence", (start + 80).min(audio.len()), audio.len());
    }
    for db in [30, 40, 50] {
        let mut out = BufWriter::new(File::create(
            stage.join(format!("{stem}_Retimes_{db}.txt")),
        )?);
        let threshold = 10f32.powf(-(db as f32) / 20.);
        let mut start = None;
        for (idx, &peak) in peaks
            .iter()
            .chain(std::iter::once(&f32::INFINITY))
            .enumerate()
        {
            if peak < threshold {
                start.get_or_insert(idx);
            } else if let Some(s) = start.take()
                && idx - s >= 6
            {
                let a = (s * 80).min(audio.len()) as f64 / 16000.;
                let b = (idx * 80).min(audio.len()) as f64 / 16000.;
                writeln!(out, "[silencedetect @ 0] silence_start: {a:.6}")?;
                writeln!(
                    out,
                    "[silencedetect @ 0] silence_end: {b:.6} | silence_duration: {:.6}",
                    b - a
                )?;
            }
        }
        out.flush()?;
    }
    Ok(())
}

fn write_envelope(audio: &Audio, path: &Path, progress: &mut Progress) -> Result<()> {
    let mut out = BufWriter::new(File::create(path)?);
    for start in (0..audio.len()).step_by(320) {
        let end = (start + 320).min(audio.len());
        let n = (end - start) as f64;
        let mean = (start..end)
            .map(|i| f64::from(audio.sample(i)).powi(2))
            .sum::<f64>()
            / n;
        let t = (start as f64 + n * 0.5) / 16000.;
        writeln!(
            out,
            "{t:.6},{:.6}",
            20. * (mean + 1e-24).sqrt().max(1e-6).log10()
        )?;
        progress.samples("Writing the timing envelope", end, audio.len());
    }
    out.flush()?;
    Ok(())
}

fn write_vad(audio: &Audio, home: &Path, dest: &Path, progress: &mut Progress) -> Result<()> {
    let mut model = Voice::load(home)?;
    let segments = model.normalized_intervals(audio.len(), |i| audio.sample(i), 0, |done| {
        progress.samples("Detecting speech", done, audio.len());
    })?;
    let mut out = BufWriter::new(File::create(dest)?);
    out.write_all(b"start_ms\tend_ms\r\n")?;
    let fft = FftPlanner::new().plan_fft_forward(256);
    let hann: [f32; 256] =
        std::array::from_fn(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / 255.).cos());
    let mut data = [Complex32::default(); 256];
    let mut scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
    for (idx, &(start, end)) in segments.iter().enumerate() {
        let next = segments
            .get(idx + 1)
            .map_or(audio.len() as f64 / 16., |p| p.0 as f64);
        let bound = (end as f64 + 110.)
            .min(next - 20.)
            .min(audio.len() as f64 / 16.);
        let mut extended = (end as f64).min(audio.len() as f64 / 16.);
        let mut offset = end as usize * 16;
        while offset + 256 <= (bound * 16.).round().max(0.) as usize && audio.len() >= 512 {
            let mut rms = 0.;
            for i in 0..256 {
                let x = audio.sample(offset + i);
                rms += x * x;
                data[i] = Complex32::new(x * hann[i], 0.);
            }
            fft.process_with_scratch(&mut data, &mut scratch);
            let power = data[..129].iter().map(|s| s.norm_sqr()).sum::<f32>() + 1e-12;
            let high = data[45..=120].iter().map(|s| s.norm_sqr()).sum::<f32>();
            if high / power <= 0.36 || (rms / 256.).sqrt() <= 0.004 {
                break;
            }
            offset += 80;
            extended = offset as f64 / 16.;
        }
        write!(out, "{:.1}\t{:.1}\r\n", start as f64, extended)?;
    }
    out.flush()?;
    Ok(())
}

fn mel(audio: &Audio, emit: impl FnMut(usize, [f32; 40])) {
    let hz = |m: f64| {
        if m < 15. {
            m * 200. / 3.
        } else {
            1000. * ((m - 15.) * (6.4f64.ln() / 27.)).exp()
        }
    };
    let max_mel = 15. + 8f64.ln() / (6.4f64.ln() / 27.);
    let edges: [f64; 42] = std::array::from_fn(|i| hz(i as f64 * max_mel / 41.));
    let mut filters = [const { Vec::<(usize, f32)>::new() }; 40];
    for (k, band) in filters.iter_mut().enumerate() {
        for i in 0..257 {
            let f = i as f64 * 31.25;
            let triangular = ((f - edges[k]) / (edges[k + 1] - edges[k]))
                .min((edges[k + 2] - f) / (edges[k + 2] - edges[k + 1]))
                .max(0.);
            if triangular > 0. {
                band.push((i, (triangular * 2. / (edges[k + 2] - edges[k])) as f32));
            }
        }
    }
    let hann: [f32; 512] =
        std::array::from_fn(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / 512.).cos());
    let fft = FftPlanner::new().plan_fft_forward(512);
    let mut data = [Complex32::default(); 512];
    let mut scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
    let mut emit = emit;
    for center in (0..=audio.len()).step_by(160) {
        for i in 0..512 {
            let source = (center + i).checked_sub(256).filter(|&p| p < audio.len());
            data[i] = Complex32::new(source.map_or(0., |p| audio.sample(p)) * hann[i], 0.);
        }
        fft.process_with_scratch(&mut data, &mut scratch);
        let power: [f32; 257] = std::array::from_fn(|i| data[i].norm_sqr());
        emit(center, std::array::from_fn(|k| {
            let v = filters[k].iter().map(|&(i, w)| w * power[i]).sum::<f32>();
            10. * v.max(1e-10).log10()
        }));
    }
}

fn events(mut envelope: Vec<f32>, onset: bool) -> Vec<(usize, bool, f32)> {
    let mut sorted = envelope.clone();
    sorted.sort_unstable_by(f32::total_cmp);
    let rank = (sorted.len() - 1) as f64 * 0.985;
    let low = sorted[rank.floor() as usize];
    let high = sorted[rank.ceil() as usize];
    let reference = low + (high - low) * rank.fract() as f32;
    if reference > 1e-6 {
        for sample in &mut envelope {
            *sample = (*sample / reference).clamp(0., 1.5);
        }
    }
    let max = envelope.iter().copied().fold(0., f32::max);
    if max == 0. {
        return Vec::new();
    }
    let data = envelope.iter().map(|&v| v / max).collect::<Vec<_>>();
    let mut result: Vec<(usize, bool, f32)> = Vec::new();
    let mut previous = None;
    let mut minimum = 0;
    for (i, &v) in data.iter().enumerate() {
        if i > 0 && i + 1 < data.len() && v <= data[i - 1] && v < data[i + 1] {
            minimum = i;
        }
        if previous.is_some_and(|last| i <= last + 4) {
            continue;
        }
        let tallest = data[i.saturating_sub(3)..=i]
            .iter()
            .copied()
            .fold(0., f32::max);
        let local = &data[i.saturating_sub(10)..(i + 11).min(data.len())];
        if v >= tallest
            && v >= local.iter().sum::<f32>() / local.len() as f32 + if onset { 0.22 } else { 0.24 }
        {
            previous = Some(i);
            let position = if onset { minimum } else { i };
            let score = envelope[i].min(1.);
            if let Some(last) = result.last_mut().filter(|last| last.0 == position) {
                last.2 = last.2.max(score);
            } else {
                result.push((position, onset, score));
            }
        }
    }
    result
}

fn write_flux(audio: &Audio, path: &Path, progress: &mut Progress) -> Result<()> {
    let (start, end) = progress.window();
    let middle = start + (end - start) / 2;
    progress.stage(start, middle, "Measuring spectral levels")?;
    let mut loud = f32::NEG_INFINITY;
    mel(audio, |center, row| {
        loud = row.into_iter().fold(loud, f32::max);
        progress.samples("Measuring spectral levels", center, audio.len());
    });
    progress.stage(middle, end, "Detecting spectral changes")?;
    let mut last: Option<[f32; 40]> = None;
    let mut on = Vec::new();
    let mut off = Vec::new();
    mel(audio, |center, row| {
        let row = row.map(|v| v.max(loud - 80.));
        let (mut a, mut b) = (0., 0.);
        if let Some(prev) = last {
            for i in 0..40 {
                let delta = row[i] - prev[i];
                a += delta.max(0.);
                b += (-delta).max(0.);
            }
        }
        last = Some(row);
        on.push(a / 40.);
        off.push(b / 40.);
        progress.samples("Detecting spectral changes", center, audio.len());
    });
    let mut peaks = events(on, true);
    peaks.extend(events(off, false));
    peaks.sort_by_key(|(i, on, _)| (*i, !*on));
    let mut out = BufWriter::new(File::create(path)?);
    out.write_all(b"time_ms\ttype\tscore\r\n")?;
    for (frame, onset, score) in peaks {
        let rounded = (score * 10000.).round() / 10000.;
        write!(
            out,
            "{:.1}\t{}\t{:?}\r\n",
            (frame * 10) as f64,
            if onset { "onset" } else { "offset" },
            rounded
        )?;
    }
    out.flush()?;
    Ok(())
}

pub(super) fn write(
    source: &Path,
    stage: &Path,
    stem: &str,
    home: &Path,
    ffmpeg: &Path,
    stream: u32,
    operation: &str,
    progress: &mut Progress,
    duration: Option<u64>,
) -> Result<Vec<PathBuf>> {
    let retimes = matches!(operation, "retimes" | "signals" | "all");
    let envelope = matches!(operation, "envelope" | "signals" | "all");
    let spectral = operation == "spectral";
    let weights: [u32; 6] = [2, 1, 3, 3, 1, 4];
    let enabled = [true, retimes, retimes, retimes, envelope, spectral];
    let total: u32 = (0..6).filter(|&i| enabled[i]).map(|i| weights[i]).sum();
    let (start, end) = progress.window();
    let mut edges = [start; 7];
    let mut done = 0;
    for i in 0..6 {
        done += if enabled[i] { weights[i] } else { 0 };
        edges[i + 1] = start + (u32::from(end - start) * done / total) as u8;
    }
    progress.stage(edges[0], edges[1], "Decoding timing audio")?;
    let audio = Audio::open(source, ffmpeg, stage, stream, progress, duration)?;
    let path = |suffix| stage.join(format!("{stem}{suffix}"));
    let mut files = Vec::new();
    if retimes {
        progress.stage(edges[1], edges[2], "Detecting silence")?;
        write_silence(&audio, stage, stem, progress)?;
        progress.stage(edges[2], edges[3], "Detecting speech")?;
        write_vad(&audio, home, &path("_Retimes_vad.tsv"), progress)?;
        progress.stage(edges[3], edges[4], "Measuring spectral levels")?;
        write_flux(&audio, &path("_Retimes_flux.tsv"), progress)?;
        files.extend(
            [
                "_Retimes_30.txt",
                "_Retimes_40.txt",
                "_Retimes_50.txt",
                "_Retimes_vad.tsv",
                "_Retimes_flux.tsv",
            ]
            .map(path),
        );
    }
    if envelope {
        let output = path("_envelope.tsv");
        progress.stage(edges[4], edges[5], "Writing the timing envelope")?;
        write_envelope(&audio, &output, progress)?;
        files.push(output);
    }
    if spectral {
        let output = path("_Retimes_spectrum.tsv");
        progress.stage(edges[5], edges[6], "Measuring the spectrum")?;
        spectrum::write(&audio, &output, progress)?;
        files.push(output);
    }
    Ok(files)
}
