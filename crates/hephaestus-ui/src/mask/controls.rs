use super::*;
use hephaestus_frame::number::{NumberEditor, NumberSpec, number};

const RADIUS: &str = "Brush radius (px)";
const HARDNESS: &str = "Hardness (%)";
const WIDTH: &str = "Search width (px)";
const SENSITIVITY: &str = "Ink sensitivity";
const SIMPLIFY: &str = "Patch tolerance (px)";
const CONTOUR: &str = "Contour tolerance (px)";

impl NumberEditor for View {
    fn numbers(&mut self) -> &mut NumberState {
        &mut self.numbers
    }

    fn change_number(
        &mut self,
        label: &'static str,
        value: f64,
        commit: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match label {
            RADIUS => self.radius = value.round() as i32,
            HARDNESS => self.hardness = value.round() as u8,
            CONTOUR => {
                if let Some(data) = &mut self.data {
                    data.contour_error = value;
                }
            }
            WIDTH => {
                self.edge_width = value.round() as u32;
                self.clear_preview();
            }
            SENSITIVITY | SIMPLIFY if !commit => self.number_preview = Some((label, value)),
            SENSITIVITY | SIMPLIFY => {
                self.number_preview = None;
                let Some(data) = &self.data else { return };
                if label == SENSITIVITY && data.sensitivity != value.round() as u8 {
                    let previous = data.sensitivity;
                    let had_ink = data.regions[self.active].ink.is_some();
                    self.remember_change(Some(previous));
                    self.invalidate_other_regions();
                    let data = self.data.as_mut().unwrap();
                    data.sensitivity = value.round() as u8;
                    let region = &mut data.regions[self.active];
                    region.ink = None;
                    region.invalidate_patch();
                    self.ink_edited[self.active] = false;
                    if self.tool == Tool::Patch {
                        self.process("preview", w, cx);
                    } else if self.tool == Tool::Compare {
                        self.process("inpaint", w, cx);
                    } else if had_ink && !self.unfinished() {
                        self.process("threshold", w, cx);
                    } else {
                        self.refresh();
                    }
                } else if label == SIMPLIFY && (data.simplify - value).abs() > 1e-8 {
                    let data = self.data.as_mut().unwrap();
                    data.simplify = value;
                    for region in &mut data.regions {
                        region.rendered = None;
                    }
                    if self.tool == Tool::Patch {
                        self.process("preview", w, cx);
                    }
                }
            }
            _ => return,
        }
        cx.notify();
    }
}

impl View {
    fn edit_button(
        &self,
        label: &'static str,
        tool: Tool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        button(label, self.tool == tool).on_click(cx.listener(move |v, _, _, cx| {
            v.select_tool(tool);
            cx.notify();
        }))
    }

    fn action(
        &self,
        label: &'static str,
        action: &'static str,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        button(label, false).on_click(cx.listener(move |v, _, w, cx| v.process(action, w, cx)))
    }

    pub(super) fn compare(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self
            .data
            .as_ref()
            .is_some_and(|d| d.regions[self.active].repaired.is_some())
        {
            self.select_tool(Tool::Compare);
            cx.notify();
        } else {
            self.process("inpaint", w, cx);
        }
    }

    pub(super) fn views(&self, cx: &mut Context<Self>) -> gpui::Div {
        let editing = !matches!(self.tool, Tool::Compare | Tool::Patch | Tool::Original);
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(
                button("Selection", editing).on_click(cx.listener(|v, _, _, cx| {
                    v.select_tool(v.last_selection);
                    cx.notify();
                })),
            )
            .child(self.edit_button("Original", Tool::Original, cx))
            .child(
                button("Video / repair", self.tool == Tool::Compare).on_click(cx.listener(
                    |v, _, w, cx| {
                        v.compare(w, cx);
                    },
                )),
            )
            .child(
                button("Video / ASS patch", self.tool == Tool::Patch).on_click(cx.listener(
                    |v, _, w, cx| {
                        if v.data.as_ref().unwrap().regions[v.active]
                            .rendered
                            .is_some()
                            && v.data.as_ref().unwrap().regions[v.active].patch.is_some()
                        {
                            v.select_tool(Tool::Patch);
                            cx.notify();
                        } else {
                            v.process("preview", w, cx);
                        }
                    },
                )),
            )
            .child(div().flex_1())
            .child(format!("{:.0}%", self.camera.zoom * 100.))
            .child(button("Fit", false).on_click(cx.listener(|v, _, _, cx| {
                v.camera = Default::default();
                v.clear_preview();
                cx.notify();
            })))
    }

