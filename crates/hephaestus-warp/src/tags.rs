use super::{Point, Quad};

type V3 = [f64; 3];

fn difference(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] - b[i])
}

fn normal(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn rotate(mut v: V3, i: usize, j: usize, angle: f64) -> V3 {
    let (s, c) = angle.sin_cos();
    (v[i], v[j]) = (v[i] * c - v[j] * s, v[i] * s + v[j] * c);
    v
}

fn number(value: f64) -> Result<String, String> {
    if !value.is_finite() || value.abs() >= 1e12 {
        return Err("Perspective produces an invalid ASS coordinate.".into());
    }
    let text = format!("{value:.7}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    Ok(if text == "-0" { "0" } else { text }.to_owned())
}

pub fn encode(
    q: Quad,
    width: f64,
    height: f64,
    align: u8,
    scale: f64,
    origin: Point,
) -> Result<String, String> {
    if !(1..=9).contains(&align)
        || ![width, height, scale]
            .iter()
            .all(|x| x.is_finite() && *x > 0.)
    {
        return Err("Invalid ASS layer dimensions, alignment or layout scale.".into());
    }
    let z = 312.5 * scale;
    let a = [q[1][0] - q[2][0], q[1][1] - q[2][1]];
    let b = [q[3][0] - q[2][0], q[3][1] - q[2][1]];
    let d = [q[0][0] - q[2][0], q[0][1] - q[2][1]];
    let det = a[0] * b[1] - a[1] * b[0];
    let (zb, zd) = (
        (d[0] * b[1] - d[1] * b[0]) / det,
        (a[0] * d[1] - a[1] * d[0]) / det,
    );
    let weights = [1., zb, zb + zd - 1., zd];
    let mut points: [V3; 4] = std::array::from_fn(|i| {
        let w = weights[i];
        [(q[i][0] - origin[0]) * w, (q[i][1] - origin[1]) * w, z * w]
    });
    let n = normal(
        difference(points[1], points[0]),
        difference(points[3], points[0]),
    );
    let factor = (n[0] * points[0][0] + n[1] * points[0][1] + n[2] * points[0][2]) / (n[2] * z);
    for p in &mut points {
        *p = p.map(|v| v / factor);
        p[2] -= z;
    }
    let ry = n[0].atan2(n[2]);
    let n = rotate(n, 0, 2, ry);
    let rx = n[1].atan2(n[2]);
    points = points.map(|p| rotate(rotate(p, 0, 2, ry), 1, 2, rx));
    let ab = difference(points[1], points[0]);
    let rz = ab[1].atan2(ab[0]);
    points = points.map(|p| rotate(p, 0, 1, -rz));
    let ab = difference(points[1], points[0]);
    let ad = difference(points[3], points[0]);
    let w = ab.iter().map(|v| v * v).sum::<f64>().sqrt();
    let h = ad[1].abs();
    let (sx, sy) = (w / width, h / height);
    let x = origin[0] + points[0][0] + w * f64::from((align - 1) % 3) / 2.;
    let y = origin[1] + points[0][1] + h * (1. - f64::from((align - 1) / 3) / 2.);
    let mut tags = format!(
        "\\an{}\\pos({},{})\\org({},{})",
        align,
        number(x)?,
        number(y)?,
        number(origin[0])?,
        number(origin[1])?
    );
    for (name, value) in [
        ("frz", -rz.to_degrees()),
        ("frx", rx.to_degrees()),
        ("fry", -ry.to_degrees()),
        ("fax", ad[0] / ad[1] * sy / sx),
        ("fay", 0.),
        ("fscx", 100. * sx),
        ("fscy", 100. * sy),
    ] {
        tags.push('\\');
        tags.push_str(name);
        tags.push_str(&number(value)?);
    }
    Ok(tags)
}
