use super::*;

impl View {
    pub(super) fn selection_tools(&self, cx: &mut Context<Self>) -> gpui::Div {
        let layer = &self.request.layers[self.layer];
        let mut row = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .items_center()
            .child(
                button("Whole sign")
                    .when(self.whole_sign, |b| b.bg(rgb(0x805c38)))
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.whole_sign = true;
                        v.letter = None;
                        cx.notify();
                    })),
            )
            .child(
                button("Current layer")
                    .when(!self.whole_sign && self.letter.is_none(), |b| {
                        b.bg(rgb(0x805c38))
                    })
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.whole_sign = false;
                        v.letter = None;
                        cx.notify();
                    })),
            );
        if self.request.layers.len() > 1 {
            row = row.child(number(
                NumberSpec::new("Layer", 1., self.request.layers.len() as f64, 1., 1.),
                self.layer as f64 + 1.,
                &self.numbers,
                cx,
            ));
        }
        if !layer.glyphs.is_empty() {
            row = row.child(number(
                NumberSpec::new("Glyph", 0., layer.glyphs.len() as f64, 1., 0.)
                    .minimum_label("All"),
                self.letter.map_or(0., |i| (i + 1) as f64),
                &self.numbers,
                cx,
            ));
        }
        if let Some(glyph) = self.letter.and_then(|i| layer.glyphs.get(i)) {
            row = row.child(glyph.text.chars().take(20).collect::<String>());
        }
        row
    }

    fn assign_face(&mut self, face: usize) {
        let Some(scene) = &mut self.solid else { return };
        if self.whole_sign {
            scene.faces.clear();
            if face != 0 {
                for layer in &self.request.layers {
                    scene.faces.entry(layer.slot.to_string()).or_insert(face);
                }
            }
        } else {
            scene.assign_face(self.request.layers[self.layer].slot, self.letter, face);
        }
    }

    pub(super) fn face_tools(&self, s: &Scene, cx: &mut Context<Self>) -> gpui::Div {
        let names: &[&str] = match s.shape {
            Kind::Plane => &["Front"],
            Kind::Prism => &["Front", "Right", "Left", "Top", "Bottom"],
            Kind::Pyramid => &["Front", "Right", "Back", "Left", "Base"],
            _ => &["Front", "Right", "Back", "Left", "Top", "Bottom"],
        };
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child("Face")
            .children(names.iter().copied().enumerate().map(|(i, name)| {
                button(name)
                    .when(self.face(s) == i, |b| b.bg(rgb(0x805c38)))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.assign_face(i);
                        cx.notify();
                    }))
            }))
    }

    pub(super) fn solid_panel(&self, cx: &mut Context<Self>) -> gpui::Div {
        let choices = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .items_center()
            .child("Surface")
            .children(Kind::ALL.into_iter().map(|kind| {
                button(kind.name())
                    .when(self.solid.as_ref().is_some_and(|s| s.shape == kind), |b| {
                        b.bg(rgb(0x805c38))
                    })
                    .on_click(cx.listener(move |v, _, _, cx| {
                        let basis = v.request.basis.get().unwrap();
                        let s = v.solid.get_or_insert_with(|| basis.scene());
                        if s.shape != kind {
                            s.set_shape(kind, basis.bounds);
                        }
                        if kind.solid().is_none() && v.control == Control::Vertex {
                            v.control = Control::Mesh;
                        }
                        cx.notify();
                    }))
            }));
        let mut panel = div().flex().flex_col().gap_1().child(choices);
        if let Some(s) = &self.solid {
            panel = panel
                .child(self.edit_controls(cx))
                .child(self.selection_tools(cx))
                .child(self.face_tools(s, cx));
            let mut settings = div().flex().flex_wrap().gap_2().items_center();
            if s.shape != Kind::Plane {
                settings = settings.child(number(
                    NumberSpec::new("Depth", 0.05, 5., 0.01, 0.65),
                    s.depth,
                    &self.numbers,
                    cx,
                ));
            }
            settings = settings
                .child(
                    button(if s.output == "tags" {
                        "ASS tags"
                    } else {
                        "Vectors"
                    })
                    .on_click(cx.listener(|v, _, _, cx| {
                        let s = v.solid.as_mut().unwrap();
                        s.output = if s.output == "tags" {
                            "vectors"
                        } else {
                            "tags"
                        }
                        .into();
                        cx.notify();
                    })),
                )
                .child(
                    button("Surface options")
                        .when(self.advanced, |b| b.bg(rgb(0x805c38)))
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.advanced = !v.advanced;
                            cx.notify();
                        })),
                );
            if s.output == "tags" && self.grid.active() {
                settings = settings.child("Deformed mesh exports vectors");
            }
            panel = panel.child(settings).child(self.surface_tools(cx));
        }
        panel
    }
}
