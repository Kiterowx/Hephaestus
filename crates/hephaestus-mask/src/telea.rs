use image::{GrayImage, Rgb, RgbImage};
use std::{cmp::Reverse, collections::BinaryHeap};

fn difference(left: Option<f32>, mid: f32, right: Option<f32>, symmetric: f32) -> f32 {
    match (left, right) {
        (Some(a), Some(b)) => (b - a) * symmetric,
        (Some(a), None) => mid - a,
        (None, Some(b)) => b - mid,
        _ => 0.,
    }
}

fn interpolate(
    out: &RgbImage,
    index: usize,
    stride: usize,
    unknown: &[bool],
    t: &[f32],
) -> Rgb<u8> {
    let (x, y) = ((index % stride) as i32 - 1, (index / stride) as i32 - 1);
    let grad = |s: usize| {
        difference(
            (!unknown[index - s]).then(|| t[index - s]),
            t[index],
            (!unknown[index + s]).then(|| t[index + s]),
            0.5,
        )
    };
    let (gx, gy) = (grad(1), grad(stride));
    let mut sum = 0f32;
    let (mut intensities, mut change_x, mut change_y) = ([0.; 3], [0.; 3], [0.; 3]);
    for dy in (-3i32..=3).rev() {
        for dx in (-3i32..=3).rev() {
            let ds = dx * dx + dy * dy;
            let (px, py) = (x - dx, y - dy);
            if ds == 0
                || ds > 9
                || px < 0
                || py < 0
                || px >= out.width() as i32
                || py >= out.height() as i32
            {
                continue;
            }
            let q = (py + 1) as usize * stride + (px + 1) as usize;
            if unknown[q] {
                continue;
            }
            let dir = (dx as f32 * gx + dy as f32 * gy).abs();
            let dir = if dir <= 0.01 { 1e-6 } else { dir };
            let spatial = (1. / (f64::from(ds) * f64::from(ds).sqrt())) as f32;
            let level = 1. / (1. + (t[q] - t[index]).abs());
            let wt = (spatial * level) * dir;
            let col = out[(px as u32, py as u32)];
            for ch in 0..3 {
                let v = |i: i32, j: i32| {
                    f32::from(
                        out[(
                            i.clamp(0, out.width() as i32 - 1) as u32,
                            j.clamp(0, out.height() as i32 - 1) as u32,
                        )][ch],
                    )
                };
                let d1 = difference(
                    (!unknown[q - 1]).then(|| v(px - 1, py)),
                    f32::from(col[ch]),
                    (!unknown[q + 1]).then(|| v(px + 1, py)),
                    2.,
                );
                let d2 = difference(
                    (!unknown[q - stride]).then(|| v(px, py - 1)),
                    f32::from(col[ch]),
                    (!unknown[q + stride]).then(|| v(px, py + 1)),
                    2.,
                );
                intensities[ch] += wt * f32::from(col[ch]);
                change_x[ch] -= wt * (d1 * dx as f32);
                change_y[ch] -= wt * (d2 * dy as f32);
            }
            sum += wt;
        }
    }
    Rgb(std::array::from_fn(|k| {
        let (a, b) = (change_x[k], change_y[k]);
        let v = intensities[k] / sum.max(1e-20) + (a + b) / ((a * a + b * b).sqrt() + 1e-20);
        (v + 0.5).round_ties_even().clamp(0., 255.) as u8
    }))
}

pub fn restore(image: &RgbImage, mask: &GrayImage) -> Result<RgbImage, String> {
    restore_with(image, mask, &crate::Progress::default())
}

pub(crate) fn restore_with(
    image: &RgbImage,
    mask: &GrayImage,
    progress: &crate::Progress,
) -> Result<RgbImage, String> {
    if image.dimensions() != mask.dimensions() {
        return Err("Mask and image dimensions differ.".into());
    }
    let (w, h) = image.dimensions();
    let stride = w as usize + 2;
    let n = stride * (h as usize + 2);
    let pos = |x: u32, y: u32| (y as usize + 1) * stride + x as usize + 1;
    let mut holes = vec![false; n];
    for (x, y, p) in mask.enumerate_pixels() {
        holes[pos(x, y)] = p[0] != 0;
    }
    let near = crate::surface::morph(mask, 3, true);
    let mut exterior = vec![false; n];
    let mut times = vec![1e6f32; n];
    let mut rim = Vec::new();
    let neighbors = |i: usize| [i - stride, i - 1, i + stride, i + 1];
    for (x, y, p) in near.enumerate_pixels() {
        let i = pos(x, y);
        if p[0] == 0 || holes[i] {
            continue;
        }
        if neighbors(i).iter().any(|&j| holes[j]) {
            times[i] = 0.;
            rim.push(i);
        } else {
            exterior[i] = true;
        }
    }
    let total = holes.iter().chain(&exterior).filter(|&&v| v).count() as u64;
    progress.stage("Inpainting with Telea", total, false)?;
    let mut filled = 0u64;
    let mut out = image.clone();
    for paint in [false, true] {
        let pending = if paint { &mut holes } else { &mut exterior };
        let mut order = rim.len();
        let mut front: BinaryHeap<_> = rim
            .iter()
            .enumerate()
            .map(|(s, &i)| Reverse((0u32, s, i)))
            .collect();
        while let Some(Reverse((_, _, cur))) = front.pop() {
            for i in neighbors(cur) {
                if !pending[i] {
                    continue;
                }
                let axis = |s: usize| {
                    [i - s, i + s]
                        .into_iter()
                        .filter(|&j| !pending[j])
                        .map(|j| times[j])
                        .fold(1e6, f32::min)
                };
                let (a, b) = (f64::from(axis(1)), f64::from(axis(stride)));
                let d = (a - b).abs();
                let t = if d >= 1. {
                    a.min(b) + 1.
                } else {
                    (a + b + (2. - d * d).sqrt()) / 2.
                };
                let t = t as f32;
                times[i] = t;
                if paint {
                    out[((i % stride - 1) as u32, (i / stride - 1) as u32)] =
                        interpolate(&out, i, stride, pending, &times);
                }
                pending[i] = false;
                filled += 1;
                if filled % 4096 == 0 {
                    progress.step(filled)?;
                }
                front.push(Reverse((t.to_bits(), order, i)));
                order += 1;
            }
        }
        if !paint {
            for t in &mut times {
                if *t < 1e6 {
                    *t = -*t;
                }
            }
        }
    }
    Ok(out)
}
