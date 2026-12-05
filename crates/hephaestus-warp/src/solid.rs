use crate::Point;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    f64::consts::{FRAC_PI_2, FRAC_PI_4, PI},
};

pub type V3 = [f64; 3];
type M3 = [[f64; 3]; 3];
type M4 = [[f64; 4]; 4];
fn map<'de, D, K, V>(d: D) -> Result<BTreeMap<K, V>, D::Error>
where
    D: serde::Deserializer<'de>,
    K: std::str::FromStr + Ord,
    V: Deserialize<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum LuaMap<V> {
        Map(BTreeMap<String, V>),
        Empty([u8; 0]),
    }
    Ok(match LuaMap::deserialize(d)? {
        LuaMap::Map(m) => m
            .into_iter()
            .map(|(k, v)| {
                k.parse()
                    .map(|i| (i, v))
                    .map_err(|_| serde::de::Error::custom("Invalid scene index."))
            })
            .collect::<Result<_, _>>()?,
        LuaMap::Empty(_) => BTreeMap::new(),
    })
}
const ID3: M3 = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
const ID4: M4 = [
    [1., 0., 0., 0.],
    [0., 1., 0., 0.],
    [0., 0., 1., 0.],
    [0., 0., 0., 1.],
];

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Plane,
    Box,
    Prism,
    Pyramid,
    Cylinder,
    Sphere,
    Lantern,
}

