use image::RgbaImage;

#[inline]
fn h_span(row: &[u8], q0: usize, r0: u64, q1: usize, r1: u64, w64: u64) -> [u64; 4] {
    let (mut sr, mut sg, mut sb, mut sa) = (0u64, 0u64, 0u64, 0u64);
    let mut i = q0;
    if r0 != 0 {
        let p = &row[i * 4..i * 4 + 4];
        let wa = (w64 - r0) * p[3] as u64;
        sr += p[0] as u64 * wa;
        sg += p[1] as u64 * wa;
        sb += p[2] as u64 * wa;
        sa += wa;
        i += 1;
    }
    if i < q1 {
        let (mut fr, mut fg, mut fb, mut fa) = (0u64, 0u64, 0u64, 0u64);
        for p in row[i * 4..q1 * 4].chunks_exact(4) {
            let a = p[3] as u64;
            fr += p[0] as u64 * a;
            fg += p[1] as u64 * a;
            fb += p[2] as u64 * a;
            fa += a;
        }
        sr += fr * w64;
        sg += fg * w64;
        sb += fb * w64;
        sa += fa * w64;
    }
    if r1 != 0 {
        let p = &row[q1 * 4..q1 * 4 + 4];
        let wa = r1 * p[3] as u64;
        sr += p[0] as u64 * wa;
        sg += p[1] as u64 * wa;
        sb += p[2] as u64 * wa;
        sa += wa;
    }
    [sr, sg, sb, sa]
}

pub fn resize(img: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    let (sw, sh) = (img.width(), img.height());
    assert!(w <= sw && h <= sh);
    if w == sw && h == sh {
        return img.clone();
    }
    if w == 0 || h == 0 {
        return RgbaImage::new(w, h);
    }

    let raw = img.as_raw();
    let row_stride = (sw as usize) * 4;
    let out_stride = (w as usize) * 4;
    let (sw64, sh64, w64, h64) = (sw as u64, sh as u64, w as u64, h as u64);
    let area = sw64 * sh64;
    let half_area = area / 2;
    let q_step = (sw64 / w64) as usize;
    let r_step = sw64 % w64;

    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    let mut acc = vec![[0u64; 4]; w.min(4096) as usize];

    let mut dx_start = 0u32;
    while dx_start < w {
        let tw = (w - dx_start).min(4096) as usize;
        acc[..tw].fill([0; 4]);
        let x_init = (dx_start as u64) * sw64;
        let init_q = (x_init / w64) as usize;
        let init_r = x_init % w64;

        let mut dy = 0usize;
        let mut dy_end = sh64;
        let mut y_cur = 0u64;

        for sy in 0..sh as usize {
            let row = &raw[sy * row_stride..(sy + 1) * row_stride];
            let y_next = y_cur + h64;
            let mut q0 = init_q;
            let mut r0 = init_r;

            if y_next < dy_end {
                for a_dx in &mut acc[..tw] {
                    let mut q1 = q0 + q_step;
                    let mut r1 = r0 + r_step;
                    if r1 >= w64 {
                        q1 += 1;
                        r1 -= w64;
                    }
                    let s = h_span(row, q0, r0, q1, r1, w64);
                    a_dx[0] += h64 * s[0];
                    a_dx[1] += h64 * s[1];
                    a_dx[2] += h64 * s[2];
                    a_dx[3] += h64 * s[3];
                    q0 = q1;
                    r0 = r1;
                }
            } else {
                let wy0 = dy_end - y_cur;
                let wy1 = y_next - dy_end;
                let base = dy * out_stride + (dx_start as usize) * 4;
                let out_row = &mut out[base..base + tw * 4];
                for (a_dx, dst) in acc[..tw].iter_mut().zip(out_row.chunks_exact_mut(4)) {
                    let mut q1 = q0 + q_step;
                    let mut r1 = r0 + r_step;
                    if r1 >= w64 {
                        q1 += 1;
                        r1 -= w64;
                    }
                    let s = h_span(row, q0, r0, q1, r1, w64);
                    let sr = a_dx[0] + wy0 * s[0];
                    let sg = a_dx[1] + wy0 * s[1];
                    let sb = a_dx[2] + wy0 * s[2];
                    let sa = a_dx[3] + wy0 * s[3];
                    let oa = ((sa + half_area) / area) as u8;
                    if oa == 0 {
                        dst.copy_from_slice(&[0, 0, 0, 0]);
                    } else {
                        let hs = sa / 2;
                        dst.copy_from_slice(&[
                            ((sr + hs) / sa) as u8,
                            ((sg + hs) / sa) as u8,
                            ((sb + hs) / sa) as u8,
                            oa,
                        ]);
                    }
                    *a_dx = [wy1 * s[0], wy1 * s[1], wy1 * s[2], wy1 * s[3]];
                    q0 = q1;
                    r0 = r1;
                }
                dy += 1;
                dy_end += sh64;
            }
            y_cur = y_next;
        }
        dx_start += tw as u32;
    }

    RgbaImage::from_raw(w, h, out).unwrap()
}

