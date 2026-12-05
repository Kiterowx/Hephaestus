use crate::{
    Point, Projection, Quad, Request,
    clip::Clip,
    mesh::UNIT,
    solid::{Kind, Scene, Surface},
};
use i_overlay::{
    core::{fill_rule::FillRule, overlay_rule::OverlayRule},
    float::single::SingleFloatOverlay,
};
use std::collections::BTreeMap;

pub type Paths = Vec<Vec<Point>>;
pub type Artwork = Vec<Vec<Paths>>;
fn center(quad: Quad) -> Point {
    std::array::from_fn(|i| quad.iter().map(|p| p[i]).sum::<f64>() * 0.25)
}
fn extent() -> [Point; 2] {
    [[f64::INFINITY; 2], [f64::NEG_INFINITY; 2]]
}
fn grow(bounds: &mut [Point; 2], p: Point) {
    for i in 0..2 {
        bounds[0][i] = bounds[0][i].min(p[i]);
        bounds[1][i] = bounds[1][i].max(p[i]);
    }
}
fn intersect(a: Paths, b: &Paths, inverse: bool) -> Paths {
    a.overlay(
        b,
        if inverse {
            OverlayRule::Difference
        } else {
            OverlayRule::Intersect
        },
        FillRule::NonZero,
    )
    .into_iter()
    .flatten()
    .collect()
}

fn domain(
    s: &Surface<'_>,
    face: usize,
    paths: &Paths,
    cache: &mut BTreeMap<usize, Paths>,
) -> Result<Paths, String> {
    let wrap = s.state.shape.wraps(face);
    let lo = paths
        .iter()
        .flatten()
        .map(|p| p[0])
        .fold(f64::INFINITY, f64::min);
    let hi = paths
        .iter()
        .flatten()
        .map(|p| p[0])
        .fold(f64::NEG_INFINITY, f64::max);
    let (start, end) = if wrap {
        (lo.floor() as i64, hi.floor() as i64)
    } else {
        (0, 0)
    };
    if end.saturating_sub(start) > 8 {
        return Err("The texture spans too many faces.".into());
    }
    let mut domain = Vec::new();
    for sector in start..=end {
        let f = if wrap {
            (face as i64 + sector).rem_euclid(4) as usize
        } else {
            face
        };
        if !cache.contains_key(&f) {
            cache.insert(f, s.visible(f)?);
        }
        for poly in &cache[&f] {
            domain.push(poly.iter().map(|p| [p[0] + sector as f64, p[1]]).collect());
        }
    }
    Ok(domain)
}

