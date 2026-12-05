use image::{GrayImage, RgbImage, Rgba, RgbaImage};
use std::collections::BTreeMap;

fn cie(rgb: [u8; 3]) -> [f32; 3] {
    use std::sync::LazyLock;
    static TABLE: LazyLock<Vec<[i32; 3]>> = LazyLock::new(|| {
        let gamma: [f64; 33] = std::array::from_fn(|i| {
            let v = i as f64 / 32.;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        });
        (0..33usize.pow(3))
            .map(|i| {
                let (r, g, b) = (gamma[i % 33], gamma[(i / 33) % 33], gamma[i / 1089]);
                let curve = |t: f64| {
                    if t > (6f64 / 29.).powi(3) {
                        t.cbrt()
                    } else {
                        t * (29f64 / 6.).powi(2) / 3. + 4. / 29.
                    }
                };
                let x = curve((0.412453 * r + 0.357580 * g + 0.180423 * b) / 0.950456);
                let y = curve(0.212671 * r + 0.715160 * g + 0.072169 * b);
                let z = curve((0.019334 * r + 0.119193 * g + 0.950227 * b) / 1.088754);
                [
                    (116. * y - 16.) * 163.84,
                    (500. * (x - y) + 128.) * 64.,
                    (200. * (y - z) + 128.) * 64.,
                ]
                .map(|n| n.round_ties_even() as i32)
            })
            .collect()
    });
    let units = rgb.map(|v| (i32::from(v) * 16384 + 127) / 255);
    let base = units.map(|u| (u >> 9) as usize);
    let f = units.map(|u| (u >> 5) & 15);
    let mut accum = [0; 3];
    for i in 0..8 {
        let mut off = 0;
        let mut weight = 1;
        for k in 0..3 {
            let upper = (i >> k) & 1;
            off += (base[k] + upper).min(32) * [1, 33, 1089][k];
            weight *= if upper > 0 { f[k] } else { 16 - f[k] };
        }
        for k in 0..3 {
            accum[k] += weight * TABLE[off][k];
        }
    }
    let c = accum.map(|v| ((v + 2048) >> 12) as f32);
    [c[0] * (100. / 16384.), c[1] / 64. - 128., c[2] / 64. - 128.]
}

fn nearest(p: [f32; 3], centers: &[[f32; 3]]) -> (usize, f32) {
    centers
        .iter()
        .enumerate()
        .map(|(i, &c)| (i, distance(p, c)))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap()
}

fn cluster(samples: &[[f32; 3]], count: usize) -> (Vec<[f32; 3]>, Vec<[f32; 3]>) {
    let mut seed = u64::from(u32::MAX);
    let mut next = || {
        seed = u64::from(seed as u32) * 4_164_903_690 + (seed >> 32);
        seed as u32
    };
    let mut winner = (Vec::new(), Vec::new());
    let mut best = f64::INFINITY;
    for _ in 0..2 {
        let mut centers = vec![samples[next() as usize % samples.len()]];
        let mut weights: Vec<f32> = samples.iter().map(|&p| distance(p, centers[0])).collect();
        while centers.len() < count {
            let mass = weights.iter().map(|&v| f64::from(v)).sum::<f64>();
            if mass <= 1e-12 {
                break;
            }
            let mut best_total = f64::INFINITY;
            let mut choice = 0;
            for _ in 0..3 {
                let random = (u64::from(next()) << 32) | u64::from(next());
                let mut level = (random as f64) * (1. / 18446744073709551616.) * mass;
                let i = weights
                    .iter()
                    .position(|&v| {
                        level -= f64::from(v);
                        level <= 0.
                    })
                    .unwrap_or(weights.len() - 1);
                let trial = weights
                    .iter()
                    .zip(samples)
                    .map(|(&w, &p)| f64::from(w.min(distance(p, samples[i]))))
                    .sum::<f64>();
                if trial < best_total {
                    choice = i;
                    best_total = trial;
                }
            }
            let picked = samples[choice];
            centers.push(picked);
            for (w, &p) in weights.iter_mut().zip(samples) {
                *w = w.min(distance(p, picked));
            }
        }
        let mut previous = centers.clone();
        for _ in 1..20 {
            previous.clone_from(&centers);
            let mut sums = vec![[0f32; 3]; centers.len()];
            let mut counts = vec![0usize; centers.len()];
            for &p in samples {
                let (i, _) = nearest(p, &centers);
                counts[i] += 1;
                for k in 0..3 {
                    sums[i][k] += p[k];
                }
            }
            let mut moved = 0f32;
            for (i, c) in centers.iter_mut().enumerate() {
                if counts[i] == 0 {
                    continue;
                }
                let scale = 1. / counts[i] as f32;
                let val = sums[i].map(|x| x * scale);
                moved = moved.max(distance(*c, val));
                *c = val;
            }
            if moved <= 0.35 * 0.35 {
                break;
            }
        }
        let energy = samples
            .iter()
            .map(|&p| f64::from(distance(p, centers[nearest(p, &previous).0])))
            .sum();
        if energy < best {
            best = energy;
            winner = (centers, previous);
        }
    }
    winner
}

