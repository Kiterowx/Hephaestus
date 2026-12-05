use super::*;

fn winding(path: &[Point], [x, y]: Point) -> i32 {
    let Some(&last) = path.last() else {
        return 0;
    };
    let mut a = last;
    let mut count = 0;
    for &b in path {
        let side = (b[0] - a[0]) * (y - a[1]) - (x - a[0]) * (b[1] - a[1]);
        if a[1] <= y && b[1] > y && side > 0. {
            count += 1;
        } else if a[1] > y && b[1] <= y && side < 0. {
            count -= 1;
        }
        a = b;
    }
    count
}

impl NumberEditor for View {
    fn numbers(&mut self) -> &mut NumberState {
        &mut self.numbers
    }

    fn change_number(
        &mut self,
        label: &'static str,
        value: f64,
        _: bool,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match label {
            "Layer" => {
                self.layer = (value.round() as usize)
                    .saturating_sub(1)
                    .min(self.request.layers.len() - 1);
                self.whole_sign = false;
                self.letter = None;
            }
            "Glyph" => {
                self.whole_sign = false;
                self.letter = (value.round() as usize)
                    .checked_sub(1)
                    .filter(|&index| index < self.request.layers[self.layer].glyphs.len());
            }
            "X %" | "Y %" => self.scale_content(usize::from(label == "Y %"), value),
            "Depth" => {
                if let Some(s) = &mut self.solid {
                    s.depth = value;
                }
            }
            "Focal length" => {
                if let Some(mut pose) = self.pose.clone() {
                    pose.focal = value;
                    self.set_pose(pose);
                }
            }
            "Bend angle" => {
                if let Some(form) = &mut self.grid.form {
                    form.degrees = value;
                }
            }
            _ => return,
        }
        cx.notify();
    }
}

impl View {
    pub(super) fn local_point(&self, pos: ScreenPoint) -> Point {
        let (o, scale) = fit(self.bounds.get(), self.resolution, self.navigation);
        [
            f32::from(pos.x - o.x) as f64 / scale,
            f32::from(pos.y - o.y) as f64 / scale,
        ]
    }

    pub(super) fn glyph_at(&mut self, p: Point) -> Option<(usize, usize)> {
        self.update_ink();
        let surface = Surface::new(self.source, self.target, &self.grid).ok()?;
        let mut prior_layer = None;
        let mut visible = true;
        for glyph in self.ink.iter().rev() {
            if prior_layer != Some(glyph.layer) {
                let clip = &self.clips[glyph.layer];
                visible = clip.shape.as_ref().is_none_or(|shape| {
                    if self.solid.is_some() && clip.linked {
                        return true;
                    }
                    clip.visible(&surface).is_ok_and(|paths| {
                        (paths.iter().map(|path| winding(path, p)).sum::<i32>() != 0)
                            != shape.inverse
                    })
                });
                prior_layer = Some(glyph.layer);
            }
            if visible
                && glyph
                    .contours
                    .iter()
                    .filter_map(|path| surface.contour(path).ok())
                    .map(|path| winding(&path, p))
                    .sum::<i32>()
                    != 0
            {
                return Some((glyph.layer, glyph.glyph));
            }
        }
        None
    }

    pub(super) fn use_control(&mut self, control: Control) {
        if self.solid.is_none() {
            let mut scene = self.request.basis.get().unwrap().scene();
            if control == Control::Texture {
                scene.output = "tags".into();
                self.whole_sign = true;
                self.letter = None;
            }
            self.solid = Some(scene);
        }
        self.tool = Tool::Solid;
        self.control = if control == Control::Vertex
            && self
                .solid
                .as_ref()
                .is_some_and(|s| s.shape.solid().is_none())
        {
            Control::Mesh
        } else {
            control
        };
        self.dragging = None;
    }

    pub(super) fn shortcut(&mut self, key: &str) -> bool {
        match key {
            "q" => {
                self.tool = Tool::Corners;
                self.vanishing = None;
            }
            "w" if self.solid.is_none() => self.tool = Tool::Mesh,
            "w" => self.use_control(Control::Mesh),
            "e" => self.use_control(Control::Vertex),
            "r" => self.use_control(Control::Rotate),
            "s" => self.use_control(Control::Scale),
            "t" => self.use_control(Control::Texture),
            "p" => self.use_control(Control::Pivot),
            _ => return false,
        }
        self.dragging = None;
        true
    }

