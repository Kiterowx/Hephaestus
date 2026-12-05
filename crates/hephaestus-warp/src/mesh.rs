use crate::{Point, Projection, Quad};
use serde::{Deserialize, Serialize};

pub const UNIT: Quad = [[0., 0.], [1., 0.], [1., 1.], [0., 1.]];

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum FormKind {
    Arc,
    Cylinder,
    Page,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
pub struct Form {
    pub kind: FormKind,
    pub degrees: f64,
    pub aspect: f64,
}

impl Form {
    fn offset(self, [u, v]: Point) -> Point {
        let a = self.degrees.to_radians();
        if a.abs() < 1e-8 {
            return [0., 0.];
        }
        let x = u - 0.5;
        let y = (v - 0.5) / self.aspect;
        let (xx, yy, z) = match self.kind {
            FormKind::Arc => {
                let (s, c) = (a * x).sin_cos();
                (s / a - y * s, (1. - c) / a + y * c, 0.)
            }
            FormKind::Cylinder => {
                let (s, c) = (a * x).sin_cos();
                (s / a, y, (1. - c) / a)
            }
            FormKind::Page => {
                let (nx, ny) = (0.98_f64, -(1.0_f64 - 0.98 * 0.98).sqrt());
                let distance = ((x + 0.12) * nx + y * ny).max(0.);
                let curvature = a / 0.62;
                let (s, c) = (curvature * distance).sin_cos();
                let shift = s / curvature - distance;
                (x + nx * shift, y + ny * shift, -(1. - c) / curvature)
            }
        };
        let scale = 1.5 / (1.5 + z);
        [xx * scale - x, (yy * scale - y) * self.aspect]
    }
}

#[derive(Clone, Deserialize, Serialize, PartialEq)]
pub struct Grid {
    pub rows: usize,
    pub cols: usize,
    pub offsets: Vec<Point>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub tangents: std::collections::BTreeMap<usize, Point>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form: Option<Form>,
}

impl Grid {
    pub fn regular(rows: usize, cols: usize) -> Self {
        Self {
            rows,
            cols,
            offsets: vec![[0., 0.]; rows * cols],
            tangents: Default::default(),
            form: None,
        }
    }
    pub fn valid(&self) -> bool {
        (2..=16).contains(&self.rows)
            && (2..=16).contains(&self.cols)
            && self
                .form
                .is_none_or(|f| f.degrees.abs() <= 160. && (1e-6..1e6).contains(&f.aspect))
            && self.tangents.iter().all(|(key, delta)| {
                *key < self.rows * self.cols * 4
                    && delta.iter().all(|v| v.is_finite() && v.abs() <= 64.)
            })
            && self.offsets.len() == self.rows * self.cols
            && self
                .offsets
                .iter()
                .flatten()
                .all(|v| v.is_finite() && v.abs() <= 64.)
    }
    pub fn active(&self) -> bool {
        !self.tangents.is_empty()
            || self.form.is_some_and(|f| f.degrees != 0.)
            || self.offsets.iter().flatten().any(|v| *v != 0.)
    }
    pub fn node(&self, i: usize) -> Point {
        [
            (i % self.cols) as f64 / (self.cols - 1) as f64,
            (i / self.cols) as f64 / (self.rows - 1) as f64,
        ]
    }
    pub(crate) fn weights(value: f64, count: usize) -> [(usize, f64); 4] {
        let t = value.clamp(0., 1.) * (count - 1) as f64;
        let i = (t.floor() as usize).min(count - 2);
        let s = t - i as f64;
        let s2 = s * s;
        let s3 = s2 * s;
        let weights = [
            -0.5 * s + s2 - 0.5 * s3,
            1. - 2.5 * s2 + 1.5 * s3,
            0.5 * s + 2. * s2 - 1.5 * s3,
            -0.5 * s2 + 0.5 * s3,
        ];
        std::array::from_fn(|n| ((i + n).saturating_sub(1).min(count - 1), weights[n]))
    }
    fn free_offset(&self, [u, v]: Point) -> Point {
        let mut p = [0., 0.];
        for (x, wx) in Self::weights(u, self.cols) {
            for (y, wy) in Self::weights(v, self.rows) {
                let shift = self.offsets[y * self.cols + x];
                p[0] += wx * wy * shift[0];
                p[1] += wx * wy * shift[1];
            }
        }
        p
    }
    pub fn sides(&self, node: usize) -> Vec<usize> {
        let (x, y) = (node % self.cols, node / self.cols);
        [x > 0, x + 1 < self.cols, y > 0, y + 1 < self.rows]
            .iter()
            .enumerate()
            .filter_map(|(i, &ok)| ok.then_some(i))
            .collect()
    }
    fn tangent_offset(&self, [u, v]: Point) -> Point {
        if self.tangents.is_empty() {
            return [0., 0.];
        }
        let cell = |k: f64, n: usize| {
            let p = k.clamp(0., 1.) * (n - 1) as f64;
            let i = (p.floor() as usize).min(n - 2);
            (i, p - i as f64)
        };
        let (i, x) = cell(u, self.cols);
        let (j, y) = cell(v, self.rows);
        let h = |t: f64| [3. * t * (1. - t).powi(2), 3. * t * t * (1. - t)];
        let mix = |t: f64| {
            let k = t * t * (3. - 2. * t);
            [1. - k, k]
        };
        let mut offset = [0.; 2];
        for a in 0..2 {
            for b in 0..2 {
                let node = (j + b) * self.cols + i + a;
                for (side, weight) in [(1 - a, h(x)[a] * mix(y)[b]), (3 - b, h(y)[b] * mix(x)[a])] {
                    if let Some(delta) = self.tangents.get(&(4 * node + side)) {
                        for n in 0..2 {
                            offset[n] += delta[n] * weight;
                        }
                    }
                }
            }
        }
        offset
    }
    fn handle_base(&self, node: usize, side: usize) -> Point {
        let p = self.node(node);
        let axis = side / 2;
        let step = if axis == 0 {
            1. / (self.cols - 1) as f64
        } else {
            1. / (self.rows - 1) as f64
        };
        let sign = if side % 2 == 1 { 1. } else { -1. };
        let mut next = p;
        next[axis] += sign * step * 1e-5;
        let at = |v: Point| {
            let a = self.free_offset(v);
            let b = self.form_offset(v);
            [v[0] + a[0] + b[0], v[1] + a[1] + b[1]]
        };
        let (a, b) = (at(p), at(next));
        std::array::from_fn(|i| a[i] + (b[i] - a[i]) / (3e-5))
    }
    pub fn handle(&self, node: usize, side: usize) -> Point {
        let base = self.handle_base(node, side);
        let d = self
            .tangents
            .get(&(4 * node + side))
            .copied()
            .unwrap_or([0.; 2]);
        [base[0] + d[0], base[1] + d[1]]
    }
    pub fn move_handle(&mut self, node: usize, side: usize, p: Point) {
        let base = self.handle_base(node, side);
        let d = [p[0] - base[0], p[1] - base[1]];
        if d.iter().all(|v| v.is_finite() && v.abs() <= 64.) {
            self.tangents.insert(4 * node + side, d);
        }
    }
    pub fn form_offset(&self, p: Point) -> Point {
        self.form.map(|f| f.offset(p)).unwrap_or([0., 0.])
    }
    pub fn offset(&self, p: Point) -> Point {
        let a = self.free_offset(p);
        let b = self.form_offset(p);
        let c = self.tangent_offset(p);
        [a[0] + b[0] + c[0], a[1] + b[1] + c[1]]
    }
    pub fn resize(&self, rows: usize, cols: usize) -> Self {
        if (rows, cols) == (self.rows, self.cols) {
            return self.clone();
        }
        let mut grid = Self::regular(rows, cols);
        grid.form = self.form;
        for i in 0..grid.offsets.len() {
            let p = grid.node(i);
            let a = self.free_offset(p);
            let b = self.tangent_offset(p);
            grid.offsets[i] = [a[0] + b[0], a[1] + b[1]];
        }
        if !self.tangents.is_empty() {
            for node in 0..grid.offsets.len() {
                let p = grid.node(node);
                let at = |q: Point| {
                    let d = self.offset(q);
                    [q[0] + d[0], q[1] + d[1]]
                };
                let a = at(p);
                for side in grid.sides(node) {
                    let axis = side / 2;
                    let size = if axis == 0 { cols - 1 } else { rows - 1 };
                    let mut q = p;
                    q[axis] += if side % 2 == 1 { 1. } else { -1. } * 1e-5 / size as f64;
                    let b = at(q);
                    let handle = std::array::from_fn(|i| a[i] + (b[i] - a[i]) / 3e-5);
                    grid.move_handle(node, side, handle);
                }
            }
        }
        grid
    }
}

pub struct Surface<'a> {
    to_unit: Projection,
    to_target: Projection,
    from_target: Projection,
    from_unit: Projection,
    grid: &'a Grid,
}

