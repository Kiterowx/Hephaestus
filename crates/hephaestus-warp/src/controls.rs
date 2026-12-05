use crate::{
    Point,
    solid::{Scene, Surface, V3},
};

#[derive(Copy, Clone, PartialEq)]
pub enum Control {
    Vertex,
    Mesh,
    Pivot,
    Texture,
    Rotate,
    Scale,
}
impl Control {
    pub const ALL: [Self; 6] = [
        Self::Mesh,
        Self::Vertex,
        Self::Rotate,
        Self::Scale,
        Self::Texture,
        Self::Pivot,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Vertex => "Vertices",
            Self::Mesh => "3D nodes",
            Self::Pivot => "Pivot",
            Self::Texture => "Texture",
            Self::Rotate => "Rotate",
            Self::Scale => "Scale",
        }
    }
}
fn solve(a: [V3; 3], b: V3) -> Result<V3, String> {
    let det = |[[a, b, c], [d, e, f], [g, h, i]]: [V3; 3]| {
        a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g)
    };
    let d = det(a);
    if d.abs() < 1e-14 {
        return Err("Degenerate camera transform.".into());
    }
    Ok(std::array::from_fn(|c| {
        let mut m = a;
        for r in 0..3 {
            m[r][c] = b[r];
        }
        det(m) / d
    }))
}
fn node(i: usize, [r, c]: [usize; 2]) -> Point {
    [
        (i % c) as f64 / (c - 1) as f64,
        (i / c) as f64 / (r - 1) as f64,
    ]
}

impl Surface<'_> {
    pub fn controls(&self, control: Control, face: usize) -> Result<Vec<V3>, String> {
        match control {
            Control::Pivot | Control::Rotate | Control::Scale => Ok(vec![self.state.pivot]),
            Control::Texture => Ok(vec![self.xyz([0.5, 0.5], face)?]),
            Control::Vertex => Ok(self
                .state
                .shape
                .solid()
                .into_iter()
                .flat_map(|(b, _)| b)
                .enumerate()
                .map(|(i, p)| {
                    let d = self.state.vertices.get(&i).copied().unwrap_or([0.; 3]);
                    [
                        self.center[0] + p[0] * self.size[0] / 2. + d[0],
                        self.center[1] + p[1] * self.size[1] / 2. + d[1],
                        p[2] * self.depth + d[2],
                    ]
                })
                .collect()),
            Control::Mesh => {
                let dims = self.divisions(face);
                (0..dims[0] * dims[1])
                    .map(|i| self.xyz(node(i, dims), face))
                    .collect()
            }
        }
    }
    pub fn divisions(&self, face: usize) -> [usize; 2] {
        self.state
            .mesh
            .get(&face)
            .map(|g| [g.len(), g[0].len()])
            .unwrap_or_else(|| self.state.divisions.map(|v| v.clamp(2, 64)))
    }
    fn at_depth(&self, p: Point, z: f64) -> Result<V3, String> {
        let plane = solve(self.state.warp, [p[0], p[1], 1.])?;
        if plane[2].abs() < 1e-12 {
            return Err("The point is on the horizon.".into());
        }
        let f = 1. + z / self.focal;
        Ok([
            self.center[0] + (plane[0] / plane[2] - self.center[0]) * f,
            self.center[1] + (plane[1] / plane[2] - self.center[1]) * f,
            z,
        ])
    }
    pub fn texture_uv(&self, target: Point, face: usize) -> Result<Point, String> {
        let mut uv = [0.5, 0.5];
        for _ in 0..20 {
            let p = self.map(uv, face)?;
            let d = [target[0] - p[0], target[1] - p[1]];
            if d[0].hypot(d[1]) < 1e-6 {
                return Ok(uv);
            }
            let e = 1e-4;
            let (x, y) = (
                self.map([uv[0] + e, uv[1]], face)?,
                self.map([uv[0], uv[1] + e], face)?,
            );
            let (a, b, c, f) = (
                (x[0] - p[0]) / e,
                (y[0] - p[0]) / e,
                (x[1] - p[1]) / e,
                (y[1] - p[1]) / e,
            );
            let det = a * f - b * c;
            if det.abs() < 1e-12 {
                return Err("The face is edge-on.".into());
            }
            uv[0] += ((d[0] * f - d[1] * b) / det).clamp(-0.25, 0.25);
            uv[1] += ((a * d[1] - c * d[0]) / det).clamp(-0.25, 0.25);
        }
        Err("The point has no stable position on this face.".into())
    }
}