impl Kind {
    pub const ALL: [Self; 7] = [
        Self::Plane,
        Self::Box,
        Self::Prism,
        Self::Pyramid,
        Self::Cylinder,
        Self::Sphere,
        Self::Lantern,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Plane => "Plane",
            Self::Box => "Box",
            Self::Prism => "Prism",
            Self::Pyramid => "Pyramid",
            Self::Cylinder => "Cylinder",
            Self::Sphere => "Sphere",
            Self::Lantern => "Lantern",
        }
    }
    pub(super) fn solid(self) -> Option<(&'static [V3], &'static [&'static [usize]])> {
        const CUBE: [V3; 8] = [
            [-1., -1., 0.],
            [1., -1., 0.],
            [1., 1., 0.],
            [-1., 1., 0.],
            [-1., -1., 1.],
            [1., -1., 1.],
            [1., 1., 1.],
            [-1., 1., 1.],
        ];
        const PRISM: [V3; 6] = [
            [-1., -1., 0.],
            [1., -1., 0.],
            [0., -1., 1.],
            [-1., 1., 0.],
            [1., 1., 0.],
            [0., 1., 1.],
        ];
        const PYRAMID: [V3; 5] = [
            [0., -1., 0.5],
            [-1., 1., 0.],
            [1., 1., 0.],
            [1., 1., 1.],
            [-1., 1., 1.],
        ];
        match self {
            Self::Plane => Some((&CUBE[..4], &[&[0, 1, 2, 3]])),
            Self::Box => Some((
                &CUBE,
                &[
                    &[0, 1, 2, 3],
                    &[1, 5, 6, 2],
                    &[5, 4, 7, 6],
                    &[4, 0, 3, 7],
                    &[4, 5, 1, 0],
                    &[3, 2, 6, 7],
                ],
            )),
            Self::Prism => Some((
                &PRISM,
                &[
                    &[0, 1, 4, 3],
                    &[1, 2, 5, 4],
                    &[2, 0, 3, 5],
                    &[2, 1, 0],
                    &[3, 4, 5],
                ],
            )),
            Self::Pyramid => Some((
                &PYRAMID,
                &[
                    &[0, 2, 1],
                    &[0, 3, 2],
                    &[0, 4, 3],
                    &[0, 1, 4],
                    &[1, 2, 3, 4],
                ],
            )),
            _ => None,
        }
    }
    pub fn face_count(self) -> usize {
        self.solid().map_or(6, |(_, f)| f.len())
    }
    pub fn planar_face(self, face: usize) -> bool {
        self.solid()
            .and_then(|(_, f)| f.get(face))
            .is_some_and(|ids| ids.len() == 4)
    }
    pub fn wraps(self, face: usize) -> bool {
        self.solid().is_none() && face < 4
    }
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextureOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sy: Option<f64>,
    pub pivot: Point,
    pub free: bool,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TextureSelection {
    pub layer: usize,
    pub whole: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glyph: Option<usize>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Scene {
    pub shape: Kind,
    pub depth: f64,
    pub size: Point,
    pub pose: M4,
    pub warp: M3,
    pub pivot: V3,
    #[serde(default, deserialize_with = "map")]
    pub faces: BTreeMap<String, usize>,
    #[serde(default, deserialize_with = "map")]
    pub vertices: BTreeMap<usize, V3>,
    #[serde(default, deserialize_with = "map")]
    pub mesh: BTreeMap<usize, Vec<Vec<V3>>>,
    #[serde(default, deserialize_with = "map")]
    pub offsets: BTreeMap<String, [f64; 4]>,
    #[serde(
        default,
        deserialize_with = "map",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub textures: BTreeMap<String, TextureOptions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<TextureSelection>,
    pub divisions: [usize; 2],
    pub output: String,
    #[serde(rename = "pivotMode")]
    pub pivot_mode: String,
}

impl Scene {
    pub fn new(bounds: [Point; 2]) -> Self {
        Self {
            shape: Kind::Plane,
            depth: 0.65,
            size: [1., 1.],
            pose: ID4,
            warp: ID3,
            pivot: [
                (bounds[0][0] + bounds[1][0]) / 2.,
                (bounds[0][1] + bounds[1][1]) / 2.,
                0.,
            ],
            faces: BTreeMap::new(),
            vertices: BTreeMap::new(),
            mesh: BTreeMap::new(),
            offsets: BTreeMap::new(),
            textures: BTreeMap::new(),
            selection: None,
            divisions: [3, 3],
            output: "tags".into(),
            pivot_mode: "center".into(),
        }
    }
    pub fn set_shape(&mut self, kind: Kind, bounds: [Point; 2]) {
        let w = (bounds[1][0] - bounds[0][0]).max(0.01);
        let h = (bounds[1][1] - bounds[0][1]).max(0.01);
        self.shape = kind;
        self.size = match kind {
            Kind::Sphere | Kind::Lantern | Kind::Cylinder => {
                let aspect = match kind {
                    Kind::Lantern => 1.12,
                    Kind::Cylinder => 0.72,
                    _ => 1.,
                };
                [(h / (w * aspect)).max(1.), (w * aspect / h).max(1.)]
            }
            _ => [1., 1.],
        };
        self.mesh.clear();
        self.vertices.clear();
        self.faces.clear();
    }
    pub fn face(&self, slot: usize, glyph: usize) -> usize {
        self.faces
            .get(&format!("{slot}.{glyph}"))
            .or_else(|| self.faces.get(&slot.to_string()))
            .copied()
            .unwrap_or(0)
    }
    pub fn assign_face(&mut self, slot: usize, glyph: Option<usize>, face: usize) {
        if let Some(glyph) = glyph {
            self.faces.insert(format!("{slot}.{glyph}"), face);
        } else {
            let prefix = format!("{slot}.");
            self.faces.retain(|key, _| !key.starts_with(&prefix));
            self.faces.insert(slot.to_string(), face);
        }
    }
    pub fn turn(&mut self, axis: usize, theta: f64) {
        let (sn, c) = theta.sin_cos();
        let (a, b) = ((axis + 1) % 3, (axis + 2) % 3);
        let mut t = ID4;
        t[a][a] = c;
        t[b][b] = c;
        t[a][b] = -sn;
        t[b][a] = sn;
        for i in 0..3 {
            t[i][3] = self.pivot[i] - (0..3).map(|j| t[i][j] * self.pivot[j]).sum::<f64>();
        }
        self.pose = std::array::from_fn(|i| {
            std::array::from_fn(|j| (0..4).map(|k| t[i][k] * self.pose[k][j]).sum())
        });
    }
}

pub struct Surface<'a> {
    pub state: &'a Scene,
    pub(super) center: Point,
    pub size: Point,
    pub(super) focal: f64,
    pub(super) depth: f64,
}

impl<'a> Surface<'a> {
    pub fn new(bounds: [Point; 2], state: &'a Scene) -> Result<Self, String> {
        let [lo, hi] = bounds;
        let center = std::array::from_fn(|i| (lo[i] + hi[i]) / 2.);
        let size: Point = std::array::from_fn(|i| (hi[i] - lo[i]).max(0.01) * state.size[i]);
        if !size.iter().all(|v| v.is_finite() && *v > 0.) || !state.depth.is_finite() {
            return Err("Invalid solid dimensions.".into());
        }
        for (key, options) in &state.textures {
            if options
                .sy
                .is_some_and(|v| !v.is_finite() || v <= 0. || !state.offsets.contains_key(key))
                || !options.pivot.iter().all(|v| v.is_finite())
            {
                return Err("Invalid texture transform.".into());
            }
        }
        for g in state.mesh.values() {
            let cols = g.first().map_or(0, Vec::len);
            if !(2..=64).contains(&g.len())
                || !(2..=64).contains(&cols)
                || !g.iter().all(|r| r.len() == cols)
            {
                return Err("Invalid face mesh.".into());
            }
        }
        let extent = size[0].max(size[1]);
        Ok(Self {
            state,
            center,
            size,
            focal: 300_f64.max(extent * 2.5),
            depth: extent * state.depth,
        })
    }
    pub fn uv(&self, p: Point) -> Point {
        std::array::from_fn(|i| (p[i] - self.center[i]) / self.size[i] + 0.5)
    }
    pub fn xyz(&self, [u, v]: Point, face: usize) -> Result<V3, String> {
        let state = self.state;
        if face >= state.shape.face_count() {
            return Err("Invalid solid face.".into());
        }
        let mut p = if let Some((base, faces)) = state.shape.solid() {
            let ids = faces[face];
            let corner = |idx: usize| {
                let i = ids[idx];
                let d = state.vertices.get(&i).copied().unwrap_or([0.; 3]);
                [
                    self.center[0] + base[i][0] * self.size[0] / 2. + d[0],
                    self.center[1] + base[i][1] * self.size[1] / 2. + d[1],
                    base[i][2] * self.depth + d[2],
                ]
            };
            let q = if ids.len() == 3 {
                [corner(0), corner(0), corner(1), corner(2)]
            } else {
                [corner(0), corner(1), corner(2), corner(3)]
            };
            std::array::from_fn(|i| {
                (1. - u) * ((1. - v) * q[0][i] + v * q[3][i])
                    + u * ((1. - v) * q[1][i] + v * q[2][i])
            })
        } else if face >= 4 {
            let (a, b) = (2. * u - 1., 2. * v - 1.);
            let dx = a * (1. - b * b / 2.).max(0.).sqrt();
            let dz = b * (1. - a * a / 2.).max(0.).sqrt() * if face == 5 { 1. } else { -1. };
            let radius = match state.shape {
                Kind::Sphere => (PI * 0.39).cos(),
                Kind::Lantern => 0.22_f64.sqrt(),
                _ => 1.,
            };
            let y = if state.shape == Kind::Sphere {
                (1. - radius * radius * (dx * dx + dz * dz)).max(0.).sqrt() / (PI * 0.39).sin()
            } else {
                1.
            };
            [
                self.center[0] + self.size[0] / 2. * radius * dx / FRAC_PI_4.sin(),
                self.center[1] + self.size[1] / 2. * y * if face == 5 { 1. } else { -1. },
                self.depth * 0.5 * (1. + radius * dz),
            ]
        } else {
            let theta = (u - 0.5 + face as f64) * FRAC_PI_2;
            let (r, y) = match state.shape {
                Kind::Sphere => {
                    let lat = (v - 0.5) * PI * 0.78;
                    (lat.cos(), lat.sin() / (PI * 0.39).sin())
                }
                Kind::Lantern => {
                    let y = 2. * v - 1.;
                    ((1. - 0.78 * y * y).max(0.015).sqrt(), y)
                }
                _ => (1., 2. * v - 1.),
            };
            [
                self.center[0] + self.size[0] / 2. * r * theta.sin() / FRAC_PI_4.sin(),
                self.center[1] + self.size[1] / 2. * y,
                self.depth * 0.5 * (1. - r * theta.cos()),
            ]
        };
        if let Some(grid) = state.mesh.get(&face) {
            let weights = |value: f64, count: usize| {
                let mut w = crate::mesh::Grid::weights(value, count);
                let t = value.clamp(0., 1.) * (count - 1) as f64;
                let s = t - (t.floor() as usize).min(count - 2) as f64;
                w[3].1 += 0.5 * s.powi(3) * (s - 1.);
                w
            };
            for (x, wx) in weights(u, grid[0].len()) {
                for (y, wy) in weights(v, grid.len()) {
                    for k in 0..3 {
                        p[k] += wx * wy * grid[y][x][k];
                    }
                }
            }
        }
        Ok(p)
    }
    pub fn screen(&self, p: V3) -> Result<Point, String> {
        self.camera(self.world(p))
    }
    pub fn world(&self, p: V3) -> V3 {
        std::array::from_fn(|i| {
            self.state.pose[i][3] + (0..3).map(|j| self.state.pose[i][j] * p[j]).sum::<f64>()
        })
    }
    pub fn camera(&self, world: V3) -> Result<Point, String> {
        let den = self.focal + world[2];
        if den <= self.focal * 0.02 {
            return Err("The surface crosses the camera.".into());
        }
        let xy: Point = std::array::from_fn(|i| {
            self.center[i] + (world[i] - self.center[i]) * self.focal / den
        });
        let a = self.state.warp.map(|r| r[0] * xy[0] + r[1] * xy[1] + r[2]);
        let result = [a[0] / a[2], a[1] / a[2]];
        if result.iter().all(|v| v.is_finite() && v.abs() < 1e8) {
            Ok(result)
        } else {
            Err("The solid crosses the horizon.".into())
        }
    }
    pub fn map(&self, mut uv: Point, mut face: usize) -> Result<Point, String> {
        if self.state.shape.solid().is_none() && face < 4 && (uv[0] < 0. || uv[0] > 1.) {
            let side = uv[0].floor();
            uv[0] -= side;
            face = (face as i64 + side as i64).rem_euclid(4) as usize;
        }
        self.screen(self.xyz(uv, face)?)
    }
    pub fn visible(&self, face: usize) -> Result<Vec<Vec<Point>>, String> {
        let n = if self.state.shape.solid().is_some() && self.state.mesh.is_empty() {
            1
        } else {
            12
        };
        let mut cells = Vec::new();
        for y in 0..n {
            for x in 0..n {
                let uv = crate::mesh::UNIT
                    .map(|[u, v]| [(x as f64 + u) / n as f64, (y as f64 + v) / n as f64]);
                let p = uv
                    .map(|q| self.map(q, face))
                    .into_iter()
                    .collect::<Result<Vec<_>, _>>()?;
                let area = (0..4)
                    .map(|i| p[i][0] * p[(i + 1) % 4][1] - p[i][1] * p[(i + 1) % 4][0])
                    .sum::<f64>();
                if area > 1e-7 {
                    cells.push(uv.to_vec());
                }
            }
        }
        if cells.len() == n * n {
            Ok(vec![crate::mesh::UNIT.to_vec()])
        } else {
            Ok(cells)
        }
    }
    pub fn project_path(&self, uv: &[Point], face: usize) -> Result<Vec<Point>, String> {
        let mut result = Vec::new();
        for (i, &a) in uv.iter().enumerate() {
            let b = uv[(i + 1) % uv.len()];
            let steps = ((a[0] - b[0]).hypot(a[1] - b[1]) / 0.02).ceil().max(1.) as usize;
            if steps > 300000usize.saturating_sub(result.len()) {
                return Err("The texture is too large.".into());
            }
            for j in 0..steps {
                let t = j as f64 / steps as f64;
                result.push(self.map(std::array::from_fn(|k| a[k] + (b[k] - a[k]) * t), face)?);
            }
        }
        Ok(result)
    }
}
