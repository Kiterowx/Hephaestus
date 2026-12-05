use image::GrayImage;

pub fn pixel_contours(mask: &GrayImage) -> Result<Vec<Vec<[f64; 2]>>, String> {
    pixel_contours_with(mask, || Ok(()))
}

pub fn pixel_contours_with(
    mask: &GrayImage,
    check: impl Fn() -> Result<(), String>,
) -> Result<Vec<Vec<[f64; 2]>>, String> {
    let (width, height) = mask.dimensions();
    let stride = width as usize + 1;
    let mut edges = vec![0u8; stride * (height as usize + 1)];
    let mut count = 0usize;
    for (x, y, pixel) in mask.enumerate_pixels() {
        if x == 0 && y % 16 == 0 {
            check()?;
        }
        if pixel[0] == 0 {
            continue;
        }
        let top = y as usize * stride + x as usize;
        for (index, direction, exposed) in [
            (top, 0, y == 0 || mask[(x, y - 1)][0] == 0),
            (top + 1, 1, x + 1 == width || mask[(x + 1, y)][0] == 0),
            (
                top + stride + 1,
                2,
                y + 1 == height || mask[(x, y + 1)][0] == 0,
            ),
            (top + stride, 3, x == 0 || mask[(x - 1, y)][0] == 0),
        ] {
            if exposed {
                edges[index] |= 1 << direction;
                count += 1;
            }
        }
        if count > 500_000 {
            return Err("The mask contour exceeds 500,000 vertices.".into());
        }
    }
    let mut rings = Vec::new();
    for start in 0..edges.len() {
        if start % 16384 == 0 {
            check()?;
        }
        while edges[start] != 0 {
            let mut at = start;
            let mut direction = edges[at].trailing_zeros() as usize;
            let mut ring = Vec::new();
            let mut previous = None;
            loop {
                if previous != Some(direction) {
                    ring.push([(at % stride) as f64, (at / stride) as f64]);
                    previous = Some(direction);
                }
                edges[at] &= !(1 << direction);
                at = match direction {
                    0 => at + 1,
                    1 => at + stride,
                    2 => at - 1,
                    _ => at - stride,
                };
                if at == start {
                    break;
                }
                direction = [(direction + 1) % 4, direction, (direction + 3) % 4]
                    .into_iter()
                    .find(|d| edges[at] & (1 << d) != 0)
                    .ok_or("Invalid mask boundary.")?;
            }
            rings.push(ring);
        }
    }
    Ok(rings)
}

pub fn simplify_path(p: &[[f64; 2]], error: f64) -> Vec<[f64; 2]> {
    try_simplify_path(p, error, || Ok(())).unwrap_or_else(|e: std::convert::Infallible| match e {})
}

pub fn try_simplify_path<E>(
    p: &[[f64; 2]],
    error: f64,
    check: impl Fn() -> Result<(), E>,
) -> Result<Vec<[f64; 2]>, E> {
    if p.len() < 3 {
        return Ok(Vec::new());
    }
    let dist = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2);
    let mut first = 0;
    let mut middle = 0;
    for _ in 0..3 {
        first = (first + middle) % p.len();
        let mut far = 0.;
        middle = 0;
        for j in 1..p.len() {
            let d = dist(p[first], p[(first + j) % p.len()]);
            if d > far {
                far = d;
                middle = j;
            }
        }
        if far <= error * error {
            return Ok(Vec::new());
        }
    }
    let rotated: Vec<_> = p
        .iter()
        .cycle()
        .skip(first)
        .take(p.len())
        .copied()
        .collect();
    let p = rotated.as_slice();
    let mut pts = p.to_vec();
    pts.push(p[0]);
    let mut keep = vec![false; pts.len()];
    keep[0] = true;
    keep[middle] = true;
    let mut jobs = vec![(0, middle), (middle, p.len())];
    while let Some((a, b)) = jobs.pop() {
        check()?;
        if b <= a + 1 {
            continue;
        }
        let [x, y] = pts[a];
        let (dx, dy) = (pts[b][0] - x, pts[b][1] - y);
        let denominator = dx * dx + dy * dy;
        let (mut worst, mut far) = (error, a);
        for i in a + 1..b {
            let q = pts[i];
            let t = if denominator > 0. {
                ((q[0] - x) * dx + (q[1] - y) * dy) / denominator
            } else {
                0.
            }
            .clamp(0., 1.);
            let d = (q[0] - x - t * dx).hypot(q[1] - y - t * dy);
            if d > worst {
                worst = d;
                far = i;
            }
        }
        if far != a {
            keep[far] = true;
            jobs.extend([(a, far), (far, b)]);
        }
    }
    let path: Vec<_> = p
        .iter()
        .zip(keep)
        .filter(|(_, keep)| *keep)
        .map(|(&p, _)| p)
        .collect();
    if path.len() < 3 {
        return Ok(path);
    }
    let n = path.len();
    let mut compact = Vec::with_capacity(n);
    let mut left = path[n - 1];
    let mut i = 0;
    while i < n {
        let p = path[i];
        let q = path[(i + 1) % n];
        let (dx, dy) = (q[0] - left[0], q[1] - left[1]);
        let cross = (p[0] - left[0]) * dy - (p[1] - left[1]) * dx;
        let forward = (p[0] - left[0]) * (q[0] - p[0]) + (p[1] - left[1]) * (q[1] - p[1]);
        if dx != 0.
            && dy != 0.
            && forward >= 0.
            && cross * cross <= 0.5 * error * error * (dx * dx + dy * dy)
        {
            if i + 1 < n {
                compact.push(q);
            }
            left = q;
            i += 2;
        } else {
            compact.push(p);
            left = p;
            i += 1;
        }
    }
    Ok(compact)
}
