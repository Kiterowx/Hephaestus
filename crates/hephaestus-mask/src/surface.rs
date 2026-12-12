use crate::Progress;
use hephaestus_ass::contours::{pixel_contours_with, try_simplify_path};
use image::{GrayImage, Luma, Rgb, RgbImage, Rgba, RgbaImage};
use std::collections::VecDeque;

type Channels = [f64; 3];
type Field = [Channels; 6];

fn dot(a: Channels, b: Channels) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}
fn norm(a: Channels, b: Channels) -> f64 {
    a.iter()
        .zip(b)
        .map(|(x, y)| (x - y).powi(2))
        .sum::<f64>()
        .sqrt()
}
fn luma(a: Channels) -> f64 {
    dot(a, [0.2126, 0.7152, 0.0722])
}
pub(super) fn lab(rgb: Channels) -> Channels {
    use std::sync::LazyLock;
    static LINEAR: LazyLock<[i32; 256]> = LazyLock::new(|| {
        std::array::from_fn(|i| {
            let v = i as f64 / 255.;
            let linear = if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            };
            (2040. * linear).round_ties_even() as i32
        })
    });
    static CURVE: LazyLock<[i32; 3072]> = LazyLock::new(|| {
        std::array::from_fn(|i| {
            let t = i as f64 / 2040.;
            let f = if t < (6f64 / 29.).powi(3) {
                t * (29f64 / 6.).powi(2) / 3. + 4. / 29.
            } else {
                t.cbrt()
            };
            (32768. * f).round_ties_even() as i32
        })
    });
    let [r, g, b] = rgb.map(|v| LINEAR[v.clamp(0., 255.) as usize]);
    let xyz = |rc, gc, bc| CURVE[((r * rc + g * gc + b * bc + 2048i32) >> 12) as usize];
    let x = xyz(1777, 1541, 778);
    let y = xyz(871, 2929, 296);
    let z = xyz(73, 448, 3575);
    [
        (296 * y - 1_336_934 + 16384) >> 15,
        128 + ((500 * (x - y) + 16384) >> 15),
        128 + ((200 * (y - z) + 16384) >> 15),
    ]
    .map(|v| f64::from(v.clamp(0, 255)))
}
fn quantile(mut data: Vec<f64>, p: f64) -> f64 {
    quantile_in_place(&mut data, p)
}
fn quantile_in_place(data: &mut [f64], p: f64) -> f64 {
    if data.is_empty() {
        return 0.;
    }
    let t = p * (data.len() - 1) as f64;
    let i = t as usize;
    let (_, mid, upper) = data.select_nth_unstable_by(i, f64::total_cmp);
    if t == i as f64 {
        return *mid;
    }
    let next = upper.iter().copied().min_by(f64::total_cmp).unwrap();
    *mid + (t - i as f64) * (next - *mid)
}
fn basis(x: f64, y: f64) -> [f64; 6] {
    [1., x, y, x * x, x * y, y * y]
}
fn predict(c: &Field, row: [f64; 6]) -> Channels {
    std::array::from_fn(|i| c.iter().zip(row).map(|(b, x)| b[i] * x).sum())
}
fn fit(rows: &[([f64; 6], Channels)], weights: &[f64], terms: usize) -> Result<Field, String> {
    let mut a = [[0.; 9]; 6];
    for ((r, p), &v) in rows.iter().zip(weights) {
        if v <= 0.02 {
            continue;
        }
        for i in 0..terms {
            for j in 0..terms {
                a[i][j] += v * r[i] * r[j];
            }
            for k in 0..3 {
                a[i][6 + k] += v * r[i] * p[k];
            }
        }
    }
    for i in 0..terms {
        let pivot = (i..terms)
            .max_by(|&j, &k| a[j][i].abs().total_cmp(&a[k][i].abs()))
            .unwrap();
        if a[pivot][i].abs() < 1e-10 {
            return Err("The selected surface is too narrow to fit.".into());
        }
        a.swap(i, pivot);
        let divisor = a[i][i];
        for x in &mut a[i] {
            *x /= divisor;
        }
        let pivot = a[i];
        for (j, line) in a.iter_mut().enumerate().take(terms) {
            if i != j {
                let v = line[i];
                for n in 0..9 {
                    line[n] -= v * pivot[n];
                }
            }
        }
    }
    Ok(std::array::from_fn(|i| [a[i][6], a[i][7], a[i][8]]))
}

