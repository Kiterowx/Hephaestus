use hephaestus_frame::SharedFrame;
use std::cmp::Ordering;

pub type Point = [f64; 2];
pub type Quad = [Point; 4];

pub struct Image {
    width: usize,
    height: usize,
    pub(super) data: Vec<u8>,
}

impl Image {
    fn at(&self, x: usize, y: usize) -> f64 {
        f64::from(self.data[y * self.width + x])
    }

    fn inside(&self, [x, y]: Point, border: f64) -> bool {
        x >= border
            && y >= border
            && x < self.width as f64 - border - 1.
            && y < self.height as f64 - border - 1.
    }

    fn sample(&self, [x, y]: Point) -> f64 {
        let (ix, iy) = (x as usize, y as usize);
        let (u, v) = (x - ix as f64, y - iy as f64);
        let top = self.at(ix, iy) * (1. - u) + self.at(ix + 1, iy) * u;
        let bottom = self.at(ix, iy + 1) * (1. - u) + self.at(ix + 1, iy + 1) * u;
        top * (1. - v) + bottom * v
    }
}

pub fn pyramid(frame: &SharedFrame) -> Result<Vec<Image>, String> {
    let (width, height) = (frame.width as usize, frame.height as usize);
    if width.min(height) < 20 {
        return Err("The video is too small to track.".into());
    }
    let data = frame.with_bytes(|pixels| {
        let mut gray = Vec::with_capacity(width * height);
        for y in 0..height {
            let row = if frame.flipped { height - 1 - y } else { y };
            for color in pixels[row * frame.pitch..row * frame.pitch + width * 4].chunks_exact(4) {
                gray.push(
                    ((29 * u32::from(color[0])
                        + 150 * u32::from(color[1])
                        + 77 * u32::from(color[2])
                        + 128)
                        >> 8) as u8,
                );
            }
        }
        gray
    })?;
    Ok(gray_pyramid(width, height, data))
}

pub(super) fn gray_pyramid(width: usize, height: usize, data: Vec<u8>) -> Vec<Image> {
    let mut levels = vec![Image {
        width,
        height,
        data,
    }];
    while levels.len() < 5 {
        let prev = levels.last().unwrap();
        let (width, height) = (prev.width / 2, prev.height / 2);
        if width.min(height) < 28 {
            break;
        }
        let mut data = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                let i = y * 2 * prev.width + x * 2;
                let sum = u16::from(prev.data[i])
                    + u16::from(prev.data[i + 1])
                    + u16::from(prev.data[i + prev.width])
                    + u16::from(prev.data[i + prev.width + 1]);
                data.push(((sum + 2) / 4) as u8);
            }
        }
        levels.push(Image {
            width,
            height,
            data,
        });
    }
    levels
}

pub fn valid_quad(quad: Quad) -> bool {
    let crosses: [f64; 4] = std::array::from_fn(|i| {
        let [a, b, c] = [quad[i], quad[(i + 1) % 4], quad[(i + 2) % 4]];
        (b[0] - a[0]) * (c[1] - b[1]) - (b[1] - a[1]) * (c[0] - b[0])
    });
    crosses.iter().all(|v| *v > 4.) || crosses.iter().all(|v| *v < -4.)
}

pub fn valid_region(quad: Quad, [w, h]: [u32; 2]) -> bool {
    let twice_area: f64 = (0..4)
        .map(|i| {
            let [x, y] = quad[i];
            let [u, v] = quad[(i + 1) % 4];
            x * v - y * u
        })
        .sum();
    valid_quad(quad)
        && twice_area.abs() >= 128.
        && quad
            .iter()
            .all(|&[x, y]| x >= 0. && x < w as f64 && y >= 0. && y < h as f64)
}

pub(super) fn contains(quad: Quad, at: Point) -> bool {
    let side = |i: usize| {
        let (a, b) = (quad[i], quad[(i + 1) % 4]);
        (b[0] - a[0]) * (at[1] - a[1]) - (b[1] - a[1]) * (at[0] - a[0])
    };
    (0..4).all(|i| side(i) >= 0.) || (0..4).all(|i| side(i) <= 0.)
}