pub fn profile_patch(img: &RgbImage, mask: &GrayImage) -> RgbaImage {
    let total = mask.as_raw().iter().filter(|&&a| a != 0).count();
    let selected = || img.pixels().zip(mask.pixels()).filter(|(_, m)| m[0] > 0);
    let mut out = RgbaImage::new(img.width(), img.height());
    if total == 0 {
        return out;
    }
    let key = |rgb: [u8; 3]| u32::from_be_bytes([0, rgb[0], rgb[1], rgb[2]]);
    let slot = |key: u32| (key.wrapping_mul(2654435761) >> 16) as usize;
    let mut lab_cache = vec![(u32::MAX, [0.; 3]); 65536];
    let mut lookup = |rgb: [u8; 3]| {
        let k = key(rgb);
        let row = &mut lab_cache[slot(k)];
        if row.0 != k {
            *row = (k, cie(rgb));
        }
        row.1
    };
    let mut sums = [0.; 3];
    let mut squares = [0.; 3];
    let limit = total.min(65536);
    let mut samples = Vec::with_capacity(limit);
    for (idx, (rgb, _)) in selected().enumerate() {
        let c = lookup(rgb.0);
        if samples.len() < limit && idx == samples.len() * (total - 1) / (limit - 1).max(1) {
            samples.push(c);
        }
        for k in 0..3 {
            let v = f64::from(c[k]);
            sums[k] += v;
            squares[k] += v * v;
        }
    }
    let variance = (0..3)
        .map(|k| {
            (squares[k] / total as f64 - (sums[k] / total as f64).powi(2))
                .max(0.)
                .sqrt()
        })
        .sum::<f64>()
        / 3.;
    let count = if variance < 0.05 {
        1
    } else {
        ((4. + variance * 0.9).round_ties_even().clamp(4., 48.) as usize).min(samples.len())
    };
    let (means, assignment) = cluster(&samples, count);
    let centers = if total <= limit { assignment } else { means };
    let mut group_cache = vec![(u32::MAX, 0usize); 65536];
    let mut group = |rgb: [u8; 3]| {
        let k = key(rgb);
        let row = &mut group_cache[slot(k)];
        if row.0 != k {
            *row = (k, nearest(lookup(rgb), &centers).0);
        }
        row.1
    };
    let mut totals = vec![[0u64; 4]; centers.len()];
    for (p, _) in selected() {
        let sum = &mut totals[group(p.0)];
        for k in 0..3 {
            sum[k] += u64::from(p[k]);
        }
        sum[3] += 1;
    }
    for ((p, m), rgba) in img.pixels().zip(mask.pixels()).zip(out.pixels_mut()) {
        if m[0] == 0 {
            continue;
        }
        let [r, g, b, n] = totals[group(p.0)];
        if n < 2 && total > 1 {
            continue;
        }
        let avg = |x: u64| (x as f64 / n as f64).round_ties_even() as u8;
        *rgba = Rgba([avg(r), avg(g), avg(b), m[0]]);
    }
    out
}