fn bin_key(p: [u8; 4], s: u16) -> u32 {
    let ab = match p[3] {
        0 => 0,
        255 => 128,
        a => 1 + ((a - 1) as u16 / s) as u8,
    };
    u32::from_le_bytes([
        (p[0] as u16 / s) as u8,
        (p[1] as u16 / s) as u8,
        (p[2] as u16 / s) as u8,
        ab,
    ])
}

fn lab(rgb: [u8; 3]) -> [f32; 3] {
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
#[derive(Default)]
struct Bin {
    count: u64,
    sum: [u64; 4],
    mean: [u8; 4],
    lab: [f32; 3],
    preserve: bool,
}

pub fn reduce(img: &mut RgbaImage, tolerance: u8) {
    use std::collections::HashMap;
    if tolerance == 0 {
        return;
    }
    let step = u16::from(tolerance) + 1;
    let mut bins = HashMap::<u32, Bin>::new();
    for p in img.pixels().filter(|p| p[3] != 0) {
        let b = bins.entry(bin_key(p.0, step)).or_default();
        b.count += 1;
        for (sum, c) in b.sum.iter_mut().zip(p.0) {
            *sum += u64::from(c);
        }
        if bins.len() > 500_000 {
            return;
        }
    }
    for bin in bins.values_mut() {
        bin.mean = bin.sum.map(|sum| ((sum + bin.count / 2) / bin.count) as u8);
        let [r, g, b, _] = bin.mean;
        bin.lab = lab([r, g, b]);
    }
    let mut previous = None;
    for p in img.pixels().filter(|p| p[3] != 0) {
        if previous == Some(p.0) {
            continue;
        }
        previous = Some(p.0);
        let bin = bins.get_mut(&bin_key(p.0, step)).unwrap();
        if bin.preserve || p.0[..3] == bin.mean[..3] {
            continue;
        }
        let [r, g, b, _] = p.0;
        let delta: f32 = lab([r, g, b])
            .into_iter()
            .zip(bin.lab)
            .map(|(a, b)| (a - b).powi(2))
            .sum();
        bin.preserve = delta > 0.035 * 0.035;
    }
    for p in img.pixels_mut().filter(|p| p[3] != 0) {
        let bin = &bins[&bin_key(p.0, step)];
        if !bin.preserve {
            p.0 = bin.mean;
        }
    }
}

fn compact_key([r, g, b, a]: [u8; 4]) -> u32 {
    let alpha = if a == 255 {
        17
    } else {
        1 + (u32::from(a) - 1) / 16
    };
    (u32::from(r >> 3) << 15) | (u32::from(g >> 3) << 10) | (u32::from(b >> 3) << 5) | alpha
}

fn composite_lab([r, g, b, a]: [f32; 4]) -> [f32; 6] {
    let a = a / 255.;
    let over =
        |base: f32| [r, g, b].map(|c| (c * a + base * (1. - a)).round().clamp(0., 255.) as u8);
    let [l0, a0, b0] = lab(over(0.));
    let [l1, a1, b1] = lab(over(255.));
    [l0, a0, b0, l1, a1, b1]
}

fn distance(p: &[f32; 6], q: &[f32; 6]) -> f32 {
    p.iter().zip(q).map(|(a, b)| (a - b) * (a - b)).sum()
}

#[derive(Default)]
struct Group {
    key: u32,
    count: u64,
    sum: [u64; 4],
    feature: [f32; 6],
}

impl Group {
    fn add(&mut self, count: u64, sum: [u64; 4]) {
        self.count += count;
        for (s, v) in self.sum.iter_mut().zip(sum) {
            *s += v;
        }
    }

    fn rgba(&self) -> [f32; 4] {
        let a = self.sum[3] as f64;
        [
            self.sum[0] as f64 / a,
            self.sum[1] as f64 / a,
            self.sum[2] as f64 / a,
            a / self.count as f64,
        ]
        .map(|v| v as f32)
    }
}

const EXACT_LIMIT: usize = 4096;
const MAX_COLORS: usize = 256;
const WORK_BUDGET: usize = 300_000_000;

pub(super) fn compact(
    image: &mut RgbaImage,
    reduction: &str,
    request: &super::Request,
) -> Result<(), String> {
    use std::collections::HashMap;
    let (hard, soft) = match reduction {
        "light" => (0.09f32, 0.004f32),
        "medium" => (0.15, 0.007),
        "strong" => (0.21, 0.011),
        _ => return Err("Compact reduction must be light, medium or strong.".into()),
    };

    let mut exact = true;
    let mut bins = HashMap::<u32, Group>::new();
    let mut total = 0u64;
    let mut run = ([0u8; 4], 0u64);
    for (i, p) in image
        .as_raw()
        .chunks_exact(4)
        .chain([[0u8; 4].as_slice()])
        .enumerate()
    {
        if i & 0xFFFF == 0 {
            request.check()?;
        }
        let p = [p[0], p[1], p[2], p[3]];
        if p == run.0 {
            run.1 += 1;
            continue;
        }
        let (q, n) = std::mem::replace(&mut run, (p, 1));
        if q[3] == 0 {
            continue;
        }
        total += n;
        let key = if exact {
            u32::from_le_bytes(q)
        } else {
            compact_key(q)
        };
        let a = u64::from(q[3]);
        bins.entry(key)
            .or_insert_with(|| Group {
                key,
                ..Default::default()
            })
            .add(
                n,
                [
                    n * a * u64::from(q[0]),
                    n * a * u64::from(q[1]),
                    n * a * u64::from(q[2]),
                    n * a,
                ],
            );
        if exact && bins.len() > EXACT_LIMIT {
            exact = false;
            let mut binned = HashMap::<u32, Group>::new();
            for (k, g) in std::mem::take(&mut bins) {
                let key = compact_key(k.to_le_bytes());
                binned
                    .entry(key)
                    .or_insert_with(|| Group {
                        key,
                        ..Default::default()
                    })
                    .add(g.count, g.sum);
            }
            bins = binned;
        }
    }
    if total == 0 {
        return Ok(());
    }
    let key_of = |p: [u8; 4]| {
        if exact {
            u32::from_le_bytes(p)
        } else {
            compact_key(p)
        }
    };

    let mut groups: Vec<Group> = bins.into_values().collect();
    groups.sort_unstable_by_key(|g| g.key);
    for (i, g) in groups.iter_mut().enumerate() {
        if i & 0xFFFF == 0 {
            request.check()?;
        }
        g.feature = composite_lab(g.rgba());
    }

    let clear = composite_lab([0.; 4]);
    let nearest_center = |f: &[f32; 6], centers: &[[f32; 6]]| {
        let mut best = (distance(f, &clear), 0);
        for (c, x) in centers.iter().enumerate() {
            let d = distance(f, x);
            if d < best.0 {
                best = (d, c + 1);
            }
        }
        best.1
    };

    let share: Vec<f32> = groups
        .iter()
        .map(|g| (g.count as f64 / total as f64) as f32)
        .collect();
    let mut nearest: Vec<f32> = groups
        .iter()
        .map(|g| distance(&g.feature, &clear) / 2.)
        .collect();
    let mut centers: Vec<[f32; 6]> = Vec::new();
    while centers.len() < MAX_COLORS {
        request.check()?;
        let Some((best, (far, score))) = nearest
            .iter()
            .zip(&share)
            .map(|(&d, &s)| (d >= hard * hard, d * s))
            .enumerate()
            .max_by(|a, b| a.1.0.cmp(&b.1.0).then(a.1.1.total_cmp(&b.1.1)))
        else {
            break;
        };
        if !centers.is_empty() && !far && score < soft * soft {
            break;
        }
        let f = groups[best].feature;
        for (d, g) in nearest.iter_mut().zip(&groups) {
            *d = d.min(distance(&g.feature, &f) / 2.);
        }
        centers.push(f);
    }

    let rounds = (WORK_BUDGET / (groups.len() * centers.len()).max(1)).clamp(1, 16);
    let mut assign = vec![usize::MAX; groups.len()];
    for _ in 0..rounds {
        request.check()?;
        let mut sums: Vec<Group> = (0..centers.len()).map(|_| Group::default()).collect();
        let mut changed = false;
        for (index, (g, a)) in groups.iter().zip(&mut assign).enumerate() {
            if index & 0xFFF == 0 {
                request.check()?;
            }
            let c = nearest_center(&g.feature, &centers);
            changed |= *a != c;
            *a = c;
            if c > 0 {
                sums[c - 1].add(g.count, g.sum);
            }
        }
        if !changed {
            break;
        }
        for (center, s) in centers.iter_mut().zip(&sums) {
            if s.count > 0 {
                *center = composite_lab(s.rgba());
            }
        }
    }

    request.check()?;
    let mut medoid = vec![(f32::INFINITY, 0usize); centers.len()];
    for (i, (g, &c)) in groups.iter().zip(&assign).enumerate() {
        if c > 0 {
            let d = distance(&g.feature, &centers[c - 1]);
            if d < medoid[c - 1].0 {
                medoid[c - 1] = (d, i);
            }
        }
    }
    let palette: Vec<[u8; 4]> = medoid
        .iter()
        .filter(|m| m.0.is_finite())
        .map(|&(_, i)| groups[i].rgba().map(|v| v.round() as u8))
        .collect();
    let features: Vec<[f32; 6]> = palette
        .iter()
        .map(|p| composite_lab(p.map(f32::from)))
        .collect();
    let mut mapped = Vec::with_capacity(groups.len());
    for (i, g) in groups.iter().enumerate() {
        if i & 0xFFFF == 0 {
            request.check()?;
        }
        mapped.push(match nearest_center(&g.feature, &features) {
            0 => [0; 4],
            c => palette[c - 1],
        });
    }

    let mut previous = ([0u8; 4], [0u8; 4]);
    for (offset, p) in image.chunks_exact_mut(4).enumerate() {
        if offset & 0xFFFF == 0 {
            request.check()?;
        }
        if p[3] == 0 {
            continue;
        }
        let source = [p[0], p[1], p[2], p[3]];
        if source != previous.0 {
            let key = key_of(source);
            let i = groups.binary_search_by_key(&key, |g| g.key).unwrap();
            previous = (source, mapped[i]);
        }
        p.copy_from_slice(&previous.1);
    }
    Ok(())
}