pub fn features(
    image: &Image,
    quad: Quad,
    exclude: Option<[Point; 2]>,
) -> Result<Vec<Point>, String> {
    let min = std::array::from_fn::<_, 2, _>(|k| {
        quad.iter()
            .map(|p| p[k])
            .fold(f64::INFINITY, f64::min)
            .max(5.) as usize
    });
    let max = std::array::from_fn::<_, 2, _>(|k| {
        quad.iter()
            .map(|p| p[k])
            .fold(0., f64::max)
            .min([image.width, image.height][k] as f64 - 6.) as usize
    });
    let mut cells = [None; 100];
    if min[0] >= max[0] || min[1] >= max[1] {
        return Err("The tracking region lies outside the frame.".into());
    }
    let stride = ((max[0] - min[0]).min(max[1] - min[1]) / 110).max(1);
    for y in (min[1]..max[1]).step_by(stride) {
        for x in (min[0]..max[0]).step_by(stride) {
            let p = [x as f64, y as f64];
            if !contains(quad, p)
                || exclude.is_some_and(|[a, b]| {
                    (0..2).all(|k| p[k] >= a[k].min(b[k]) && p[k] <= a[k].max(b[k]))
                })
            {
                continue;
            }
            let (mut xx, mut yy, mut xy) = (0., 0., 0.);
            for j in y - 1..=y + 1 {
                for i in x - 1..=x + 1 {
                    let dx = image.at(i + 1, j) - image.at(i - 1, j);
                    let dy = image.at(i, j + 1) - image.at(i, j - 1);
                    xx += dx * dx;
                    yy += dy * dy;
                    xy += dx * dy;
                }
            }
            let strength = (xx + yy - (xx - yy).hypot(2. * xy)) * 0.5;
            let cell =
                (y - min[1]) * 10 / (max[1] - min[1]) * 10 + (x - min[0]) * 10 / (max[0] - min[0]);
            if strength > 64. && cells[cell].is_none_or(|(v, _)| strength > v) {
                cells[cell] = Some((strength, p));
            }
        }
    }
    let mut choices: Vec<_> = cells.into_iter().flatten().collect();
    choices.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut output = Vec::new();
    for (_, p) in choices {
        if output
            .iter()
            .all(|q: &Point| (p[0] - q[0]).hypot(p[1] - q[1]) > 5.)
        {
            output.push(p);
        }
        if output.len() == 48 {
            break;
        }
    }
    if output.len() < 6 {
        return Err("Choose a region with more texture to track.".into());
    }
    Ok(output)
}

#[derive(Clone, Copy, Debug)]
pub struct Map(pub [f64; 8]);
impl Map {
    pub const IDENTITY: Self = Self([1., 0., 0., 0., 1., 0., 0., 0.]);
    pub fn point(self, [x, y]: Point) -> Point {
        let [a, b, c, d, e, f, g, h] = self.0;
        let w = g * x + h * y + 1.;
        [(a * x + b * y + c) / w, (d * x + e * y + f) / w]
    }
}