    pub(super) fn inspector(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let data = self.data.as_ref().unwrap();
        let profiles = data.profile != "direct";
        let row = || div().flex().flex_wrap().gap_1().items_center();
        let mut panel = div()
            .id("mask-inspector")
            .w(px(275.))
            .flex_shrink_0()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .bg(rgb(0x252a30))
            .child("Selection")
            .child(
                row()
                    .child(self.edit_button("+ Point", Tool::AddPoint, cx))
                    .child(self.edit_button("− Point", Tool::RemovePoint, cx))
                    .child(self.edit_button("Box", Tool::Box, cx))
                    .child(self.action("Segment", "segment", cx)),
            )
            .child(
                row()
                    .child(self.edit_button("Magnetic lasso", Tool::Lasso, cx))
                    .child(self.edit_button("Brush", Tool::Brush, cx))
                    .child(self.edit_button("Erase", Tool::Erase, cx))
                    .child(self.edit_button("Contour", Tool::Node, cx)),
            );
        if self.tool == Tool::Lasso {
            let mut modes = row();
            for (label, mode) in [
                ("Add", EditMode::Add),
                ("Subtract", EditMode::Subtract),
                ("Correct edge", EditMode::Correct),
            ] {
                modes = modes.child(button(label, self.lasso_mode == mode).on_click(cx.listener(
                    move |v, _, _, cx| {
                        if v.lasso_mode != mode {
                            if v.unfinished() {
                                v.error = Some(
                                    "Finish or discard the lasso before changing its mode.".into(),
                                );
                                cx.notify();
                                return;
                            }
                            v.lasso_mode = mode;
                            v.long_arc = false;
                            v.clear_lasso();
                        }
                        cx.notify();
                    },
                )));
            }
            panel=panel.child(modes).child(div().text_sm().child(if self.lasso_mode==EditMode::Correct {
                "Start and end on the same outline. Click between them to guide the new edge."
            } else {
                "Click along the edge. Press Enter to close the selection."
            })).child(row().child(button("Straight segment",self.straight).on_click(cx.listener(|v,_,_,cx| {
                v.straight=!v.straight; v.clear_preview(); cx.notify();
            }))).when(self.lasso_mode==EditMode::Correct,|row| {
                row.child(button("Other arc",self.long_arc).on_click(cx.listener(|v,_,_,cx| {
                    v.long_arc=!v.long_arc; v.lasso.set_long_arc(v.long_arc);cx.notify();
                })))
            }));
            if self.unfinished() {
                panel = panel.child(
                    row()
                        .child(button("Finish", true).on_click(cx.listener(|v, _, _, cx| {
                            v.finish_lasso(false);
                            cx.notify();
                        })))
                        .child(button("Back one anchor", false).on_click(cx.listener(
                            |v, _, _, cx| {
                                v.undo_anchor();
                                v.error = None;
                                cx.notify();
                            },
                        )))
                        .child(
                            button("Discard", false).on_click(cx.listener(|v, _, _, cx| {
                                v.clear_lasso();
                                cx.notify();
                            })),
                        ),
                );
            }
        }
        if matches!(
            self.tool,
            Tool::Brush | Tool::Erase | Tool::InkAdd | Tool::InkErase
        ) {
            panel = panel.child(number(
                NumberSpec::new(RADIUS, 1., 128., 1., 14.),
                self.radius as f64,
                &self.numbers,
                cx,
            ));
        }
        panel = panel.child("Repair mode").child(row().children(
            [("Painted mask",false),("Surface detection",true)].into_iter().map(|(label,detect)| {
                button(label,detect==profiles).on_click(cx.listener(move |v,_,_,cx| {
                    if detect==profiles {return;}
                    let d=v.data.as_mut().unwrap();
                    d.profile=if detect {"auto"}else{"direct"}.into();
                    for r in &mut d.regions {r.invalidate_patch();}
                    v.refresh();cx.notify();
                }))
            })
        ));
        if data.regions[self.active].guide.is_some() {
            panel=panel.child(row().child(self.action("Use whole clip","whole",cx)).child(self.action("Find inside clip","inside",cx)));
        }
        if profiles {
            panel = panel.child("Surface").child(
                row()
                    .child(self.action("Find area", "find", cx))
                    .child(self.action("Detect ink", "ink", cx))
                    .child(self.edit_button("Ink +", Tool::InkAdd, cx))
                    .child(self.edit_button("Ink −", Tool::InkErase, cx))
                    .child(self.action("Rebuild", "inpaint", cx)),
            );
        } else {
            panel = panel.child(self.action("Inpaint", "inpaint", cx));
        }
        panel = panel.child(button("Advanced", self.advanced).on_click(cx.listener(
            |v, _, _, cx| {
                v.advanced = !v.advanced;
                cx.notify();
            },
        )));
        if self.advanced {
            if self.mode != "fill" {
                panel = panel.child(number(
                    NumberSpec::new(CONTOUR, 0., 5., 0.1, 0.),
                    data.contour_error,
                    &self.numbers,
                    cx,
                ));
            }
            if self.tool == Tool::Lasso {
                panel = panel.child(number(
                    NumberSpec::new(WIDTH, 2., 64., 1., 12.),
                    self.edge_width as f64,
                    &self.numbers,
                    cx,
                ));
            }
            if matches!(
                self.tool,
                Tool::Brush | Tool::Erase | Tool::InkAdd | Tool::InkErase
            ) {
                panel = panel.child(number(
                    NumberSpec::new(HARDNESS, 0., 100., 1., 100.),
                    self.hardness as f64,
                    &self.numbers,
                    cx,
                ));
            }
            if matches!(
                self.tool,
                Tool::Node | Tool::Box | Tool::Brush | Tool::Erase
            ) {
                panel = panel.child(button("Snap to edge", self.snap).on_click(cx.listener(
                    |v, _, _, cx| {
                        v.snap = !v.snap;
                        cx.notify();
                    },
                )));
            }
            if profiles {
                let mut engines = row();
                for (key, label) in [
                    ("auto", "Automatic"),
                    ("automask", "Full Mask"),
                    ("autogrask", "Ink removal"),
                    ("autogrask-classic", "Ink · classic"),
                ] {
                    engines = engines.child(button(label, data.profile == key).on_click(
                        cx.listener(move |v, _, _, cx| {
                            let d = v.data.as_mut().unwrap();
                            if d.profile == key {
                                return;
                            }
                            d.profile = key.into();
                            for (i, r) in d.regions.iter_mut().enumerate() {
                                if !v.ink_edited[i] {
                                    r.ink = None;
                                }
                                r.invalidate_patch();
                            }
                            v.refresh();
                            cx.notify();
                        }),
                    ));
                }
                let pending = |label, fallback| {
                    self.number_preview
                        .filter(|(k, _)| *k == label)
                        .map_or(fallback, |(_, v)| v)
                };
                panel = panel
                    .child("Surface profile")
                    .child(engines)
                    .child(
                        row()
                            .child(self.action("Expand", "grow", cx))
                            .child(self.action("Shrink", "shrink", cx)),
                    )
                    .child(number(
                        NumberSpec::new(SENSITIVITY, 6., 50., 1., 18.),
                        pending(SENSITIVITY, data.sensitivity as f64),
                        &self.numbers,
                        cx,
                    ))
                    .child(number(
                        NumberSpec::new(SIMPLIFY, 0., 5., 0.1, 0.8),
                        pending(SIMPLIFY, data.simplify),
                        &self.numbers,
                        cx,
                    ));
            }
        }
        panel
    }
}