pub fn morph(mask: &GrayImage, r: u32, grow: bool) -> GrayImage {
    binary_rect(mask, r, r, grow)
}
fn binary_rect(mask: &GrayImage, rx: u32, ry: u32, grow: bool) -> GrayImage {
    let (w, h) = mask.dimensions();
    let stride = w as usize + 1;
    let mut sums = vec![0u32; stride * (h as usize + 1)];
    for y in 0..h {
        let mut total = 0;
        for x in 0..w {
            total += u32::from(mask[(x, y)][0] > 0);
            let idx = (y as usize + 1) * stride + x as usize + 1;
            sums[idx] = sums[idx - stride] + total;
        }
    }
    GrayImage::from_fn(w, h, |x, y| {
        let (l, t) = (x.saturating_sub(rx) as usize, y.saturating_sub(ry) as usize);
        let (r, b) = ((x + rx + 1).min(w) as usize, (y + ry + 1).min(h) as usize);
        let total = sums[b * stride + r] + sums[t * stride + l]
            - sums[t * stride + r]
            - sums[b * stride + l];
        Luma([255
            * u8::from(if grow {
                total > 0
            } else {
                total as usize == (r - l) * (b - t)
            })])
    })
}
fn components(mask: &GrayImage) -> Vec<Vec<(u32, u32)>> {
    let (w, h) = mask.dimensions();
    let mut unseen = mask.clone();
    let mut result = Vec::new();
    for (x, y, _) in mask.enumerate_pixels() {
        if unseen[(x, y)][0] == 0 {
            continue;
        }
        unseen[(x, y)][0] = 0;
        let mut q = VecDeque::from([(x, y)]);
        let mut p = Vec::new();
        while let Some((x, y)) = q.pop_front() {
            p.push((x, y));
            for j in y.saturating_sub(1)..=(y + 1).min(h - 1) {
                for i in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                    if unseen[(i, j)][0] != 0 {
                        unseen[(i, j)][0] = 0;
                        q.push_back((i, j));
                    }
                }
            }
        }
        result.push(p);
    }
    result
}
fn blur_gray(image: &GrayImage) -> GrayImage {
    let (w, h) = image.dimensions();
    let kernel = [1u32, 4, 6, 4, 1];
    let mut tmp = vec![0u32; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            tmp[(y * w + x) as usize] = kernel
                .iter()
                .enumerate()
                .map(|(i, v)| v * u32::from(image[(reflect(x as i64 + i as i64 - 2, w), y)][0]))
                .sum();
        }
    }
    GrayImage::from_fn(w, h, |x, y| {
        let s: u32 = kernel
            .iter()
            .enumerate()
            .map(|(i, v)| v * tmp[(reflect(y as i64 + i as i64 - 2, h) * w + x) as usize])
            .sum();
        Luma([((s + 128) / 256) as u8])
    })
}
fn canny(img: &GrayImage, low: i32, high: i32) -> GrayImage {
    let (w, h) = img.dimensions();
    let mut values = vec![[0; 3]; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let (mut gx, mut gy) = (0, 0);
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let v = i32::from(
                        img[(
                            (x as i64 + i64::from(dx)).clamp(0, i64::from(w) - 1) as u32,
                            (y as i64 + i64::from(dy)).clamp(0, i64::from(h) - 1) as u32,
                        )][0],
                    );
                    gx += v * dx * if dy == 0 { 2 } else { 1 };
                    gy += v * dy * if dx == 0 { 2 } else { 1 };
                }
            }
            values[(y * w + x) as usize] = [gx, gy, gx.abs() + gy.abs()];
        }
    }
    let weak = GrayImage::from_fn(w, h, |x, y| {
        let [gx, gy, v] = values[(y * w + x) as usize];
        if v <= low {
            return Luma([0]);
        }
        let angle = (gy as f64).atan2(gx as f64).to_degrees().rem_euclid(180.);
        let (dx, dy) = if !(22.5..157.5).contains(&angle) {
            (1, 0)
        } else if angle < 67.5 {
            (1, 1)
        } else if angle < 112.5 {
            (0, 1)
        } else {
            (-1, 1)
        };
        let mag = |i: i64, j: i64| {
            if i < 0 || j < 0 || i >= i64::from(w) || j >= i64::from(h) {
                0
            } else {
                values[(j * i64::from(w) + i) as usize][2]
            }
        };
        Luma([255
            * u8::from(
                v > mag(i64::from(x) - dx, i64::from(y) - dy)
                    && v >= mag(i64::from(x) + dx, i64::from(y) + dy),
            )])
    });
    let mut out = GrayImage::new(w, h);
    for c in components(&weak) {
        if c.iter()
            .any(|&(x, y)| values[(y * w + x) as usize][2] > high)
        {
            for (x, y) in c {
                out[(x, y)][0] = 255;
            }
        }
    }
    out
}
fn extrema(img: &GrayImage, grow: bool) -> GrayImage {
    let (w, h) = img.dimensions();
    let combine = |a: u8, b: u8| if grow { a.max(b) } else { a.min(b) };
    let init = if grow { 0 } else { 255 };
    let tmp = GrayImage::from_fn(w, h, |x, y| {
        Luma([(x.saturating_sub(4)..=(x + 4).min(w - 1))
            .fold(init, |v, i| combine(v, img[(i, y)][0]))])
    });
    GrayImage::from_fn(w, h, |x, y| {
        Luma([(y.saturating_sub(4)..=(y + 4).min(h - 1))
            .fold(init, |v, j| combine(v, tmp[(x, j)][0]))])
    })
}