fn match_point(reference: &[Image], current: &[Image], origin: Point, prior: Map) -> Option<Point> {
    let mut result = prior.point(origin);
    let initial = result;
    let basis = [
        prior.point([origin[0] + 1., origin[1]]),
        prior.point([origin[0], origin[1] + 1.]),
    ];
    let dx = [basis[0][0] - initial[0], basis[0][1] - initial[1]];
    let dy = [basis[1][0] - initial[0], basis[1][1] - initial[1]];
    let mut fine = false;
    for level in (0..reference.len()).rev() {
        let scale = (1u32 << level) as f64;
        let (a, b) = (&reference[level], &current[level]);
        let locate = |p: Point| p.map(|v| (v + 0.5) / scale - 0.5);
        let p = locate(origin);
        if !a.inside(p, 4.) {
            continue;
        }
        let mut q = locate(result);
        let mut patch = [0.; 49];
        for (i, value) in patch.iter_mut().enumerate() {
            *value = a.sample([p[0] + (i % 7) as f64 - 3., p[1] + (i / 7) as f64 - 3.]);
        }
        let mean = patch.iter().sum::<f64>() / 49.;
        for v in &mut patch {
            *v -= mean;
        }
        let power = patch.iter().map(|v| v * v).sum::<f64>();
        if power < 110. {
            continue;
        }
        let margin = 3. * (dx[0].abs() + dy[0].abs()).max(dx[1].abs() + dy[1].abs()) + 1.;
        let cost = |z: Point| {
            if !b.inside(z, margin) {
                return 2.;
            }
            let (mut sum, mut squared, mut cross) = (0., 0., 0.);
            for (i, ref_value) in patch.iter().enumerate() {
                let (x, y) = ((i % 7) as f64 - 3., (i / 7) as f64 - 3.);
                let value = b.sample([z[0] + dx[0] * x + dy[0] * y, z[1] + dx[1] * x + dy[1] * y]);
                sum += value;
                squared += value * value;
                cross += ref_value * value;
            }
            let variance = squared - sum * sum / 49.;
            if variance < 100. {
                2.
            } else {
                1. - cross / (power * variance).sqrt()
            }
        };
        let radius = if fine { 2i32 } else { 4 };
        let mut best = (cost(q), q);
        for y in -radius..=radius {
            for x in -radius..=radius {
                let z = [q[0] + x as f64, q[1] + y as f64];
                let score = cost(z);
                if score < best.0 - 1e-9 {
                    best = (score, z);
                }
            }
        }
        if best.0 > 0.50 {
            if level == 0 {
                return None;
            }
            continue;
        }
        q = best.1;
        for axis in 0..2 {
            let mut l = q;
            let mut r = q;
            l[axis] -= 0.5;
            r[axis] += 0.5;
            let (left, middle, right) = (cost(l), cost(q), cost(r));
            let curvature = left + right - 2. * middle;
            if curvature > 1e-6 {
                q[axis] += (0.25 * (left - right) / curvature).clamp(-0.5, 0.5);
            }
        }
        result = q.map(|v| (v + 0.5) * scale - 0.5);
        if level == 0 {
            return (cost(q) < 0.35).then_some(result);
        }
        fine = true;
    }
    None
}

