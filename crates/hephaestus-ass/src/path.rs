type Point = [f64; 2];
use serde::{Deserialize, Serialize};

#[derive(Clone, Deserialize, Serialize, PartialEq)]
pub struct Shape {
    pub path: String,
    pub factor: f64,
    #[serde(default)]
    pub inverse: bool,
}

fn midpoint(a: Point, b: Point) -> Point {
    [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5]
}

fn cubic(path: &mut Vec<Point>, p: [Point; 4], depth: u8) {
    let [a, b, c, d] = p;
    let dx = d[0] - a[0];
    let dy = d[1] - a[1];
    let length = dx.hypot(dy);
    let distance = |v: Point| {
        if length > 0. {
            let t = (((v[0] - a[0]) * dx + (v[1] - a[1]) * dy) / (length * length)).clamp(0., 1.);
            (v[0] - a[0] - t * dx).hypot(v[1] - a[1] - t * dy)
        } else {
            (v[0] - a[0]).hypot(v[1] - a[1])
        }
    };
    if depth >= 12 || distance(b).max(distance(c)) <= 0.0625 {
        path.push(d);
        return;
    }
    let (ab, bc, cd) = (midpoint(a, b), midpoint(b, c), midpoint(c, d));
    let (left, right) = (midpoint(ab, bc), midpoint(bc, cd));
    let center = midpoint(left, right);
    cubic(path, [a, ab, left, center], depth + 1);
    cubic(path, [center, right, cd, d], depth + 1);
}

fn flush_spline(path: &mut Vec<Point>, spline: &mut Vec<Point>, close: bool) -> Result<(), String> {
    if spline.is_empty() {
        return Ok(());
    }
    if spline.len() < 4 {
        return Err("An ASS spline needs four points.".into());
    }
    if close {
        spline.extend_from_within(..3);
    }
    for points in spline.windows(4) {
        let (a, b, c, d) = (points[0], points[1], points[2], points[3]);
        let p = std::array::from_fn(|i| (a[i] + 4. * b[i] + c[i]) / 6.);
        if path.len() <= 1 {
            path.clear();
        }
        let start = *path.last().unwrap_or(&p);
        if path.is_empty() {
            path.push(start);
        }
        let left = std::array::from_fn(|i| (2. * b[i] + c[i]) / 3.);
        let right = std::array::from_fn(|i| (b[i] + 2. * c[i]) / 3.);
        let end = std::array::from_fn(|i| (b[i] + 4. * c[i] + d[i]) / 6.);
        cubic(path, [start, left, right, end], 0);
    }
    spline.clear();
    Ok(())
}

pub fn drawing_tokens(input: &str) -> Result<Vec<&str>, String> {
    static TOKEN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)[mnlbspc]|[-+]?(?:\d+(?:\.\d*)?|\.\d+)(?:e[-+]?\d+)?").unwrap()
    });
    let gap = |s: &str| s.chars().all(|c| c.is_whitespace() || c == ',');
    let mut tokens = Vec::new();
    let mut start = 0;
    for item in TOKEN.find_iter(input) {
        if !gap(&input[start..item.start()]) {
            return Err("Unknown ASS drawing token.".into());
        }
        tokens.push(item.as_str());
        start = item.end();
    }
    if !gap(&input[start..]) {
        return Err("Unknown ASS drawing token.".into());
    }
    Ok(tokens)
}

impl Shape {
    pub fn contours(&self) -> Result<Vec<Vec<Point>>, String> {
        if !self.factor.is_finite() || self.factor <= 0. {
            return Err("Invalid ASS drawing scale.".into());
        }
        let source = self.path.to_ascii_lowercase();
        let mut tokens = drawing_tokens(&source)?.into_iter().peekable();
        let mut result = Vec::new();
        let mut path = Vec::new();
        let mut spline = Vec::new();
        let mut pen = None;
        while let Some(command) = tokens.next() {
            if !["m", "n", "l", "b", "s", "p", "c"].contains(&command) {
                return Err("Unknown ASS drawing command.".into());
            }
            let mut coords = Vec::new();
            while let Some(word) = tokens.peek() {
                let Ok(x) = word.parse::<f64>() else {
                    break;
                };
                tokens.next();
                let y = tokens
                    .next()
                    .and_then(|s| s.parse::<f64>().ok())
                    .ok_or("Incomplete ASS point.")?;
                let p = [x / self.factor, y / self.factor];
                if !p.iter().all(|v| v.is_finite() && v.abs() < 1e8) {
                    return Err("Invalid ASS point.".into());
                }
                coords.push(p);
            }
            if command != "p" && command != "c" {
                flush_spline(&mut path, &mut spline, false)?;
            }
            match command {
                "m" => {
                    if coords.is_empty() {
                        return Err("Empty ASS contour.".into());
                    }
                    if path.len() >= 3 {
                        result.push(std::mem::take(&mut path));
                    }
                    pen = coords.last().copied();
                    path = vec![pen.unwrap()];
                }
                "n" if !path.is_empty() && !coords.is_empty() => {
                    pen = coords.last().copied();
                    if path.len() == 1 {
                        path[0] = pen.unwrap();
                    }
                }
                "l" if !path.is_empty() => {
                    pen = coords.last().copied().or(pen);
                    path.extend(coords);
                }
                "b" if !path.is_empty() && !coords.is_empty() && coords.len() % 3 == 0 => {
                    pen = coords.last().copied();
                    for row in coords.chunks_exact(3) {
                        let a = *path.last().unwrap();
                        cubic(&mut path, [a, row[0], row[1], row[2]], 0);
                    }
                }
                "s" if !path.is_empty() => {
                    spline.push(pen.or_else(|| path.last().copied()).unwrap());
                    pen = coords.last().copied().or(pen);
                    spline.extend(coords);
                }
                "p" if !spline.is_empty() => {
                    pen = coords.last().copied().or(pen);
                    spline.extend(coords);
                }
                "c" if !path.is_empty() && coords.is_empty() => {
                    flush_spline(&mut path, &mut spline, true)?
                }
                _ => return Err("Incomplete ASS contour.".into()),
            }
        }
        flush_spline(&mut path, &mut spline, false)?;
        if path.len() >= 3 {
            result.push(path);
        }
        Ok(result)
    }
}