fn between(a: Point, b: Point, t: f64) -> Point {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}

impl<'a> Surface<'a> {
    pub fn new(source: Quad, target: Quad, grid: &'a Grid) -> Result<Self, String> {
        Ok(Self {
            to_unit: Projection::new(source, UNIT)?,
            to_target: Projection::new(UNIT, target)?,
            from_target: Projection::new(target, UNIT)?,
            from_unit: Projection::new(UNIT, source)?,
            grid,
        })
    }
    pub fn map_uv(&self, uv: Point) -> Result<Point, String> {
        let d = self.grid.offset(uv);
        self.to_target.point([uv[0] + d[0], uv[1] + d[1]])
    }
    pub fn point(&self, p: Point) -> Result<Point, String> {
        self.map_uv(self.to_unit.point(p)?)
    }
    pub fn original(&self, screen: Point) -> Result<Point, String> {
        let wanted = self.from_target.point(screen)?;
        let mut uv = wanted;
        for _ in 0..24 {
            let d = self.grid.offset(uv);
            let err = [uv[0] + d[0] - wanted[0], uv[1] + d[1] - wanted[1]];
            if err[0].hypot(err[1]) < 1e-9 {
                return self.from_unit.point(uv);
            }
            let step = 1e-5;
            let u = self.grid.offset([uv[0] + step, uv[1]]);
            let v = self.grid.offset([uv[0], uv[1] + step]);
            let (a, b, c, e) = (
                1. + (u[0] - d[0]) / step,
                (v[0] - d[0]) / step,
                (u[1] - d[1]) / step,
                1. + (v[1] - d[1]) / step,
            );
            let det = a * e - b * c;
            if det.abs() < 1e-10 {
                break;
            }
            uv[0] -= (e * err[0] - b * err[1]) / det;
            uv[1] -= (a * err[1] - c * err[0]) / det;
        }
        Err("The point has no stable position on this mesh.".into())
    }
    fn segment(
        &self,
        a: Point,
        b: Point,
        pa: Point,
        pb: Point,
        depth: usize,
        out: &mut Vec<Point>,
    ) -> Result<(), String> {
        let mut error = 0.0_f64;
        let mut mid = [0., 0.];
        let dx = pb[0] - pa[0];
        let dy = pb[1] - pa[1];
        let norm = dx * dx + dy * dy;
        for t in [0.25, 0.5, 0.75] {
            let p = self.map_uv(between(a, b, t))?;
            if t == 0.5 {
                mid = p;
            }
            let k = if norm == 0. {
                0.
            } else {
                (((p[0] - pa[0]) * dx + (p[1] - pa[1]) * dy) / norm).clamp(0., 1.)
            };
            error = error.max((pa[0] + k * dx - p[0]).hypot(pa[1] + k * dy - p[1]));
        }
        let span = ((a[0] - b[0]) * (self.grid.cols - 1) as f64)
            .abs()
            .max(((a[1] - b[1]) * (self.grid.rows - 1) as f64).abs());
        if depth >= 12 || (error <= 0.1 && span <= 1.) {
            out.push(pb);
        } else {
            let uv = between(a, b, 0.5);
            self.segment(a, uv, pa, mid, depth + 1, out)?;
            self.segment(uv, b, mid, pb, depth + 1, out)?;
        }
        Ok(())
    }
    pub fn contour(&self, path: &[Point]) -> Result<Vec<Point>, String> {
        if path.len() < 3 {
            return Ok(Vec::new());
        }
        if !self.grid.active() {
            return path.iter().map(|p| self.point(*p)).collect();
        }
        let points = path
            .iter()
            .map(|p| self.to_unit.point(*p))
            .collect::<Result<Vec<_>, _>>()?;
        let mut out = vec![self.map_uv(points[0])?];
        for i in 0..points.len() {
            let (a, b) = (points[i], points[(i + 1) % points.len()]);
            self.segment(a, b, *out.last().unwrap(), self.map_uv(b)?, 0, &mut out)?;
        }
        out.pop();
        Ok(out)
    }
}