pub fn global(frame: &RgbImage, maximum: usize) -> Result<Vec<GrayImage>, String> {
    let (fw, fh) = frame.dimensions();
    let scale = (1280. / fw.max(fh) as f64).min(1.);
    let (w, h) = (
        ((fw as f64 * scale).round_ties_even() as u32).max(1),
        ((fh as f64 * scale).round_ties_even() as u32).max(1),
    );
    let small = super::resize(frame, w, h);
    let gray = GrayImage::from_fn(w, h, |x, y| {
        let [r, g, b] = small[(x, y)].0;
        Luma([
            ((u32::from(r) * 4899 + u32::from(g) * 9617 + u32::from(b) * 1868 + 8192) >> 14) as u8,
        ])
    });
    let blurred = blur_gray(&gray);
    let edges = morph(&morph(&canny(&blurred, 35, 105), 4, true), 4, false);
    let total = f64::from(w) * f64::from(h);
    let mut ranked = Vec::new();
    for group in components(&edges) {
        if group.len() < 24 {
            continue;
        }
        let poly = hull(
            group
                .into_iter()
                .map(|(x, y)| [x as f64, y as f64])
                .collect(),
        );
        if poly.len() < 3 {
            continue;
        }
        let area = poly
            .iter()
            .zip(poly.iter().cycle().skip(1))
            .map(|(a, b)| a[0] * b[1] - a[1] * b[0])
            .sum::<f64>()
            .abs()
            / 2.;
        if !(0.002 * total..=0.35 * total).contains(&area) {
            continue;
        }
        let bounds = poly.iter().fold([w, h, 0, 0], |e, p| {
            [
                e[0].min(p[0] as u32),
                e[1].min(p[1] as u32),
                e[2].max(p[0] as u32),
                e[3].max(p[1] as u32),
            ]
        });
        let bw = bounds[2] - bounds[0] + 1;
        let bh = bounds[3] - bounds[1] + 1;
        if bw < 32 || bh < 24 || area / f64::from(bw * bh) < 0.42 {
            continue;
        }
        let binary = super::guide::guide_pixels(vec![poly.clone()], w, h)?;
        let p: Vec<_> = binary
            .enumerate_pixels()
            .filter(|(_, _, p)| p[0] > 0)
            .map(|(x, y, _)| (x, y))
            .collect();
        let colors: Vec<_> = sample(&p, 2000)
            .into_iter()
            .map(|(x, y)| lab(small[(x, y)].0.map(f64::from)))
            .collect();
        let median = std::array::from_fn(|k| quantile(colors.iter().map(|c| c[k]).collect(), 0.5));
        let deviation = quantile(colors.iter().map(|&p| norm(p, median)).collect(), 0.5);
        if deviation <= 38. {
            ranked.push((area / (1. + deviation / 20.), poly));
        }
    }
    let open = extrema(&extrema(&blurred, false), true);
    let close = extrema(&extrema(&blurred, true), false);
    let energy: Vec<_> = blurred
        .iter()
        .zip(open.iter().zip(close.iter()))
        .map(|(&v, (&a, &b))| f64::from(v.saturating_sub(a).max(b.saturating_sub(v))))
        .collect();
    let cut = otsu(&energy);
    let stroke = GrayImage::from_fn(w, h, |x, y| {
        Luma([255 * u8::from(energy[(y * w + x) as usize] > cut)])
    });
    let grouped = binary_rect(&binary_rect(&stroke, 9, 4, true), 9, 4, false);
    for group in components(&grouped) {
        let b = group.iter().fold([w, h, 0, 0], |e, &(x, y)| {
            [e[0].min(x), e[1].min(y), e[2].max(x), e[3].max(y)]
        });
        let (bw, bh) = (b[2] - b[0] + 1, b[3] - b[1] + 1);
        let rect_area = f64::from(bw * bh);
        if bw < 40 || bh < 18 || !(0.002 * total..=0.25 * total).contains(&rect_area) {
            continue;
        }
        let density = (b[1]..=b[3])
            .map(|y| (b[0]..=b[2]).filter(|&x| stroke[(x, y)][0] != 0).count())
            .sum::<usize>() as f64
            / rect_area;
        if !(0.08..=0.65).contains(&density) {
            continue;
        }
        let (dx, dy) = (
            (bw as f64 * 0.06).round_ties_even().max(4.) as u32,
            (bh as f64 * 0.12).round_ties_even().max(4.) as u32,
        );
        let (l, t, r, b) = (
            b[0].saturating_sub(dx) as f64,
            b[1].saturating_sub(dy) as f64,
            (b[2] + dx).min(w - 1) as f64,
            (b[3] + dy).min(h - 1) as f64,
        );
        ranked.push((rect_area * 0.55, vec![[l, t], [r, t], [r, b], [l, b]]));
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut selected: Vec<(usize, GrayImage)> = Vec::new();
    for (_, poly) in ranked {
        let m = super::guide::guide_pixels(vec![poly], w, h)?;
        let area = m.iter().filter(|&&v| v != 0).count();
        if selected.iter().any(|(n, old)| {
            let both = m
                .iter()
                .zip(old.iter())
                .filter(|(a, b)| **a > 0 && **b > 0)
                .count() as f64;
            both / (area + *n - (both as usize)).max(1) as f64 >= 0.55
                || both / area.min(*n).max(1) as f64 >= 0.88
        }) {
            continue;
        }
        selected.push((area, m));
        if selected.len() >= maximum {
            break;
        }
    }
    selected.sort_by_key(|(n, m)| {
        let (x, y) = m
            .enumerate_pixels()
            .filter(|(_, _, p)| p[0] != 0)
            .fold((0usize, 0usize), |(sx, sy), (x, y, _)| {
                (sx + x as usize, sy + y as usize)
            });
        (y / n.max(&1), x / n.max(&1))
    });
    Ok(selected
        .into_iter()
        .map(|(_, m)| {
            GrayImage::from_fn(fw, fh, |x, y| {
                m[(
                    (u64::from(x) * u64::from(w) / u64::from(fw)) as u32,
                    (u64::from(y) * u64::from(h) / u64::from(fh)) as u32,
                )]
            })
        })
        .collect())
}
fn sample(points: &[(u32, u32)], limit: usize) -> Vec<(u32, u32)> {
    if points.len() <= limit {
        return points.to_vec();
    }
    (0..limit)
        .map(|i| points[i * (points.len() - 1) / (limit - 1)])
        .collect()
}
fn extent(mask: &GrayImage) -> Result<[u32; 4], String> {
    let mut b = [mask.width(), mask.height(), 0, 0];
    for (x, y, p) in mask.enumerate_pixels() {
        if p[0] != 0 {
            b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
        }
    }
    if b[0] > b[2] || b[1] > b[3] {
        return Err("Select an area first.".into());
    }
    Ok(b)
}
fn otsu(vals: &[f64]) -> f64 {
    let mut hist = [0f64; 256];
    for &x in vals {
        hist[x.clamp(0., 255.) as usize] += 1.;
    }
    let mean = hist
        .iter()
        .enumerate()
        .map(|(i, v)| i as f64 * v)
        .sum::<f64>();
    let mut count = 0.;
    let mut total = 0.;
    let mut best = 0.;
    let mut threshold = 0.;
    for (i, &v) in hist.iter().enumerate() {
        count += v;
        total += v * i as f64;
        let other = vals.len() as f64 - count;
        if count == 0. || other <= 0. {
            continue;
        }
        let s = count * other * (total / count - (mean - total) / other).powi(2);
        if s > best {
            best = s;
            threshold = i as f64;
        }
    }
    threshold
}
fn reflect(i: i64, n: u32) -> u32 {
    if n == 1 {
        return 0;
    }
    let period = 2 * i64::from(n - 1);
    let v = i.rem_euclid(period);
    v.min(period - v) as u32
}
pub struct Surface {
    field: Field,
    center: [f64; 2],
    spans: [f64; 2],
    pub fill: RgbImage,
    pub ink: GrayImage,
    pub texture: f64,
}

pub fn patch_lines(
    image: &RgbaImage,
    error: f64,
    bands: &[[u8; 3]],
) -> Result<Vec<String>, String> {
    patch_lines_with(image, error, bands, &Progress::default())
}

pub(crate) fn patch_lines_with(
    image: &RgbaImage,
    error: f64,
    bands: &[[u8; 3]],
    progress: &Progress,
) -> Result<Vec<String>, String> {
    use std::{collections::BTreeMap, fmt::Write};
    let mut colors: BTreeMap<[u8; 4], Vec<(u32, u32)>> = BTreeMap::new();
    let mut valid = GrayImage::new(image.width(), image.height());
    progress.stage("Reading patch colors", u64::from(image.height()), false)?;
    for (x, y, p) in image.enumerate_pixels() {
        if x == 0 {
            progress.step(u64::from(y))?;
        }
        if p[3] > 0 {
            colors.entry(p.0).or_default().push((x, y));
            valid[(x, y)][0] = 255;
        }
    }
    let solid = colors.keys().all(|p| p[3] == 255);
    let [left, top, right, bottom] = extent(&valid)?;
    let mut local = if solid {
        image::imageops::crop_imm(&valid, left, top, right - left + 1, bottom - top + 1).to_image()
    } else {
        GrayImage::new(0, 0)
    };
    drop(valid);
    let mut colors: Vec<_> = colors.into_iter().collect();
    if bands.is_empty() {
        colors.sort_by(|(a, ap), (b, bp)| bp.len().cmp(&ap.len()).then(a.cmp(b)));
    } else {
        colors.sort_by_key(|(p, _)| {
            bands
                .iter()
                .position(|c| c[..] == p[..3])
                .unwrap_or(usize::MAX)
        });
    }
    let mut lines = Vec::new();
    let mut bytes = 0;
    progress.stage("Tracing ASS patch", colors.len() as u64, false)?;
    for (index, ([red, green, blue, a], pixels)) in colors.into_iter().enumerate() {
        progress.step(index as u64)?;
        let (l, t) = if solid {
            (left, top)
        } else {
            let (l, t, r, b) = pixels
                .iter()
                .fold((right, bottom, left, top), |(l, t, r, b), &(x, y)| {
                    (l.min(x), t.min(y), r.max(x), b.max(y))
                });
            local = GrayImage::new(r - l + 1, b - t + 1);
            for &(x, y) in &pixels {
                local[(x - l, y - t)][0] = 255;
            }
            (l, t)
        };
        let rings = pixel_contours_with(&local, || progress.check())?;
        let mut text = format!(
            r"{{\an7\pos({l},{t})\fscx100\fscy100\frz0\bord0\shad0\1c&H{blue:02X}{green:02X}{red:02X}&\1a&H{:02X}&\p2}}",
            255 - a
        );
        for pixels in rings {
            let area = pixels
                .iter()
                .zip(pixels.iter().cycle().skip(1))
                .map(|(a, b)| a[0] * b[1] - a[1] * b[0])
                .sum::<f64>()
                .abs()
                / 2.;
            if area < 1. {
                continue;
            }
            let poly = try_simplify_path(&pixels, error, || progress.check())?;
            let outline = if poly.len() >= 3 { poly } else { pixels };
            for (i, [x, y]) in outline.into_iter().enumerate() {
                if i == 0 {
                    text.push_str("m ");
                }
                if i == 1 {
                    text.push_str("l ");
                }
                write!(
                    &mut text,
                    "{} {} ",
                    (x * 2.).round() as i64,
                    (y * 2.).round() as i64
                )
                .unwrap();
            }
        }
        if solid {
            for (x, y) in pixels {
                local[(x - l, y - t)][0] = 0;
            }
        }
        if text.ends_with('}') {
            continue;
        }
        text.pop();
        text.push_str(r"{\p0}");
        bytes += text.len();
        if bytes > 7_500_000 {
            return Err("The surface patch exceeds the ASS transfer limit.".into());
        }
        lines.push(text);
    }
    if lines.is_empty() {
        return Err("The surface has no visible ASS contours.".into());
    }
    Ok(lines)
}

pub fn gradient(surface: &Surface, mask: &GrayImage) -> (RgbaImage, Vec<[u8; 3]>) {
    let color = |x: u32, y: u32| {
        predict(
            &surface.field,
            basis(
                (x as f64 - surface.center[0]) / surface.spans[0],
                (y as f64 - surface.center[1]) / surface.spans[1],
            ),
        )
        .map(|v| v.clamp(0., 255.))
    };
    let selected = || {
        mask.enumerate_pixels()
            .filter(|(_, _, p)| p[0] != 0)
            .map(|(x, y, _)| color(x, y))
    };
    let mut mean = [0.; 3];
    let mut count = 0.;
    for p in selected() {
        for k in 0..3 {
            mean[k] += p[k];
        }
        count += 1.;
    }
    for v in &mut mean {
        *v /= count;
    }
    let mut cov = [[0.; 3]; 3];
    for p in selected() {
        for i in 0..3 {
            for j in 0..3 {
                cov[i][j] += (p[i] - mean[i]) * (p[j] - mean[j]);
            }
        }
    }
    let mut axis = [0.; 3];
    axis[(0..3)
        .max_by(|&a, &b| cov[a][a].total_cmp(&cov[b][b]))
        .unwrap()] = 1.;
    for _ in 0..18 {
        let next = cov.map(|a| dot(a, axis));
        let length = dot(next, next).sqrt();
        if length <= 1e-12 {
            break;
        }
        axis = next.map(|v| v / length);
    }
    if luma(axis) < 0. {
        axis = axis.map(|v| -v);
    }
    let mut values: Vec<_> = selected().map(|p| dot(p, axis)).collect();
    let low = quantile_in_place(&mut values, 0.005);
    let high = quantile(values, 0.995);
    let range = high - low;
    let bands = if range < 1. {
        1
    } else {
        4.max((range / 2.5).ceil() as usize)
    };
    let band = |p: Channels| {
        (((dot(p, axis) - low) / range.max(1e-8) * bands as f64).floor() as usize).min(bands - 1)
    };
    let mut sums = vec![[0.; 4]; bands];
    for p in selected() {
        let s = &mut sums[band(p)];
        for k in 0..3 {
            s[k] += p[k];
        }
        s[3] += 1.;
    }
    let paints: Vec<[u8; 3]> = sums
        .iter()
        .map(|s| std::array::from_fn(|k| (s[k] / s[3].max(1.)).round_ties_even() as u8))
        .collect();
    let image = RgbaImage::from_fn(mask.width(), mask.height(), |x, y| {
        let a = mask[(x, y)][0];
        if a == 0 {
            return Rgba([0; 4]);
        }
        let [r, g, b] = paints[band(color(x, y))];
        Rgba([r, g, b, a])
    });
    (image, paints)
}

fn hull(mut points: Vec<[f64; 2]>) -> Vec<[f64; 2]> {
    points.sort_unstable_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    points.dedup();
    let half = |p: &[[f64; 2]]| {
        let mut path: Vec<[f64; 2]> = Vec::new();
        for &q in p {
            while path.len() >= 2 {
                let a = path[path.len() - 2];
                let b = path[path.len() - 1];
                if (b[0] - a[0]) * (q[1] - a[1]) > (b[1] - a[1]) * (q[0] - a[0]) {
                    break;
                }
                path.pop();
            }
            path.push(q);
        }
        path.pop();
        path
    };
    let mut out = half(&points);
    points.reverse();
    out.extend(half(&points));
    out
}
fn rectangle(poly: &[[f64; 2]]) -> (f64, Vec<[f64; 2]>) {
    let mut best = (f64::INFINITY, Vec::new());
    for (p, q) in poly.iter().zip(poly.iter().cycle().skip(1)) {
        let (x, y) = (q[0] - p[0], q[1] - p[1]);
        let len = x.hypot(y);
        if len == 0. {
            continue;
        }
        let (u, v) = (x / len, y / len);
        let mut b = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        for &[x, y] in poly {
            let (a, c) = (u * x + v * y, -v * x + u * y);
            b = [b[0].min(a), b[1].min(c), b[2].max(a), b[3].max(c)];
        }
        let area = (b[2] - b[0]) * (b[3] - b[1]);
        if area < best.0 {
            best = (
                area,
                [[b[0], b[1]], [b[2], b[1]], [b[2], b[3]], [b[0], b[3]]]
                    .into_iter()
                    .map(|[a, c]| [u * a - v * c, v * a + u * c])
                    .collect(),
            );
        }
    }
    best
}
fn distance_in(mask: &GrayImage) -> Vec<f64> {
    let (w, h) = mask.dimensions();
    let stride = w as usize + 2;
    let mut d = vec![0.; stride * (h as usize + 2)];
    for (x, y, p) in mask.enumerate_pixels() {
        if p[0] != 0 {
            d[(y as usize + 1) * stride + x as usize + 1] = f64::INFINITY;
        }
    }
    let s = stride as isize;
    for (reverse, dir) in [(false, 1isize), (true, -1isize)] {
        for ky in 1..=h as usize {
            let y = if reverse { h as usize + 1 - ky } else { ky };
            for kx in 1..=w as usize {
                let x = if reverse { w as usize + 1 - kx } else { kx };
                let index = y * stride + x;
                for (off, cost) in [
                    (-1, 1.),
                    (-s, 1.),
                    (-s - 1, 1.4),
                    (-s + 1, 1.4),
                    (-2 * s - 1, 2.1969),
                    (-2 * s + 1, 2.1969),
                    (-s - 2, 2.1969),
                    (-s + 2, 2.1969),
                ] {
                    let i = index as isize + dir * off;
                    if i >= 0 && (i as usize) < d.len() {
                        d[index] = d[index].min(d[i as usize] + cost);
                    }
                }
            }
        }
    }
    (0..h as usize)
        .flat_map(|y| {
            d[(y + 1) * stride + 1..(y + 1) * stride + 1 + w as usize]
                .iter()
                .copied()
        })
        .collect()
}
pub fn inside(frame: &RgbImage, guide: &GrayImage) -> Result<GrayImage, String> {
    inside_with(frame, guide, &Progress::default())
}

pub(crate) fn inside_with(
    frame: &RgbImage,
    guide: &GrayImage,
    progress: &Progress,
) -> Result<GrayImage, String> {
    progress.stage("Measuring clip margin", 0, false)?;
    let [l, t, r, b] = extent(guide)?;
    let (w, h) = (r - l + 1, b - t + 1);
    let region = image::imageops::crop_imm(guide, l, t, w, h).to_image();
    let area = region.iter().filter(|&&v| v != 0).count();
    if area < 256 {
        return Err("The clip is too small to search for a surface.".into());
    }
    let d = distance_in(&region);
    let m = w.min(h) as f64;
    let start = (m * 0.02).round_ties_even().clamp(3., 10.);
    let end = (m * 0.06).round_ties_even().clamp(start + 4., 24.);
    let band: Vec<_> = (0..w * h)
        .filter(|&i| (start..=end).contains(&d[i as usize]))
        .map(|i| (i % w, i / w))
        .collect();
    if band.len() < 64 {
        return Err("The clip needs a margin around the surface.".into());
    }
    let points = sample(&band, 30000);
    let row = |x: u32, y: u32| {
        basis(
            x as f64 / (w - 1).max(1) as f64,
            y as f64 / (h - 1).max(1) as f64,
        )
    };
    let rows: Vec<_> = points
        .iter()
        .map(|&(x, y)| (row(x, y), lab(frame[(l + x, t + y)].0.map(f64::from))))
        .collect();
    let mut weights = vec![1.; rows.len()];
    let mut field = [[0.; 3]; 6];
    let mut delta = Vec::new();
    progress.stage("Fitting clip background", 4, false)?;
    for n in 0..4 {
        progress.step(n)?;
        if weights.iter().filter(|&&a| a != 0.).count() < 64 {
            break;
        }
        field = fit(&rows, &weights, 3)?;
        delta = rows
            .iter()
            .map(|(r, p)| norm(*p, predict(&field, *r)))
            .collect();
        let active: Vec<_> = delta
            .iter()
            .zip(&weights)
            .filter(|(_, v)| **v != 0.)
            .map(|(&x, _)| x)
            .collect();
        let center = quantile(active.clone(), 0.5);
        let mad = quantile(active.iter().map(|x| (x - center).abs()).collect(), 0.5);
        let cutoff = (center + 3. * (1.4826 * mad).max(1.)).max(3.);
        for (i, &v) in delta.iter().enumerate() {
            weights[i] = f64::from(v <= cutoff);
        }
    }
    let threshold = (quantile(delta, 0.98) + 2.).max(6.);
    progress.stage("Separating surface", 0, false)?;
    let fg = GrayImage::from_fn(w, h, |x, y| {
        let v = lab(frame[(l + x, t + y)].0.map(f64::from));
        Luma([255
            * u8::from(
                d[(y * w + x) as usize] >= (start - 1.).max(2.)
                    && norm(v, predict(&field, row(x, y))) >= threshold,
            )])
    });
    let close = (m * 0.02).round_ties_even().clamp(2., 8.) as u32 * 2;
    let open = (m * 0.01).round_ties_even().clamp(1., 4.) as u32;
    let fg = morph(
        &morph(&morph(&morph(&fg, close, true), close, false), open, false),
        open,
        true,
    );
    let (_, component) = components(&fg)
        .into_iter()
        .filter(|c| (0.04..=0.96).contains(&(c.len() as f64 / area as f64)))
        .map(|c| {
            let contact = c
                .iter()
                .filter(|&&(x, y)| d[(y * w + x) as usize] <= start + 1.)
                .count();
            (c.len() as i64 - 8 * contact as i64, c)
        })
        .max_by_key(|(score, _)| *score)
        .ok_or("No surface separated from the clip border was found.")?;
    let count = component.len();
    let mut selected = GrayImage::new(w, h);
    for &(x, y) in &component {
        selected[(x, y)][0] = 255;
    }
    let local_lab: Vec<_> = (0..w * h)
        .map(|i| lab(frame[(l + i % w, t + i / w)].0.map(f64::from)))
        .collect();
    let mut edge_map = GrayImage::new(w, h);
    progress.stage("Detecting surface edges", 3, false)?;
    for ch in 0..3 {
        progress.step(ch as u64)?;
        let channel = GrayImage::from_fn(w, h, |x, y| {
            Luma([local_lab[(y * w + x) as usize][ch] as u8])
        });
        let e = canny(&blur_gray(&channel), 12, 42);
        for (i, v) in edge_map.iter_mut().enumerate() {
            if d[i] > start && e[(i as u32 % w, i as u32 / w)][0] > 0 {
                *v = 255;
            }
        }
    }
    edge_map = morph(&morph(&edge_map, 2, true), 2, false);
    let mut edge_parts = components(&edge_map);
    let inverse = GrayImage::from_fn(w, h, |x, y| Luma([255 - edge_map[(x, y)][0]]));
    for c in components(&inverse) {
        if c.iter()
            .all(|&(x, y)| x > 0 && y > 0 && x + 1 < w && y + 1 < h)
        {
            let mut rim = Vec::new();
            for (x, y) in c {
                for point in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)] {
                    if edge_map[point][0] > 0 {
                        rim.push(point);
                    }
                }
            }
            edge_parts.push(rim);
        }
    }
    let mut rectangles = Vec::new();
    progress.stage("Matching surface outline", edge_parts.len() as u64, false)?;
    for (index, points) in edge_parts.into_iter().enumerate() {
        progress.step(index as u64)?;
        if points.len() < 8 {
            continue;
        }
        let poly = hull(
            points
                .into_iter()
                .map(|(x, y)| [x as f64, y as f64])
                .collect(),
        );
        let a = poly
            .iter()
            .zip(poly.iter().cycle().skip(1))
            .map(|(p, q)| p[0] * q[1] - p[1] * q[0])
            .sum::<f64>()
            .abs()
            / 2.;
        if a < count as f64 * 0.70 || a > count as f64 * 1.15 {
            continue;
        }
        let (box_area, rect) = rectangle(&poly);
        let rectangularity = a / box_area.max(1.);
        if rectangularity < 0.72 {
            continue;
        }
        let bm = super::guide::guide_pixels(vec![rect.clone()], w, h)?;
        let mut n = 0;
        let mut both = 0;
        for ((&v, &g), &s) in bm.iter().zip(region.iter()).zip(selected.iter()) {
            if v > 0 && g > 0 {
                n += 1;
                if s > 0 {
                    both += 1;
                }
            }
        }
        let overlap = both as f64 / count.min(n).max(1) as f64;
        if overlap < 0.72 {
            continue;
        }
        rectangles.push((a, rectangularity, overlap, rect));
    }
    let largest = rectangles.iter().map(|r| r.0).fold(0., f64::max);
    let close: Vec<_> = rectangles
        .iter()
        .filter(|r| r.0 >= largest * 0.80 && r.1 >= 0.85 && r.2 >= 0.80)
        .collect();
    let edge_box = close
        .into_iter()
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .or_else(|| rectangles.iter().min_by(|a, b| a.0.total_cmp(&b.0)));
    let edge: Vec<_> = component
        .into_iter()
        .filter(|&(x, y)| {
            x == 0
                || y == 0
                || x + 1 == w
                || y + 1 == h
                || [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)]
                    .into_iter()
                    .any(|q| fg[q][0] == 0)
        })
        .map(|(x, y)| [x as f64 + l as f64, y as f64 + t as f64])
        .collect();
    let outline = hull(edge);
    let (a, rect) = rectangle(&outline);
    let poly = if let Some((_, _, _, points)) = edge_box {
        points
            .iter()
            .map(|p| [p[0] + l as f64, p[1] + t as f64])
            .collect()
    } else if count as f64 / a.max(1.) >= 0.82 {
        rect
    } else {
        outline
    };
    let mut out = super::guide::guide_pixels(vec![poly], frame.width(), frame.height())?;
    for (v, &g) in out.iter_mut().zip(guide.iter()) {
        if g == 0 {
            *v = 0;
        }
    }
    let ratio = out.iter().filter(|&&a| a != 0).count() as f64 / area as f64;
    if !(0.03..=0.97).contains(&ratio) {
        return Err("The detected area is too small or covers almost the entire clip.".into());
    }
    Ok(out)
}