fn color(rgb: [u8; 3]) -> [f32; 3] {
    let [r, g, b] = rgb.map(|v| {
        let c = v as f32 / 255.;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    let l = (0.41222146 * r + 0.53633255 * g + 0.051445995 * b).cbrt();
    let m = (0.21190350 * r + 0.68069955 * g + 0.10739696 * b).cbrt();
    let s = (0.08830246 * r + 0.28171884 * g + 0.62997870 * b).cbrt();
    [
        0.21045426 * l + 0.7936178 * m - 0.004072047 * s,
        1.9779985 * l - 2.4285922 * m + 0.4505937 * s,
        0.025904037 * l + 0.78277177 * m - 0.80867577 * s,
    ]
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
}

pub(super) fn patch(image: &RgbImage, mask: &GrayImage) -> RgbaImage {
    let bucket = |[r, g, b]: [u8; 3]| {
        (u16::from(r >> 3) << 10) | (u16::from(g >> 3) << 5) | u16::from(b >> 3)
    };
    let mut bins: BTreeMap<u16, [u64; 4]> = BTreeMap::new();
    for (p, m) in image.pixels().zip(mask.pixels()) {
        if m[0] == 0 {
            continue;
        }
        let bin = bins.entry(bucket(p.0)).or_default();
        for i in 0..3 {
            bin[i] += u64::from(p[i]);
        }
        bin[3] += 1;
    }
    let means: Vec<_> = bins
        .values()
        .map(|v| {
            let rgb = std::array::from_fn(|i| (v[i] / v[3]) as u8);
            (color(rgb), rgb, v[3])
        })
        .collect();
    let mut chosen = vec![means[0].0];
    let mut closest = vec![f32::MAX; means.len()];
    let mut sums = [0.; 3];
    let mut squares = [0.; 3];
    let mut pixels = 0.;
    for (_, rgb, count) in &means {
        let mut lab = super::surface::lab(rgb.map(f64::from));
        lab[0] *= 100. / 255.;
        let weight = *count as f64;
        pixels += weight;
        for k in 0..3 {
            sums[k] += weight * lab[k];
            squares[k] += weight * lab[k] * lab[k];
        }
    }
    let deviation = (0..3)
        .map(|k| {
            (squares[k] / pixels - (sums[k] / pixels).powi(2))
                .max(0.)
                .sqrt()
        })
        .sum::<f64>()
        / 3.;
    let clusters = if deviation < 0.05 {
        1
    } else {
        (4. + 0.9 * deviation).round_ties_even().clamp(4., 48.) as usize
    };
    for _ in 1..clusters.min(means.len()) {
        let last = *chosen.last().unwrap();
        for (i, m) in means.iter().enumerate() {
            closest[i] = closest[i].min(distance(m.0, last));
        }
        let Some((i, score)) = closest
            .iter()
            .enumerate()
            .map(|(i, &d)| (i, d * (means[i].2 as f32).sqrt()))
            .max_by(|a, b| a.1.total_cmp(&b.1))
        else {
            break;
        };
        if score < 1e-8 {
            break;
        }
        chosen.push(means[i].0);
    }
    let mut assignment = vec![0; means.len()];
    for _ in 0..5 {
        let mut sums = vec![[0.; 4]; chosen.len()];
        for (i, m) in means.iter().enumerate() {
            let which = (0..chosen.len())
                .min_by(|&a, &b| distance(m.0, chosen[a]).total_cmp(&distance(m.0, chosen[b])))
                .unwrap();
            assignment[i] = which;
            let v = &mut sums[which];
            for c in 0..3 {
                v[c] += m.0[c] * m.2 as f32;
            }
            v[3] += m.2 as f32;
        }
        for (v, s) in chosen.iter_mut().zip(sums) {
            if s[3] > 0. {
                *v = std::array::from_fn(|i| s[i] / s[3]);
            }
        }
    }
    let mut sums = vec![[0u64; 4]; chosen.len()];
    for ((_, bin), idx) in bins.iter().zip(&assignment) {
        for i in 0..4 {
            sums[*idx][i] += bin[i];
        }
    }
    let mut lookup = vec![[0; 4]; 32768];
    for ((key, _), idx) in bins.iter().zip(assignment) {
        let v = sums[idx];
        lookup[*key as usize] = [
            (v[0] / v[3]) as u8,
            (v[1] / v[3]) as u8,
            (v[2] / v[3]) as u8,
            255,
        ];
    }
    RgbaImage::from_fn(image.width(), image.height(), |x, y| {
        let mut p = lookup[bucket(image.get_pixel(x, y).0) as usize];
        p[3] = mask.get_pixel(x, y)[0];
        Rgba(p)
    })
}