impl Scene {
    pub fn parent_keys(key: &str) -> Vec<String> {
        if key == "all" {
            return vec![];
        }
        let mut keys = Vec::new();
        if let Some((slot, _)) = key.split_once('.') {
            keys.push(slot.into());
        }
        keys.push("all".into());
        keys
    }
    pub fn transform(&self, key: &str) -> crate::texture::Transform {
        let mut t = self
            .offsets
            .get(key)
            .map(|&[x, y, s, a]| crate::texture::Transform::uniform([x, y], s, a))
            .unwrap_or_default();
        if let Some(options) = self.textures.get(key) {
            t.scale[1] = options.sy.unwrap_or(t.scale[0]);
            t.pivot = options.pivot;
        }
        t
    }
    pub fn free_scale(&self, key: &str) -> bool {
        self.textures.get(key).is_some_and(|o| o.free)
    }
    pub fn store_transform(&mut self, key: &str, t: crate::texture::Transform) {
        let [sx, sy] = t.scale;
        self.offsets
            .insert(key.into(), [t.shift[0], t.shift[1], sx, t.angle]);
        if sx != sy || self.textures.contains_key(key) {
            let options = self.textures.entry(key.into()).or_default();
            options.sy = (sx != sy).then_some(sy);
        }
    }
    pub fn adjust_texture(&mut self, key: &str, scale: Point, angle: f64) -> Result<(), String> {
        let t = self.transform(key).adjusted(scale, angle)?;
        self.store_transform(key, t);
        Ok(())
    }
    pub fn local_delta(&self, key: &str, mut d: Point) -> Result<Point, String> {
        for parent in Self::parent_keys(key).iter().rev() {
            d = self.transform(parent).inverse_delta(d)?;
        }
        Ok(d)
    }
    pub fn resize_grid(&mut self, bounds: [Point; 2], n: usize) -> Result<(), String> {
        let s = Surface::new(bounds, self)?;
        let mut base = self.clone();
        base.mesh.clear();
        let bare = Surface::new(bounds, &base)?;
        let mut grids = Default::default();
        for &face in self.mesh.keys() {
            let mut grid = vec![vec![[0.; 3]; n]; n];
            for (r, row) in grid.iter_mut().enumerate() {
                for (c, val) in row.iter_mut().enumerate() {
                    let uv = node(r * n + c, [n, n]);
                    let a = s.xyz(uv, face)?;
                    let b = bare.xyz(uv, face)?;
                    *val = std::array::from_fn(|i| a[i] - b[i]);
                }
            }
            std::collections::BTreeMap::insert(&mut grids, face, grid);
        }
        self.mesh = grids;
        self.divisions = [n, n];
        Ok(())
    }
    pub fn scale_object(&mut self, ratio: f64) {
        for i in 0..3 {
            for j in 0..3 {
                self.pose[i][j] *= ratio;
            }
            self.pose[i][3] = self.pivot[i] + ratio * (self.pose[i][3] - self.pivot[i]);
        }
    }
    pub fn drag(
        &mut self,
        bounds: [Point; 2],
        control: Control,
        face: usize,
        index: usize,
        key: &str,
        start: Point,
        end: Point,
        depth: bool,
    ) -> Result<(), String> {
        let s = Surface::new(bounds, self)?;
        if control == Control::Texture {
            let a = s.texture_uv(start, face)?;
            let b = s.texture_uv(end, face)?;
            let d = [(b[0] - a[0]) * s.size[0], (b[1] - a[1]) * s.size[1]];
            let d = self.local_delta(key, d)?;
            let t = self
                .offsets
                .entry(key.to_owned())
                .or_insert([0., 0., 1., 0.]);
            t[0] += d[0];
            t[1] += d[1];
            return Ok(());
        }
        if control == Control::Pivot {
            self.pivot = s.at_depth(end, self.pivot[2])?;
            self.pivot_mode = "custom".into();
            return Ok(());
        }
        let xyz = s
            .controls(control, face)?
            .get(index)
            .copied()
            .ok_or("Invalid solid control.")?;
        let world = s.world(xyz);
        let (a, b) = (
            s.at_depth(start, world[2])?,
            s.at_depth(
                if depth { start } else { end },
                world[2] + if depth { start[1] - end[1] } else { 0. },
            )?,
        );
        let delta = solve(
            std::array::from_fn(|i| std::array::from_fn(|j| self.pose[i][j])),
            std::array::from_fn(|i| b[i] - a[i]),
        )?;
        if control == Control::Vertex {
            let v = self.vertices.entry(index).or_insert([0.; 3]);
            for i in 0..3 {
                v[i] += delta[i];
            }
            return Ok(());
        }
        let dims = s.divisions(face);
        let mut base = self.clone();
        base.mesh.clear();
        let bare = Surface::new(bounds, &base)?;
        let target = bare.xyz(node(index, dims), face)?;
        let mut edits = Vec::new();
        for f in 0..self.shape.face_count() {
            let dims = s.divisions(f);
            for i in 0..dims[0] * dims[1] {
                let xyz = bare.xyz(node(i, dims), f)?;
                if (0..3).all(|k| (xyz[k] - target[k]).abs() < 1e-5) {
                    edits.push((f, i, dims));
                }
            }
        }
        for (f, i, [rows, cols]) in edits {
            let grid = self
                .mesh
                .entry(f)
                .or_insert_with(|| vec![vec![[0.; 3]; cols]; rows]);
            for k in 0..3 {
                grid[i / cols][i % cols][k] += delta[k];
            }
        }
        Ok(())
    }
}