type Pair = (Point, Point);
pub(super) fn fit(pairs: &[Pair], planar: bool) -> Option<Map> {
    if pairs.len() < if planar { 4 } else { 2 } {
        return None;
    }
    let avg = |dst: bool| {
        std::array::from_fn::<_, 2, _>(|k| {
            pairs
                .iter()
                .map(|&(a, b)| if dst { b[k] } else { a[k] })
                .sum::<f64>()
                / pairs.len() as f64
        })
    };
    let (src, dst) = (avg(false), avg(true));
    let span = pairs
        .iter()
        .map(|(a, _)| (a[0] - src[0]).hypot(a[1] - src[1]))
        .sum::<f64>()
        / pairs.len() as f64;
    if span < 1. {
        return None;
    }
    let n = if planar { 8 } else { 4 };
    let mut matrix = [[0.; 9]; 8];
    for &(a, b) in pairs {
        let [x, y] = std::array::from_fn(|k| (a[k] - src[k]) / span);
        let [u, v] = std::array::from_fn(|k| (b[k] - dst[k]) / span);
        let rows = if planar {
            [
                [x, y, 1., 0., 0., 0., -u * x, -u * y],
                [0., 0., 0., x, y, 1., -v * x, -v * y],
            ]
        } else {
            [
                [x, -y, 1., 0., 0., 0., 0., 0.],
                [y, x, 0., 1., 0., 0., 0., 0.],
            ]
        };
        for (row, rhs) in rows.into_iter().zip([u, v]) {
            for i in 0..n {
                for j in 0..n {
                    matrix[i][j] += row[i] * row[j];
                }
                matrix[i][n] += row[i] * rhs;
            }
        }
    }
    for i in 0..n {
        let pivot = (i..n).max_by(|&a, &b| {
            matrix[a][i]
                .abs()
                .partial_cmp(&matrix[b][i].abs())
                .unwrap_or(Ordering::Equal)
        })?;
        matrix.swap(i, pivot);
        let d = matrix[i][i];
        if d.abs() < 1e-9 {
            return None;
        }
        for j in i..=n {
            matrix[i][j] /= d;
        }
        for k in 0..n {
            if k == i {
                continue;
            }
            let d = matrix[k][i];
            for j in i..=n {
                matrix[k][j] -= d * matrix[i][j];
            }
        }
    }
    let m: [f64; 8] = std::array::from_fn(|i| matrix[i][n]);
    let [a, b, c, d, e, f, g, h] = if planar {
        m
    } else {
        [m[0], -m[1], m[2], m[1], m[0], m[3], 0., 0.]
    };
    let (g, h) = (g / span, h / span);
    let w = 1. - g * src[0] - h * src[1];
    if w.abs() < 1e-10 {
        return None;
    }
    Some(Map([
        a + dst[0] * g,
        b + dst[0] * h,
        c * span - a * src[0] - b * src[1] + dst[0] * w,
        d + dst[1] * g,
        e + dst[1] * h,
        f * span - d * src[0] - e * src[1] + dst[1] * w,
        g,
        h,
    ]
    .map(|v| v / w)))
}

#[derive(Clone, Copy)]
pub struct Track {
    pub map: Map,
    pub inliers: usize,
    pub rmse: f64,
}

fn refine_feature(reference: &Image, current: &Image, p: Point, map: Map) -> Option<Pair> {
    let origin = map.point(p);
    let u = map.point([p[0] + 1., p[1]]);
    let v = map.point([p[0], p[1] + 1.]);
    let (a, b, c, d) = (
        u[0] - origin[0],
        v[0] - origin[0],
        u[1] - origin[1],
        v[1] - origin[1],
    );
    let det = a * d - b * c;
    if det.abs() < 1e-5 || !current.inside(origin, 6.) {
        return None;
    }
    let inv = [d / det, -b / det, -c / det, a / det];
    let anchor = origin.map(|x| x.round() as usize);
    let mut q = origin;
    for _ in 0..6 {
        let (mut xx, mut yy, mut xy, mut xr, mut yr, mut sx, mut sy, mut sr, mut sse, mut n) =
            (0., 0., 0., 0., 0., 0., 0., 0., 0., 0.);
        for y in anchor[1] - 4..=anchor[1] + 4 {
            for x in anchor[0] - 4..=anchor[0] + 4 {
                let (dx, dy) = (x as f64 - q[0], y as f64 - q[1]);
                let rp = [
                    p[0] + inv[0] * dx + inv[1] * dy,
                    p[1] + inv[2] * dx + inv[3] * dy,
                ];
                if !reference.inside(rp, 1.) {
                    continue;
                }
                let (i, j) = (rp[0] as usize, rp[1] as usize);
                let (fx, fy) = (rp[0] - i as f64, rp[1] - j as f64);
                let (r0, r1, r2, r3) = (
                    reference.at(i, j),
                    reference.at(i + 1, j),
                    reference.at(i, j + 1),
                    reference.at(i + 1, j + 1),
                );
                let rx = (1. - fy) * (r1 - r0) + fy * (r3 - r2);
                let ry = (1. - fx) * (r2 - r0) + fx * (r3 - r1);
                let gx = rx * inv[0] + ry * inv[2];
                let gy = rx * inv[1] + ry * inv[3];
                let r = (1. - fy) * (r0 + fx * (r1 - r0)) + fy * (r2 + fx * (r3 - r2))
                    - current.at(x, y);
                xx += gx * gx;
                yy += gy * gy;
                xy += gx * gy;
                xr += gx * r;
                yr += gy * r;
                sx += gx;
                sy += gy;
                sr += r;
                sse += r * r;
                n += 1.;
            }
        }
        if n < 50. || (sse - sr * sr / n) / n > 625. {
            return None;
        }
        xx -= sx * sx / n;
        yy -= sy * sy / n;
        xy -= sx * sy / n;
        xr -= sx * sr / n;
        yr -= sy * sr / n;
        let det = xx * yy - xy * xy;
        if det < 100. {
            return None;
        }
        let dx = (yy * xr - xy * yr) / det;
        let dy = (xx * yr - xy * xr) / det;
        q[0] += dx;
        q[1] += dy;
        if (q[0] - origin[0]).hypot(q[1] - origin[1]) >= 1.5 {
            return None;
        }
        if dx * dx + dy * dy < 0.000001 {
            break;
        }
    }
    Some((p, q))
}

