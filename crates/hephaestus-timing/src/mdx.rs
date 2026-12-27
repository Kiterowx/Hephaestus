use rustfft::{FftPlanner, num_complex::Complex32};
use std::f64::consts::PI;

const NFFT: usize = 5120;
const HALF: usize = NFFT / 2;
const HOP: usize = 1024;
const DIMF: usize = 2560;
const DIMT: usize = 256;
const WIN: usize = HOP * (DIMT - 1);
const TRIM: usize = 2560;
const GEN: usize = WIN - 2 * TRIM;
const STEP: usize = WIN * 3 / 4;
const PADW: usize = WIN + NFFT;
const PLANE: usize = DIMF * DIMT;
const BLK: usize = 16;

pub(super) fn vocals(
    mix: &mut [[f32; 2]],
    mut infer: impl FnMut(&mut [f32], usize, usize) -> Result<(), String>,
) -> Result<(), String> {
    let n = mix.len();
    if n == 0 {
        return Ok(());
    }
    let mut peak = 0f32;
    for &sample in mix.iter().flatten() {
        if !sample.is_finite() {
            return Err("non-finite input".into());
        }
        peak = peak.max(sample.abs());
    }
    if peak == 0.0 {
        return Ok(());
    }

    let m = TRIM + n + GEN + TRIM - n % GEN;
    let total = (TRIM + n).div_ceil(STEP);

    let mut planner = FftPlanner::<f32>::new();
    let fwd = planner.plan_fft_forward(NFFT);
    let inv = planner.plan_fft_inverse(NFFT);
    let mut scratch = vec![
        Complex32::default();
        fwd.get_inplace_scratch_len()
            .max(inv.get_inplace_scratch_len())
    ];
    let mut buf = vec![Complex32::default(); BLK * NFFT];

    let hann: Vec<f32> = (0..NFFT)
        .map(|j| (0.5 - 0.5 * (2.0 * PI * j as f64 / NFFT as f64).cos()) as f32)
        .collect();

    let mut inv_env = vec![0f32; PADW];
    for t in 0..DIMT {
        for j in 0..NFFT {
            inv_env[t * HOP + j] += hann[j] * hann[j];
        }
    }
    for e in inv_env.iter_mut() {
        *e = if *e > 1e-11 {
            1.0 / (*e * NFFT as f32)
        } else {
            0.0
        };
    }

    let mut seg = vec![[0f32; 2]; PADW];
    let mut tensor = vec![0f32; 4 * PLANE];
    let mut acc = vec![[0f32; 3]; n.min(WIN)];
    let mut mx = 0f32;
    let mut idx = 0;
    let mut i = 0;
    while i < TRIM + n {
        let end = (i + WIN).min(m);
        let actual = end - i;

        for (u, s) in seg.iter_mut().enumerate() {
            let q = u as isize - HALF as isize;
            let c = (if q < 0 {
                -q
            } else if q >= WIN as isize {
                2 * (WIN as isize - 1) - q
            } else {
                q
            }) as usize;
            *s = match (i + c).checked_sub(TRIM) {
                Some(o) if o < n => [mix[o][0] / peak, mix[o][1] / peak],
                _ => [0.0; 2],
            };
        }

        for t0 in (0..DIMT).step_by(BLK) {
            for b in 0..BLK {
                let off = (t0 + b) * HOP;
                let f = &mut buf[b * NFFT..(b + 1) * NFFT];
                for j in 0..NFFT {
                    let s = seg[off + j];
                    let w = hann[j];
                    f[j] = Complex32::new(s[0] * w, s[1] * w);
                }
            }
            fwd.process_with_scratch(&mut buf, &mut scratch);
            for k in 0..DIMF {
                for b in 0..BLK {
                    let at = k * DIMT + t0 + b;
                    if k < 3 {
                        tensor[at] = 0.0;
                        tensor[PLANE + at] = 0.0;
                        tensor[2 * PLANE + at] = 0.0;
                        tensor[3 * PLANE + at] = 0.0;
                        continue;
                    }
                    let f = &buf[b * NFFT..(b + 1) * NFFT];
                    let z = f[k];
                    let zc = f[NFFT - k].conj();
                    let s = z + zc;
                    let d = z - zc;
                    tensor[at] = s.re * 0.5;
                    tensor[PLANE + at] = s.im * 0.5;
                    tensor[2 * PLANE + at] = d.im * 0.5;
                    tensor[3 * PLANE + at] = -d.re * 0.5;
                }
            }
        }

        infer(&mut tensor, idx, total)?;

        seg.fill([0.0; 2]);
        for t0 in (0..DIMT).step_by(BLK) {
            for k in 0..DIMF {
                for b in 0..BLK {
                    let at = k * DIMT + t0 + b;
                    let lr = tensor[at];
                    let li = tensor[PLANE + at];
                    let rr = tensor[2 * PLANE + at];
                    let ri = tensor[3 * PLANE + at];
                    let f = &mut buf[b * NFFT..(b + 1) * NFFT];
                    if k == 0 {
                        f[0] = Complex32::new(lr, rr);
                    } else {
                        f[k] = Complex32::new(lr - ri, li + rr);
                        f[NFFT - k] = Complex32::new(lr + ri, rr - li);
                    }
                }
            }
            for b in 0..BLK {
                buf[b * NFFT + HALF] = Complex32::default();
            }
            inv.process_with_scratch(&mut buf, &mut scratch);
            for b in 0..BLK {
                let off = (t0 + b) * HOP;
                let f = &buf[b * NFFT..(b + 1) * NFFT];
                for j in 0..NFFT {
                    let w = hann[j];
                    let o = &mut seg[off + j];
                    o[0] += f[j].re * w;
                    o[1] += f[j].im * w;
                }
            }
        }

        let lo = TRIM.saturating_sub(i);
        let hi = actual.min(TRIM + n - i);
        let den = actual.saturating_sub(1).max(1) as f64;
        for s in lo..hi {
            let w = if actual == 1 {
                1.0
            } else {
                0.5 + 0.5 * (PI * (2.0 * s as f64 + 1.0 - actual as f64) / den).cos()
            };
            let y = seg[s + HALF];
            let e = inv_env[s + HALF];
            let a = &mut acc[(i + s - TRIM) % WIN];
            a[0] += ((y[0] * e) as f64 * w) as f32;
            a[1] += ((y[1] * e) as f64 * w) as f32;
            a[2] += w as f32;
        }

        for pos in i.saturating_sub(TRIM)..(i + STEP - TRIM).min(n) {
            let a = std::mem::take(&mut acc[pos % WIN]);
            for c in 0..2 {
                let inst = if a[2] > 0.0 { a[c] / a[2] } else { 0.0 };
                let v = (mix[pos][c] / peak - 1.01 * inst) * peak;
                mix[pos][c] = v;
                mx = mx.max(v.abs());
            }
        }
        idx += 1;
        i += STEP;
    }
    if mx > 1.0 {
        let g = 1.0 / mx;
        for s in mix.iter_mut() {
            s[0] *= g;
            s[1] *= g;
        }
    }
    Ok(())
}
