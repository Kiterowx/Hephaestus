use rustfft::{FftPlanner, num_complex::Complex32};
use std::f64::consts::TAU;

const FFT: usize = 2048;
const HALF: usize = FFT / 2;
const HOP: usize = 441;
const WINDOW: usize = HOP * (256 - 1);
const STEP: usize = WINDOW / 4;
pub const WIDTH: usize = (HALF + 1) * 4;

fn starts(len: usize) -> Vec<usize> {
    let tail = len.saturating_sub(WINDOW);
    (0..tail).step_by(STEP).chain([tail]).collect()
}

fn normalize(samples: &mut [[f32; 2]]) -> Result<f32, String> {
    let mut peak = 0.0f32;
    for &v in samples.iter().flatten() {
        if !v.is_finite() {
            return Err("Audio samples must be finite.".into());
        }
        peak = peak.max(v.abs());
    }
    if peak > 0.9 {
        for v in samples.iter_mut().flatten() {
            *v *= 0.9 / peak;
        }
    }
    Ok(peak)
}

fn reflect(pos: isize, len: usize) -> usize {
    let i = pos.unsigned_abs();
    if i < len { i } else { 2 * (len - 1) - i }
}

pub(super) fn apply_mask(stft: &mut [f32], mask: &[f32]) -> Result<(), String> {
    if mask.len() != stft.len() || mask.iter().any(|v| !v.is_finite()) {
        return Err("Invalid BS-RoFormer mask.".into());
    }
    for (x, m) in stft.chunks_exact_mut(2).zip(mask.chunks_exact(2)) {
        let (r, i) = (x[0], x[1]);
        x[0] = r * m[0] - i * m[1];
        x[1] = r * m[1] + i * m[0];
    }
    Ok(())
}

fn finish_window(mix: &mut [[f32; 2]], pending: &mut [[f32; 3]], start: usize, end: usize) {
    for j in start..end {
        let [left, right, weight] = std::mem::take(&mut pending[j % WINDOW]);
        mix[j] = [left / weight, right / weight];
    }
}

pub(super) fn vocals(
    mix: &mut [[f32; 2]],
    mut infer: impl FnMut(&mut [f32], usize, usize) -> Result<(), String>,
) -> Result<(), String> {
    if mix.is_empty() || normalize(mix)? == 0.0 {
        return Ok(());
    }
    let mut planner = FftPlanner::<f32>::new();
    let forward = planner.plan_fft_forward(FFT);
    let inverse = planner.plan_fft_inverse(FFT);
    let mut scratch = vec![
        Complex32::default();
        forward
            .get_inplace_scratch_len()
            .max(inverse.get_inplace_scratch_len())
    ];
    let mut buf = vec![Complex32::default(); FFT];
    let hann: Vec<f32> = (0..FFT)
        .map(|i| 0.5 - 0.5 * ((std::f32::consts::TAU / FFT as f32) * i as f32).cos())
        .collect();
    let hamming: Vec<f32> = (0..WINDOW)
        .map(|i| (0.54 - 0.46 * (TAU * i as f64 / (WINDOW - 1) as f64).cos()) as f32)
        .collect();
    let windows = starts(mix.len());
    let mut spectrum = Vec::new();
    let mut pcm = vec![[0.0; 3]; WINDOW + FFT];
    let mut pending = vec![[0.0; 3]; WINDOW];
    for (index, &start) in windows.iter().enumerate() {
        let end = windows.get(index + 1).copied().unwrap_or(mix.len());
        let size = (mix.len() - start).min(WINDOW);
        if mix[start..start + size].iter().all(|s| *s == [0.0; 2]) {
            for j in 0..size {
                pending[(start + j) % WINDOW][2] += hamming[j];
            }
            finish_window(mix, &mut pending, start, end);
            continue;
        }
        let len = if size <= HALF {
            (HALF / HOP + 1) * HOP
        } else {
            size
        };
        let frames = len / HOP + 1;
        spectrum.resize(frames * WIDTH, 0.0);
        for (t, row) in spectrum.chunks_exact_mut(WIDTH).enumerate() {
            for c in 0..2 {
                for (j, value) in buf.iter_mut().enumerate() {
                    let i = reflect((t * HOP + j) as isize - HALF as isize, len);
                    let v = if i < size { mix[start + i][c] } else { 0.0 };
                    *value = Complex32::new(v * hann[j], 0.0);
                }
                forward.process_with_scratch(&mut buf, &mut scratch);
                for (bin, value) in row.chunks_exact_mut(4).zip(&buf) {
                    bin[c * 2] = value.re;
                    bin[c * 2 + 1] = value.im;
                }
            }
        }

        infer(&mut spectrum, index, windows.len())?;
        pcm.fill([0.0; 3]);
        for (t, row) in spectrum.chunks_exact(WIDTH).enumerate() {
            let block = &mut pcm[t * HOP..][..FFT];
            for c in 0..2 {
                for (j, bin) in row.chunks_exact(4).enumerate() {
                    buf[j] = Complex32::new(bin[2 * c], bin[2 * c + 1]);
                    if j != 0 && j != HALF {
                        buf[FFT - j] = buf[j].conj();
                    }
                }
                buf[0].im = 0.0;
                buf[HALF].im = 0.0;
                inverse.process_with_scratch(&mut buf, &mut scratch);
                for (j, value) in block.iter_mut().enumerate() {
                    value[c] += (buf[j].re / FFT as f32) * hann[j];
                    if c == 0 {
                        value[2] += hann[j] * hann[j];
                    }
                }
            }
        }
        for j in 0..size {
            let value = pcm[HALF + j];
            let total = &mut pending[(start + j) % WINDOW];
            for c in 0..2 {
                total[c] += (value[c] / value[2]) * hamming[j];
            }
            total[2] += hamming[j];
        }
        finish_window(mix, &mut pending, start, end);
    }
    normalize(mix)?;
    Ok(())
}
