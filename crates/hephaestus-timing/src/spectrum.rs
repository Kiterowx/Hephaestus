use super::{Audio, Result};
use crate::progress::Progress;
use rustfft::{FftPlanner, num_complex::Complex64};
use std::{
    fs::File,
    io::{BufWriter, Write},
    path::Path,
};

struct Frame {
    rms_db: f64,
    peak_db: f64,
    crossings: f64,
    centroid: f64,
    flatness: f64,
    flux: f64,
    bands: [f64; 4],
}

fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    let index = (sorted.len() - 1) as f64 * fraction;
    let lower = sorted[index.floor() as usize];
    lower + (sorted[index.ceil() as usize] - lower) * index.fract()
}

pub(super) fn write(audio: &Audio, output: &Path, progress: &mut Progress) -> Result<()> {
    let window: [f32; 512] = std::array::from_fn(|i| {
        (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / 511.).cos()) as f32
    });
    let fft = FftPlanner::<f64>::new().plan_fft_forward(512);
    let mut scratch = vec![Complex64::default(); fft.get_inplace_scratch_len()];
    let mut data = [Complex64::default(); 512];
    let mut previous = [0.; 257];
    let mut frames = Vec::with_capacity(1 + audio.len().saturating_sub(512) / 160);
    for start in (0..=audio.len().saturating_sub(512)).step_by(160) {
        progress.samples("Measuring the spectrum", start, audio.len());
        let mut squares = 0.;
        let mut peak = 0.0f64;
        let mut crossings = 0;
        let mut negative = false;
        for i in 0..512 {
            let x = if start + i < audio.len() {
                audio.sample(start + i)
            } else {
                0.
            };
            squares += f64::from(x * x);
            peak = peak.max(f64::from(x.abs()));
            crossings += usize::from(i > 0 && x.is_sign_negative() != negative);
            negative = x.is_sign_negative();
            data[i] = Complex64::new(f64::from(x * window[i]), 0.);
        }
        fft.process_with_scratch(&mut data, &mut scratch);
        let mag: [f64; 257] = std::array::from_fn(|i| data[i].norm() + 1e-12);
        let power = mag.iter().map(|x| x * x).sum::<f64>();
        let norm = power.sqrt() + 1e-12;
        let mut flux = 0.;
        let mut centroid = 0.;
        let mut bands = [0.; 4];
        for (i, magnitude) in mag.iter().enumerate() {
            let energy = magnitude * magnitude;
            centroid += i as f64 * 31.25 * energy;
            let band = match i {
                3..=9 => Some(0),
                10..=31 => Some(1),
                32..=95 => Some(2),
                96..=191 => Some(3),
                _ => None,
            };
            if let Some(band) = band {
                bands[band] += energy;
            }
            let current = magnitude / norm;
            flux += (current - previous[i]).max(0.).powi(2);
            previous[i] = current;
        }
        frames.push(Frame {
            rms_db: 10. * (squares / 512. + 1e-12).log10(),
            peak_db: 20. * peak.max(1e-12).log10(),
            crossings: crossings as f64 / 511.,
            centroid: centroid / (power + 1e-12),
            flatness: (mag.iter().map(|m| m.ln()).sum::<f64>() / 257.).exp()
                / (mag.iter().sum::<f64>() / 257. + 1e-12),
            flux: if start == 0 { 0. } else { flux.sqrt() },
            bands,
        });
    }
    let mut rms: Vec<_> = frames.iter().map(|f| f.rms_db).collect();
    rms.sort_unstable_by(f64::total_cmp);
    let low = percentile(&rms, 0.08);
    let span = (percentile(&rms, 0.92) - low).max(1e-6);
    let mut flux: Vec<_> = frames.iter().map(|f| f.flux).collect();
    flux.sort_unstable_by(f64::total_cmp);
    let flux_scale = percentile(&flux, 0.95).max(1e-6);
    let probability: Vec<_> = frames
        .iter()
        .map(|f| {
            let [_, mid, high, top] = f.bands;
            let speech_band = (mid + high + 0.45 * top) / (f.bands.iter().sum::<f64>() + 1e-12);
            let score = -3.05
                + 4.4 * ((f.rms_db - low) / span).clamp(0., 1.)
                + 1.75 * speech_band
                + 0.60 * (f.flux / flux_scale).min(1.)
                + if (140.0..=5200.).contains(&f.centroid) {
                    0.45
                } else {
                    0.
                }
                + 0.35 * (-6. * (f.crossings - 0.30).max(0.)).exp()
                - 0.65 * f.flatness.clamp(0., 1.);
            1. / (1. + (-score).exp())
        })
        .collect();
    let mut out = BufWriter::new(File::create(output)?);
    writeln!(
        out,
        "time_ms\trms_db\tpeak_db\tzcr\tcentroid_hz\tflatness\tflux\tband_80_300\tband_300_1000\tband_1000_3000\tband_3000_6000\tspeech_p"
    )?;
    for (i, f) in frames.iter().enumerate() {
        let p = if frames.len() < 3 {
            probability[i]
        } else {
            let before = i.checked_sub(1).map_or(0., |j| probability[j]);
            0.2 * before
                + 0.6 * probability[i]
                + 0.2 * probability.get(i + 1).copied().unwrap_or(0.)
        };
        let time = (16 + i * 10) as f64;
        let [bass, low, mid, high] = f.bands;
        writeln!(
            out,
            "{time:.6}\t{:.6}\t{:.6}\t{:.6}\t{:.6}\t{:.6}\t{:.6}\t{bass:.6}\t{low:.6}\t{mid:.6}\t{high:.6}\t{p:.6}",
            f.rms_db, f.peak_db, f.crossings, f.centroid, f.flatness, f.flux
        )?;
    }
    out.flush()?;
    Ok(())
}