pub fn refine_cpu(
    reference: &Image,
    current: &Image,
    points: &[Point],
    initial: Track,
    planar: bool,
) -> Track {
    let pairs = points
        .iter()
        .filter_map(|&p| refine_feature(reference, current, p, initial.map))
        .collect();
    finish_refinement(pairs, initial, planar)
}

pub fn measure(
    reference: &[Image],
    current: &[Image],
    points: &[Point],
    prior: Map,
    planar: bool,
) -> Option<Track> {
    let pairs: Vec<Pair> = points
        .iter()
        .filter_map(|&p| Some((p, match_point(reference, current, p, prior)?)))
        .collect();
    if pairs.len() < 6 {
        return None;
    }
    let sample = if planar { 4 } else { 2 };
    let mut best = Vec::new();
    let mut best_error = f64::INFINITY;
    let error = |m: Map, (a, b): Pair| {
        let q = m.point(a);
        (q[0] - b[0]).hypot(q[1] - b[1])
    };
    let mut rng = 49297u32;
    for _ in 0..if planar { 220 } else { 80 } {
        let mut seed = Vec::with_capacity(sample);
        while seed.len() < sample {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let pair = pairs[((u64::from(rng) * pairs.len() as u64) >> 32) as usize];
            if !seed.contains(&pair) {
                seed.push(pair);
            }
        }
        if let Some(m) = fit(&seed, planar) {
            let inliers: Vec<_> = pairs
                .iter()
                .copied()
                .filter(|&p| error(m, p) < 1.8)
                .collect();
            let sum = inliers.iter().map(|&p| error(m, p).powi(2)).sum::<f64>();
            if inliers.len() > best.len() || inliers.len() == best.len() && sum < best_error {
                best = inliers;
                best_error = sum;
            }
        }
    }
    if best.len() < 6 || best.len() * 4 < points.len() {
        return None;
    }
    let m = fit(&best, planar)?;
    let rmse = (best.iter().map(|&p| error(m, p).powi(2)).sum::<f64>() / best.len() as f64).sqrt();
    Some(Track {
        map: m,
        inliers: best.len(),
        rmse,
    })
}

pub(super) fn finish_refinement(mut pairs: Vec<Pair>, initial: Track, planar: bool) -> Track {
    if pairs.len() < 6 {
        return initial;
    }
    let error = |m: Map, (p, q): (Point, Point)| {
        let v = m.point(p);
        (v[0] - q[0]).hypot(v[1] - q[1])
    };
    let Some(candidate) = fit(&pairs, planar) else {
        return initial;
    };
    pairs.retain(|&p| error(candidate, p) < 0.8);
    if pairs.len() < 6 {
        return initial;
    }
    let Some(refined) = fit(&pairs, planar) else {
        return initial;
    };
    let rmse = (pairs
        .iter()
        .map(|&p| error(refined, p).powi(2))
        .sum::<f64>()
        / pairs.len() as f64)
        .sqrt();
    Track {
        map: refined,
        inliers: pairs.len(),
        rmse,
    }
}