pub struct Basis {
    script_to_world: Projection,
    world_to_script: Projection,
    pub bounds: [Point; 2],
    origins: BTreeMap<String, Point>,
    anchors: [Point; 2],
}
impl Basis {
    pub fn new(req: &Request) -> Result<Self, String> {
        let q = req.layers[0].quad;
        let origin = center(q);
        let lengths: [f64; 4] = std::array::from_fn(|i| {
            (q[i][0] - q[(i + 1) % 4][0]).hypot(q[i][1] - q[(i + 1) % 4][1])
        });
        let wh = [
            (lengths[0] + lengths[2]) / 2.,
            (lengths[1] + lengths[3]) / 2.,
        ];
        let (rect, q) = if !req.layers[0].outline_only && wh.iter().all(|v| *v > 1.) {
            (
                UNIT.map(|p| std::array::from_fn(|i| origin[i] + (p[i] - 0.5) * wh[i])),
                q,
            )
        } else {
            (UNIT, UNIT)
        };
        let script_to_world = Projection::new(q, rect)?;
        let mut bounds = extent();
        let mut groups = BTreeMap::new();
        let mut origins = BTreeMap::new();
        for layer in &req.layers {
            for (i, glyph) in layer.glyphs.iter().enumerate() {
                let q = glyph
                    .quad
                    .map(|p| script_to_world.point(p))
                    .into_iter()
                    .collect::<Result<Vec<_>, _>>()?;
                if !layer.drawing {
                    for &p in &q {
                        grow(&mut bounds, p);
                    }
                }
                let g = groups.entry(layer.slot.to_string()).or_insert_with(extent);
                for p in glyph.surface_contours.iter().flatten().flatten() {
                    let p = script_to_world.point(*p)?;
                    grow(&mut bounds, p);
                    grow(g, p);
                }
                origins
                    .entry(format!("{}.{}", layer.slot, i))
                    .or_insert(center(q.try_into().unwrap()));
            }
        }
        if !bounds[0][0].is_finite() {
            bounds = [req.source[0], req.source[2]];
        }
        for i in 0..2 {
            bounds[1][i] = bounds[1][i].max(bounds[0][i] + 1.);
        }
        for (key, b) in groups {
            origins.insert(key, std::array::from_fn(|i| (b[0][i] + b[1][i]) * 0.5));
        }
        origins.insert(
            "all".into(),
            std::array::from_fn(|i| (bounds[0][i] + bounds[1][i]) * 0.5),
        );
        let first = req.layers[0]
            .anchor
            .unwrap_or_else(|| center(req.layers[0].quad));
        let mut anchors = extent();
        for l in &req.layers {
            grow(&mut anchors, l.anchor.unwrap_or_else(|| center(l.quad)));
        }
        let mid = std::array::from_fn(|i| (anchors[0][i] + anchors[1][i]) / 2.);
        let anchors = [script_to_world.point(first)?, script_to_world.point(mid)?];
        Ok(Self {
            anchors,
            script_to_world,
            world_to_script: Projection::new(rect, q)?,
            bounds,
            origins,
        })
    }
    pub fn scene(&self) -> Scene {
        let mut s = Scene::new(self.bounds);
        s.output = "vectors".into();
        s.warp = self.world_to_script.matrix();
        s
    }
    fn texture(&self, s: &Surface<'_>, mut q: Point, keys: &[String]) -> Point {
        for key in keys {
            if s.state.offsets.contains_key(key)
                && let Some(o) = self.origins.get(key)
            {
                let t = s.state.transform(key);
                let p = t.apply([q[0] - o[0], q[1] - o[1]]);
                q = [o[0] + p[0], o[1] + p[1]];
            }
        }
        q
    }
    fn uv(&self, s: &Surface<'_>, p: Point, keys: &[String; 3]) -> Result<Point, String> {
        Ok(s.uv(self.texture(s, self.script_to_world.point(p)?, keys)))
    }
    fn content_anchor(&self, s: &Surface<'_>, key: &str) -> Result<Point, String> {
        let o = self
            .origins
            .get(key)
            .ok_or("The selection has no outlines.")?;
        let t = s.state.transform(key);
        let a = t.apply(t.pivot);
        Ok(self.texture(s, [o[0] + a[0], o[1] + a[1]], &Scene::parent_keys(key)))
    }
    pub fn texture_pivot(&self, s: &Surface<'_>, key: &str, face: usize) -> Result<Point, String> {
        s.map(s.uv(self.content_anchor(s, key)?), face)
    }
    pub fn move_texture_pivot(
        &self,
        scene: &mut Scene,
        key: &str,
        face: usize,
        p: Point,
    ) -> Result<(), String> {
        let s = Surface::new(self.bounds, scene)?;
        let uv = s.texture_uv(p, face)?;
        let old = s.uv(self.content_anchor(&s, key)?);
        let delta =
            scene.local_delta(key, std::array::from_fn(|i| (uv[i] - old[i]) * s.size[i]))?;
        let t = scene.transform(key);
        let anchor = t.apply(t.pivot);
        let pivot = t
            .with_pivot([anchor[0] + delta[0], anchor[1] + delta[1]])?
            .pivot;
        scene.textures.entry(key.into()).or_default().pivot = pivot;
        Ok(())
    }
    pub fn set_pivot(&self, scene: &mut Scene, slot: usize, first: bool) -> Result<(), String> {
        let s = Surface::new(self.bounds, scene)?;
        let p = self.anchors[if first { 0 } else { 1 }];
        scene.pivot = s.world(s.xyz(s.uv(p), scene.face(slot, usize::MAX))?);
        scene.pivot_mode = if first { "first" } else { "center" }.into();
        Ok(())
    }
    pub fn selection_boxes(
        &self,
        scene: &Scene,
        layer: &crate::Layer,
        glyph: Option<usize>,
    ) -> Result<Vec<Vec<Point>>, String> {
        let surface = Surface::new(self.bounds, scene)?;
        let mut result = Vec::new();
        let count = layer.glyphs.len();
        let step = count.div_ceil(64).max(1);
        for i in (glyph.unwrap_or(0)..glyph.map_or(count, |i| (i + 1).min(count))).step_by(step) {
            let keys = [
                format!("{}.{i}", layer.slot),
                layer.slot.to_string(),
                "all".into(),
            ];
            let mut outline = Vec::with_capacity(5);
            for p in layer.glyphs[i].quad {
                outline.push(surface.map(self.uv(&surface, p, &keys)?, scene.face(layer.slot, i))?);
            }
            outline.push(outline[0]);
            result.push(outline);
        }
        Ok(result)
    }
    pub fn fit_texture(&self, scene: &mut Scene, req: &Request, key: &str) -> Result<(), String> {
        let s = Surface::new(self.bounds, scene)?;
        let mut bounds = extent();
        for l in &req.layers {
            for (j, g) in l.glyphs.iter().enumerate() {
                let keys = [format!("{}.{j}", l.slot), l.slot.to_string(), "all".into()];
                if !keys.iter().any(|k| k == key) {
                    continue;
                }
                for &p in g.surface_contours.iter().flatten().flatten() {
                    grow(&mut bounds, self.uv(&s, p, &keys)?);
                }
            }
        }
        let [a, b] = bounds;
        if !a[0].is_finite() {
            return Err("The selection has no outlines.".into());
        }
        let ratio = 0.88 / (b[0] - a[0]).max(b[1] - a[1]).max(0.001);
        let center: Point =
            std::array::from_fn(|i| s.center[i] + ((a[i] + b[i]) / 2. - 0.5) * s.size[i]);
        let pos = self
            .origins
            .get(key)
            .ok_or("Could not find the texture origin.")?;
        let old = scene.transform(key);
        let parents = Scene::parent_keys(key);
        let origin = self.texture(&s, [pos[0] + old.shift[0], pos[1] + old.shift[1]], &parents);
        let shift = scene.local_delta(
            key,
            std::array::from_fn(|i| {
                s.center[i] - center[i] + (ratio - 1.) * (origin[i] - center[i])
            }),
        )?;
        let mut fitted = old.adjusted(old.scale.map(|v| v * ratio), old.angle)?;
        fitted.shift = [old.shift[0] + shift[0], old.shift[1] + shift[1]];
        scene.store_transform(key, fitted);
        Ok(())
    }
    pub fn tags(
        &self,
        req: &Request,
        k: usize,
        s: &Surface<'_>,
        clip: &Clip,
        outer: &crate::mesh::Surface<'_>,
        origin: Point,
        art: &[Paths],
    ) -> Result<Vec<serde_json::Value>, String> {
        let layer = &req.layers[k];
        let mut output = Vec::new();
        let mut cache = BTreeMap::new();
        let prefix = format!("{}.", layer.slot);
        let whole = !layer.outline_only
            && !s
                .state
                .faces
                .keys()
                .chain(s.state.offsets.keys())
                .any(|k| k.starts_with(&prefix))
            && s.state.mesh.is_empty();
        for (j, g) in layer.glyphs.iter().enumerate() {
            let face = s.state.face(layer.slot, j);
            let keys = [
                format!("{}.{}", layer.slot, j),
                layer.slot.to_string(),
                "all".into(),
            ];
            let uv = |p| self.uv(s, p, &keys);
            let screen = |p| s.map(p, face).and_then(|p| outer.point(p));
            let project = |p| uv(p).and_then(screen);
            let quad = |q: Quad| -> Result<Quad, String> {
                Ok([
                    project(q[0])?,
                    project(q[1])?,
                    project(q[2])?,
                    project(q[3])?,
                ])
            };
            let mask = |screen_coords: &[Point],
                        cache: &mut BTreeMap<usize, Paths>|
             -> Result<Option<(String, bool, bool)>, String> {
                let mut bound = extent();
                for &p in screen_coords {
                    grow(&mut bound, uv(p)?);
                }
                let [a, b] = bound;
                let box_path = vec![vec![a, [b[0], a[1]], b, [a[0], b[1]]]];
                let m = [b[0] - a[0], b[1] - a[1]];
                let (a, b) = ([a[0] - m[0], a[1] - m[1]], [b[0] + m[0], b[1] + m[1]]);
                let padded = vec![vec![a, [b[0], a[1]], b, [a[0], b[1]]]];
                let mut region = None;
                if s.state.shape != Kind::Plane {
                    let d = domain(s, face, &box_path, cache)?;
                    if (clip.linked && clip.shape.is_some()) || !intersect(box_path.clone(), &d, true).is_empty() {
                        region = Some(d);
                    }
                }
                let mut inverse = false;
                let mut original = false;
                let mut projected = if let Some(shape) = clip.shape.as_ref().filter(|_| clip.linked)
                {
                    let mut paths = shape.contours()?;
                    for p in paths.iter_mut().flatten() {
                        *p = uv(*p)?;
                    }
                    if region.is_none() && paths.iter().flatten().all(|p|
                        a[0] <= p[0] && p[0] <= b[0] && a[1] <= p[1] && p[1] <= b[1])
                    {
                        inverse = shape.inverse;
                        Some(paths)
                    } else {
                        Some(intersect(region.take().unwrap_or(padded), &paths, shape.inverse))
                    }
                } else {
                    region
                };
                if let Some(paths) = &mut projected {
                    for path in paths {
                        *path = s.project_path(path, face)?;
                        for p in path {
                            *p = outer.point(*p)?;
                        }
                    }
                }
                if let Some(shape) = clip.shape.as_ref().filter(|_| !clip.linked) {
                    let screen = shape.contours()?;
                    if let Some(paths) = projected.take() {
                        projected = Some(intersect(paths, &screen, shape.inverse));
                    } else {
                        projected = Some(screen);
                        inverse = shape.inverse;
                        original = clip.shape == layer.clip;
                    }
                }
                Ok(projected
                    .map(|p| crate::path::encode(&p, 8.))
                    .filter(|p| !p.is_empty() || !inverse)
                    .map(|p| (p, inverse, original)))
            };
            if j == 0
                && whole
                && s.state.shape.planar_face(face)
                && art.iter().any(|p| !p.is_empty())
            {
                if let Ok(q) = quad(layer.quad) {
                    if let (Ok(src), Ok(dst)) =
                        (Projection::new(UNIT, layer.quad), Projection::new(UNIT, q))
                    {
                        let exact = UNIT
                            .iter()
                            .map(|p| [p[0] * 0.5 + 0.25, p[1] * 0.5 + 0.25])
                            .all(|p| {
                                src.point(p)
                                    .and_then(project)
                                    .and_then(|t| {
                                        dst.point(p).map(|q| {
                                            (q[0] - t[0]).abs().max((q[1] - t[1]).abs()) < 0.005
                                        })
                                    })
                                    .unwrap_or(false)
                            });
                        let area = (0..4)
                            .map(|i| q[i][0] * q[(i + 1) % 4][1] - q[i][1] * q[(i + 1) % 4][0])
                            .sum::<f64>();
                        if exact && area > 0. {
                            let mut piece = serde_json::json!({"whole":true,"quad":q,"org":origin,"tags":crate::tags::encode(q,layer.width,layer.height,layer.align,req.scale,origin)?});
                            if let Some((p, inverse, original)) = mask(&layer.quad, &mut cache)? {
                                if original {
                                    piece["original_clip"] = true.into();
                                }
                                piece["clip"] = p.into();
                                piece["inverse"] = inverse.into();
                            }
                            return Ok(vec![piece]);
                        }
                    }
                }
            }
            if art[j].is_empty() {
                output.push(serde_json::json!({"glyph":j+1,"hidden":true}));
                continue;
            }
            let unit = Projection::new(g.quad, UNIT)?;
            let points: Vec<_> = g.contours()?.into_iter().flatten().collect();
            let source = points
                .iter()
                .map(|&p| unit.point(p))
                .collect::<Result<Vec<_>, _>>()?;
            let target = points
                .iter()
                .map(|&p| project(p))
                .collect::<Result<Vec<_>, _>>()?;
            let q = crate::fit::glyph(&source, &target, quad(g.quad)?)?;
            let mut piece = serde_json::json!({"glyph":j+1,"quad":q,"org":origin,"tags":crate::tags::encode(q,g.width,g.height,7,req.scale,origin)?});
            if let Some((p, inverse, original)) = mask(&points, &mut cache)? {
                if original {
                    piece["original_clip"] = true.into();
                }
                piece["clip"] = p.into();
                piece["inverse"] = inverse.into();
            }
            output.push(piece);
        }
        Ok(output)
    }
    pub fn artwork(
        &self,
        req: &Request,
        scene: Option<&Scene>,
        clips: &[Clip],
    ) -> Result<Artwork, String> {
        let surface = scene.map(|s| Surface::new(self.bounds, s)).transpose()?;
        let mut output = Vec::new();
        let mut visibility = BTreeMap::new();
        for (k, layer) in req.layers.iter().enumerate() {
            let mut glyphs = Vec::new();
            for (j, g) in layer.glyphs.iter().enumerate() {
                let mut paths = g.contours()?;
                if let Some(s) = &surface {
                    let clip = &clips[k];
                    if let Some(shape) = clip.shape.as_ref().filter(|_| clip.linked) {
                        paths = intersect(paths, &shape.contours()?, shape.inverse);
                    }
                    let keys = [
                        format!("{}.{}", layer.slot, j),
                        layer.slot.to_string(),
                        "all".into(),
                    ];
                    for p in paths.iter_mut().flatten() {
                        *p = self.uv(s, *p, &keys)?;
                    }
                    let face = s.state.face(layer.slot, j);
                    if s.state.shape != Kind::Plane && !paths.is_empty() {
                        let domain = domain(s, face, &paths, &mut visibility)?;
                        paths = if domain.is_empty() {
                            Vec::new()
                        } else {
                            intersect(paths, &domain, false)
                        };
                    }
                    paths = paths
                        .iter()
                        .map(|p| s.project_path(p, face))
                        .collect::<Result<_, _>>()?;
                }
                glyphs.push(paths);
            }
            output.push(glyphs);
        }
        Ok(output)
    }
}
