use super::*;
use crate::{controls::Control, solid::Surface as Solid};

impl View {
    pub(super) fn face_key(&self) -> String {
        let slot = self.request.layers[self.layer].slot;
        self.letter
            .map(|i| format!("{slot}.{i}"))
            .unwrap_or_else(|| slot.to_string())
    }
    pub(super) fn face(&self, s: &Scene) -> usize {
        s.face(
            self.request.layers[self.layer].slot,
            self.letter.unwrap_or(usize::MAX),
        )
    }
    pub(super) fn solid_handles(&self) -> Result<Vec<Point>, String> {
        let Some(scene) = &self.solid else {
            return Ok(vec![]);
        };
        let solid = Solid::new(self.request.basis.get().unwrap().bounds, scene)?;
        let surface = Surface::new(self.source, self.target, &self.grid)?;
        if self.control == Control::Texture {
            let p = self.request.basis.get().unwrap().texture_pivot(
                &solid,
                &self.texture_key(),
                self.face(scene),
            )?;
            return Ok(vec![surface.point(p)?]);
        }
        solid
            .controls(self.control, self.face(scene))?
            .into_iter()
            .map(|p| {
                if matches!(
                    self.control,
                    Control::Pivot | Control::Rotate | Control::Scale
                ) {
                    solid.camera(p)
                } else {
                    solid.screen(p)
                }
                .and_then(|q| surface.point(q))
            })
            .collect()
    }
    pub(super) fn wire(&self) -> Result<Vec<Vec<Point>>, String> {
        let Some(scene) = &self.solid else {
            return Ok(vec![]);
        };
        let solid = Solid::new(self.request.basis.get().unwrap().bounds, scene)?;
        let surface = Surface::new(self.source, self.target, &self.grid)?;
        let mut lines = Vec::new();
        for face in 0..scene.shape.face_count() {
            let dims = if self.control == Control::Mesh && face == self.face(scene) {
                solid.divisions(face)
            } else {
                [2, 2]
            };
            for (axis, count) in dims.into_iter().enumerate() {
                for i in 0..count {
                    let fixed = i as f64 / (count - 1) as f64;
                    let line = (0..=20)
                        .map(|j| {
                            let t = j as f64 / 20.;
                            let uv = if axis == 0 { [t, fixed] } else { [fixed, t] };
                            solid.map(uv, face).and_then(|p| surface.point(p))
                        })
                        .collect::<Result<_, _>>()?;
                    lines.push(line);
                }
            }
        }
        Ok(lines)
    }
    pub(super) fn solid_drag(&mut self, index: usize, position: Point, alt: bool) {
        let Some((start, mut state)) = self.solid_start.clone() else {
            return;
        };
        let result = (|| {
            let surface = Surface::new(self.source, self.target, &self.grid)?;
            let key = if self.whole_sign && self.control == Control::Texture {
                "all".into()
            } else {
                self.face_key()
            };
            let face = self.face(&state);
            if self.control == Control::Texture && index == 0 {
                return self.request.basis.get().unwrap().move_texture_pivot(
                    &mut state,
                    &key,
                    face,
                    surface.original(position)?,
                );
            }
            state.drag(
                self.request.basis.get().unwrap().bounds,
                self.control,
                face,
                index,
                &key,
                surface.original(start)?,
                surface.original(position)?,
                self.depth_control || alt,
            )?;
            Ok::<(), String>(())
        })();
        if result.is_ok() {
            self.solid = Some(state);
        }
        self.message = result.err();
    }
    fn texture_key(&self) -> String {
        if self.whole_sign {
            "all".into()
        } else {
            self.face_key()
        }
    }
    pub(super) fn scale_content(&mut self, axis: usize, percent: f64) {
        let key = self.texture_key();
        if let Some(s) = &mut self.solid {
            let t = s.transform(&key);
            let mut scale = t.scale;
            scale[axis] = percent / 100.;
            if !s.free_scale(&key) {
                scale[1 - axis] = scale[axis] * (t.scale[1 - axis] / t.scale[axis]);
            }
            self.message = s.adjust_texture(&key, scale, t.angle).err();
        }
    }
    pub(super) fn texture_drag(
        &mut self,
        start: Point,
        end: Point,
        scale: f64,
        modifiers: gpui::Modifiers,
    ) -> bool {
        if self.control != Control::Texture || !(modifiers.shift || modifiers.control) {
            return false;
        }
        if let Some((_, mut scene)) = self.solid_start.clone() {
            let key = self.texture_key();
            let t = scene.transform(&key);
            let (dx, dy) = ((end[0] - start[0]) * scale, (end[1] - start[1]) * scale);
            let mut axes = t.scale;
            let mut angle = t.angle;
            if modifiers.shift {
                let delta = if scene.free_scale(&key) {
                    [dx, -dy]
                } else {
                    [dx - dy; 2]
                };
                for i in 0..2 {
                    axes[i] *= (delta[i] / 170.).clamp(-4., 4.).exp();
                }
            } else {
                angle += dx / 120.;
            }
            self.message = scene.adjust_texture(&key, axes, angle).err();
            if self.message.is_none() {
                self.solid = Some(scene);
            }
        }
        true
    }
    fn clip_frame(&mut self) -> Result<(), String> {
        let outline = self.clips[self.layer]
            .shape
            .as_ref()
            .ok_or("The layer has no clip.")?;
        let mut paths = outline.contours()?;
        if paths.len() != 1 {
            return Err("Select a four-corner clip.".into());
        }
        let mut points = paths.pop().unwrap();
        if points.len() == 5 && points[0] == points[4] {
            points.pop();
        }
        let clip: Quad = points
            .try_into()
            .map_err(|_| "Select a four-corner clip.")?;
        let state = self.solid.as_mut().ok_or("Select a surface.")?;
        let solid = Solid::new(self.request.basis.get().unwrap().bounds, state)?;
        let mut q = UNIT;
        for (i, p) in UNIT.iter().enumerate() {
            q[i] = solid.screen([
                solid.center[0] + (p[0] - 0.5) * solid.size[0],
                solid.center[1] + (p[1] - 0.5) * solid.size[1],
                0.,
            ])?;
        }
        let m = Projection::new(q, clip)?.matrix();
        let old = state.warp;
        state.warp = std::array::from_fn(|i| {
            std::array::from_fn(|j| (0..3).map(|k| m[i][k] * old[k][j]).sum())
        });
        Ok(())
    }
    pub(super) fn surface_tools(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut row = div().flex().flex_wrap().items_center().gap_2();
        match self.control {
            Control::Texture => {
                let Some(scene) = &self.solid else { return row };
                let key = self.texture_key();
                let t = scene.transform(&key);
                for (i, label) in ["X %", "Y %"].into_iter().enumerate() {
                    row = row.child(number(
                        NumberSpec::new(label, 0.1, 100000., 0.1, 100.).logarithmic(),
                        100. * t.scale[i],
                        &self.numbers,
                        cx,
                    ));
                }
                row = row
                    .child(
                        button(if scene.free_scale(&key) {
                            "Aspect: Free"
                        } else {
                            "Aspect: Locked"
                        })
                        .on_click(cx.listener(|v, _, _, cx| {
                            let key = v.texture_key();
                            if let Some(s) = &mut v.solid {
                                let o = s.textures.entry(key).or_default();
                                o.free = !o.free;
                            }
                            cx.notify();
                        })),
                    )
                    .child(button("Center pivot").on_click(cx.listener(|v, _, _, cx| {
                        let key = v.texture_key();
                        if let Some(o) = v.solid.as_mut().and_then(|s| s.textures.get_mut(&key)) {
                            o.pivot = [0.; 2];
                        }
                        cx.notify();
                    })))
                    .child(button("Fit to face").on_click(cx.listener(|v, _, _, cx| {
                        let key = v.texture_key();
                        if let Some(s) = &mut v.solid {
                            v.message = v
                                .request
                                .basis
                                .get()
                                .unwrap()
                                .fit_texture(s, &v.request, &key)
                                .err();
                        }
                        cx.notify();
                    })))
                    .child(div().w_full().text_sm().child(
                        "Drag cyan pivot or content · Shift-drag scales · Ctrl-drag rotates",
                    ));
            }
            Control::Mesh => {
                row = row.child(format!(
                    "{} nodes per axis",
                    self.solid.as_ref().unwrap().divisions[0]
                ));
                for (label, delta) in [("Fewer nodes", -1), ("More nodes", 1)] {
                    row = row.child(button(label).on_click(cx.listener(move |v, _, _, cx| {
                        if let Some(s) = &mut v.solid {
                            let n = (s.divisions[0] as isize + delta).clamp(2, 16) as usize;
                            v.message = s
                                .resize_grid(v.request.basis.get().unwrap().bounds, n)
                                .err();
                        }
                        cx.notify();
                    })));
                }
            }
            Control::Pivot => {
                for (label, first) in [("Anchor center", false), ("First line", true)] {
                    row = row.child(button(label).on_click(cx.listener(move |v, _, _, cx| {
                        if let Some(s) = &mut v.solid {
                            v.message = v
                                .request
                                .basis
                                .get()
                                .unwrap()
                                .set_pivot(s, v.request.layers[0].slot, first)
                                .err();
                        }
                        cx.notify();
                    })));
                }
            }
            Control::Rotate => {
                row =
                    row.child("Drag a ring to rotate on its axis, or drag the background to tilt.");
            }
            Control::Scale => {
                row = row.child("Drag toward or away from the pivot.");
            }
            Control::Vertex => (),
        }
        if !self.advanced {
            return row;
        }
        row.child(
            button("Frame from clip").on_click(cx.listener(|v, _, _, cx| {
                v.message = v.clip_frame().err();
                cx.notify();
            })),
        )
        .child(
            button(["X axis", "Y axis", "Z axis"][self.axis]).on_click(cx.listener(
                |v, _, _, cx| {
                    v.axis = (v.axis + 1) % 3;
                    cx.notify();
                },
            )),
        )
        .children(
            [("− rotation", -0.15), ("+ rotation", 0.15)]
                .into_iter()
                .map(|(name, theta)| {
                    button(name).on_click(cx.listener(move |v, _, _, cx| {
                        if let Some(s) = &mut v.solid {
                            s.turn(v.axis, theta);
                        }
                        cx.notify();
                    }))
                }),
        )
        .child(button("Remove shape").on_click(cx.listener(|v, _, _, cx| {
            v.solid = None;
            cx.notify();
        })))
        .child(button("Shrink").on_click(cx.listener(|v, _, _, cx| {
            if let Some(s) = &mut v.solid {
                s.scale_object(1. / 1.1)
            }
            cx.notify();
        })))
        .child(button("Enlarge").on_click(cx.listener(|v, _, _, cx| {
            if let Some(s) = &mut v.solid {
                s.scale_object(1.1)
            }
            cx.notify();
        })))
    }
    pub(super) fn edit_controls(&self, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .flex_wrap()
            .gap_1()
            .items_center()
            .children(
                Control::ALL
                    .into_iter()
                    .filter(|&c| {
                        c != Control::Vertex
                            || self
                                .solid
                                .as_ref()
                                .is_some_and(|s| s.shape.solid().is_some())
                    })
                    .map(|control| {
                        button(control.name())
                            .when(self.control == control, |b| b.bg(rgb(0x805c38)))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.use_control(control);
                                cx.notify();
                            }))
                    }),
            )
            .when(
                matches!(self.control, Control::Vertex | Control::Mesh),
                |row| {
                    row.child(
                        button(if self.depth_control {
                            "Depth axis"
                        } else {
                            "XY plane"
                        })
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.depth_control = !v.depth_control;
                            cx.notify();
                        })),
                    )
                },
            )
    }
}