    pub(super) fn begin_corners(&mut self, p: Point, shift: bool, hit: Option<usize>) {
        self.corner_start = Some((p, self.target));
        self.dragging = if shift {
            Some(9)
        } else {
            hit.or_else(|| (winding(&self.target, p) != 0).then_some(8))
        };
    }

    pub(super) fn move_corners(&mut self, handle: usize, p: Point) {
        let Some((start, mut q)) = self.corner_start else {
            return;
        };
        let delta = [p[0] - start[0], p[1] - start[1]];
        if handle == 9 {
            let (_, scale) = fit(self.bounds.get(), self.resolution, self.navigation);
            if delta[0].abs().min(delta[1].abs()) * scale < 4. {
                return;
            }
            q = UNIT.map(|uv| std::array::from_fn(|i| start[i].min(p[i]) + uv[i] * delta[i].abs()));
        } else {
            for (i, corner) in q.iter_mut().enumerate() {
                if i == handle
                    || handle == 8
                    || (handle >= 4 && (i == handle - 4 || i == (handle - 3) % 4))
                {
                    corner[0] += delta[0];
                    corner[1] += delta[1];
                }
            }
        }
        if Projection::new(self.source, q).is_ok() {
            self.target = q;
            self.pose = None;
        }
    }

    pub(super) fn rings(&self) -> Vec<Vec<Point>> {
        if self.control != Control::Rotate || self.tool != Tool::Solid {
            return Vec::new();
        }
        let Some(p) = self.solid_handles().ok().and_then(|v| v.first().copied()) else {
            return Vec::new();
        };
        let (_, scale) = fit(self.bounds.get(), self.resolution, self.navigation);
        let radius = 58. / scale.max(0.01);
        [[0.32, 1.], [1., 0.32], [1., 1.]]
            .map(|axes| {
                (0..=64)
                    .map(|i| {
                        let angle = f64::from(i) * std::f64::consts::TAU / 64.;
                        [
                            p[0] + radius * axes[0] * angle.cos(),
                            p[1] + radius * axes[1] * angle.sin(),
                        ]
                    })
                    .collect()
            })
            .into()
    }

    pub(super) fn ring_at(&self, p: Point) -> usize {
        let (_, scale) = fit(self.bounds.get(), self.resolution, self.navigation);
        self.rings()
            .iter()
            .enumerate()
            .map(|(i, points)| {
                (
                    i,
                    points
                        .iter()
                        .map(|v| (v[0] - p[0]).hypot(v[1] - p[1]) * scale)
                        .fold(f64::INFINITY, f64::min),
                )
            })
            .filter(|(_, distance)| *distance < 9.)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(3, |(i, _)| i)
    }

    pub(super) fn turn_or_scale(&mut self, handle: usize, p: Point, scale: f64) {
        let Some((start, mut scene)) = self.solid_start.clone() else {
            return;
        };
        let Ok(s) =
            super::super::solid::Surface::new(self.request.basis.get().unwrap().bounds, &scene)
        else {
            return;
        };
        let Ok(pivot) = s
            .camera(scene.pivot)
            .and_then(|q| Surface::new(self.source, self.target, &self.grid)?.point(q))
        else {
            return;
        };
        let a = [start[0] - pivot[0], start[1] - pivot[1]];
        let b = [p[0] - pivot[0], p[1] - pivot[1]];
        if self.control == Control::Scale {
            scene.scale_object(
                (b[0].hypot(b[1]) / a[0].hypot(a[1]).max(1. / scale)).clamp(0.025, 40.),
            );
        } else {
            let dx = (p[0] - start[0]) * scale / 160.;
            let dy = (p[1] - start[1]) * scale / 160.;
            match handle {
                0 => scene.turn(0, -dy),
                1 => scene.turn(1, dx),
                2 => scene.turn(2, b[1].atan2(b[0]) - a[1].atan2(a[0])),
                _ => {
                    scene.turn(0, -dy);
                    scene.turn(1, dx);
                }
            }
        }
        self.solid = Some(scene);
    }
}