pub fn analyze(
    frame: &RgbImage,
    mask: &GrayImage,
    classic: bool,
    sensitivity: f64,
) -> Result<Surface, String> {
    analyze_with(frame, mask, classic, sensitivity, &Progress::default())
}

pub(crate) fn analyze_with(
    frame: &RgbImage,
    mask: &GrayImage,
    classic: bool,
    sensitivity: f64,
    progress: &Progress,
) -> Result<Surface, String> {
    progress.stage("Sampling surface", 0, false)?;
    let [left, top, right, bottom] = extent(mask)?;
    let (w, h) = (right - left + 1, bottom - top + 1);
    let crop = image::imageops::crop_imm(frame, left, top, w, h).to_image();
    let valid = image::imageops::crop_imm(mask, left, top, w, h).to_image();
    let radius = ((w.min(h) as f64 * 0.015).round_ties_even() as u32).clamp(2, 7);
    let inside = morph(&valid, radius, false);
    let coords = |m: &GrayImage| {
        const LIMIT: usize = 80_000;
        let count = m.iter().filter(|&&v| v > 0).count();
        let mut points = Vec::with_capacity(count.min(LIMIT));
        let selected = m.enumerate_pixels().filter(|(_, _, v)| v[0] > 0);
        for (index, (x, y, _)) in selected.enumerate() {
            if count <= LIMIT || index == points.len() * (count - 1) / (LIMIT - 1) {
                points.push((x, y));
            }
        }
        points
    };
    let mut points = coords(&inside);
    drop(inside);
    if points.len() < 256 {
        points = coords(&valid);
    }
    if points.len() < 64 {
        return Err("The region is too small to reconstruct.".into());
    }
    let b = points.iter().fold([w, h, 0, 0], |b, &(x, y)| {
        [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)]
    });
    let row = |x: u32, y: u32| {
        basis(
            (x as f64 - (b[0] + b[2]) as f64 / 2.) / (b[2] - b[0]).max(1) as f64,
            (y as f64 - (b[1] + b[3]) as f64 / 2.) / (b[3] - b[1]).max(1) as f64,
        )
    };
    let rows: Vec<_> = points
        .iter()
        .map(|&(x, y)| (row(x, y), crop[(x, y)].0.map(f64::from)))
        .collect();
    let minimum = 64.max((rows.len() as f64 * if classic { 0.20 } else { 0.18 }) as usize);
    let base: Vec<f64> = if classic {
        let values: Vec<_> = rows.iter().map(|(_, p)| luma(*p)).collect();
        let t = otsu(&values);
        let threshold = if values.iter().filter(|&&x| x > t).count() < minimum {
            quantile(values.clone(), 0.35) - 1e-8
        } else {
            t
        };
        values.iter().map(|&x| f64::from(x > threshold)).collect()
    } else {
        let grad = |x: u32, y: u32| {
            let mut gx = [0.; 3];
            let mut gy = [0.; 3];
            for j in -1i64..=1 {
                for i in -1i64..=1 {
                    let xy = (reflect(x as i64 + i, w), reflect(y as i64 + j, h));
                    let p = lab(crop[xy].0.map(f64::from));
                    for k in 0..3 {
                        gx[k] += p[k] * i as f64 * if j == 0 { 2. } else { 1. };
                        gy[k] += p[k] * j as f64 * if i == 0 { 2. } else { 1. };
                    }
                }
            }
            (dot(gx, gx) + dot(gy, gy)).sqrt()
        };
        let g: Vec<_> = points.iter().map(|&(x, y)| grad(x, y)).collect();
        let t = quantile(g.clone(), 0.72).max(4.);
        if g.iter().filter(|&&v| v <= t).count() < minimum {
            vec![1.; g.len()]
        } else {
            g.iter().map(|&v| f64::from(v <= t)).collect()
        }
    };
    let mut weights = base.clone();
    let mut c = None;
    let rounds = if classic { 5 } else { 7 };
    progress.stage("Fitting surface", rounds, false)?;
    for n in 0..rounds {
        progress.step(n)?;
        if weights.iter().filter(|&&v| v > 0.02).count() < minimum {
            break;
        }
        let field = fit(&rows, &weights, 6)?;
        c = Some(field);
        let pred: Vec<_> = rows.iter().map(|(r, _)| predict(&field, *r)).collect();
        if classic {
            for (i, (_, p)) in rows.iter().enumerate() {
                weights[i] =
                    base[i] * f64::from(norm(*p, pred[i]) < 18. && luma(*p) - luma(pred[i]) > -10.);
            }
        } else {
            let err: Vec<_> = rows
                .iter()
                .zip(pred)
                .map(|((_, p), s)| norm(lab(*p), lab(s)))
                .collect();
            let active: Vec<_> = err
                .iter()
                .zip(&weights)
                .filter(|(_, v)| **v > 0.02)
                .map(|(&x, _)| x)
                .collect();
            let center = quantile(active.clone(), 0.5);
            let mad = quantile(active.iter().map(|v| (v - center).abs()).collect(), 0.5);
            let cutoff = (center + 3.2 * (1.4826 * mad).max(2.5)).max(8.);
            for (i, &e) in err.iter().enumerate() {
                weights[i] = base[i] * (1. - (e / cutoff).powi(2)).max(0.).powi(2);
            }
        }
    }
    let field = c.ok_or("Not enough visible surface remained.")?;
    drop(rows);
    drop(points);
    let inside = morph(&valid, 1, false);
    let mut ink = GrayImage::new(w, h);
    let mut fill = frame.clone();
    let mut errors = Vec::with_capacity(valid.iter().filter(|&&v| v > 0).count());
    progress.stage("Separating ink", u64::from(h), false)?;
    for y in 0..h {
        progress.step(u64::from(y))?;
        for x in (0..w).filter(|&x| valid[(x, y)][0] != 0) {
            let q = predict(&field, row(x, y)).map(|v| v.clamp(0., 255.));
            let v = crop[(x, y)].0.map(f64::from);
            let d = if classic {
                norm(v, q)
            } else {
                norm(lab(v), lab(q))
            };
            errors.push(d);
            fill[(left + x, top + y)] = Rgb(q.map(|v| v as u8));
            if d >= sensitivity && inside[(x, y)][0] != 0 {
                ink[(x, y)][0] = 255;
            }
        }
    }
    drop(crop);
    drop(valid);
    drop(inside);
    let texture = quantile(errors, 0.65);
    progress.stage("Cleaning ink", 0, false)?;
    let ink = morph(&morph(&morph(&ink, 1, true), 1, false), 1, true);
    let mut full = GrayImage::new(frame.width(), frame.height());
    for c in components(&ink).into_iter().filter(|c| c.len() >= 3) {
        for (x, y) in c {
            full[(left + x, top + y)][0] = 255;
        }
    }
    Ok(Surface {
        field,
        center: [
            left as f64 + (b[0] + b[2]) as f64 / 2.,
            top as f64 + (b[1] + b[3]) as f64 / 2.,
        ],
        spans: [(b[2] - b[0]).max(1) as f64, (b[3] - b[1]).max(1) as f64],
        fill,
        ink: full,
        texture,
    })
}
