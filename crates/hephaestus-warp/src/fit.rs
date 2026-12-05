use crate::{Point, Projection, Quad, mesh::UNIT};

fn least_squares(mut rows: Vec<Vec<f64>>, n: usize) -> Option<Vec<f64>> {
    if rows.len() < n {
        return None;
    }
    for k in 0..n {
        let norm = rows[k..].iter().map(|r| r[k] * r[k]).sum::<f64>().sqrt();
        if norm < 1e-11 {
            return None;
        }
        let scale = if rows[k][k] >= 0. { norm } else { -norm };
        let mut v: Vec<_> = rows[k..].iter().map(|r| r[k]).collect();
        v[0] += scale;
        let norm = v.iter().map(|v| v * v).sum::<f64>();
        for col in k..=n {
            let factor = 2.
                * rows[k..]
                    .iter()
                    .zip(&v)
                    .map(|(r, v)| r[col] * v)
                    .sum::<f64>()
                / norm;
            for (r, u) in rows[k..].iter_mut().zip(&v) {
                r[col] -= factor * u;
            }
        }
    }
    let mut x = vec![0.; n];
    for i in (0..n).rev() {
        x[i] = (rows[i][n] - ((i + 1)..n).map(|j| rows[i][j] * x[j]).sum::<f64>()) / rows[i][i];
    }
    Some(x)
}

pub fn glyph(src: &[Point], dst: &[Point], corners: Quad) -> Result<Quad, String> {
    let error = |q: Quad| -> Option<f64> {
        let h = Projection::new(UNIT, q).ok()?;
        let mut e = 0_f64;
        for (&p, &d) in src.iter().zip(dst) {
            let t = h.point(p).ok()?;
            e = e.max((t[0] - d[0]).hypot(t[1] - d[1]));
        }
        Some(e)
    };
    let mut best = error(corners).map(|e| (corners, e));
    if src.is_empty() || best.is_some_and(|(_, e)| e < 0.12) {
        return best
            .map(|p| p.0)
            .ok_or("The glyph has no projectable area.".into());
    }
    let samples: Vec<_> = src
        .iter()
        .copied()
        .zip(dst.iter().copied())
        .step_by((src.len() / 140).max(1))
        .collect();
    let center: Point = std::array::from_fn(|i| {
        samples.iter().map(|(_, p)| p[i]).sum::<f64>() / samples.len() as f64
    });
    for projective in [false, true] {
        let n = if projective { 8 } else { 6 };
        let mut eq = Vec::new();
        for &([x, y], [sx, sy]) in &samples {
            let (dx, dy) = (sx - center[0], sy - center[1]);
            let mut a = vec![x, y, 1., 0., 0., 0.];
            let mut b = vec![0., 0., 0., x, y, 1.];
            if projective {
                a.extend([-x * dx, -y * dx]);
                b.extend([-x * dy, -y * dy]);
            }
            a.push(dx);
            b.push(dy);
            eq.push(a);
            eq.push(b);
        }
        if let Some(c) = least_squares(eq, n) {
            let q = UNIT.map(|[x, y]| {
                let z = if projective {
                    1. + c[6] * x + c[7] * y
                } else {
                    1.
                };
                [
                    (c[0] * x + c[1] * y + c[2]) / z + center[0],
                    (c[3] * x + c[4] * y + c[5]) / z + center[1],
                ]
            });
            if let Some(e) = error(q) {
                if best.is_none_or(|(_, old)| e < old) {
                    best = Some((q, e));
                }
            }
        }
    }
    best.map(|p| p.0)
        .ok_or("The glyph has no projectable area.".into())
}
