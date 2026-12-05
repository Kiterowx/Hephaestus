use super::*;

#[derive(Clone, Copy)]
pub(super) struct Navigation {
    pub zoom: f64,
    pub center: Point,
}

impl View {
    pub(super) fn record(&mut self) {
        if self.dragging.is_some() || self.numbers.dragging() {
            return;
        }
        if self
            .previous
            .as_ref()
            .is_some_and(|(q, grid, pose, clips, solid)| {
                *q == self.target
                    && *grid == self.grid
                    && *pose == self.pose
                    && *clips == self.clips
                    && *solid == self.solid
            })
        {
            return;
        }
        let snapshot = (
            self.target,
            self.grid.clone(),
            self.pose.clone(),
            self.clips.clone(),
            self.solid.clone(),
        );
        if let Some(prior) = self.previous.replace(snapshot) {
            if self.undo.len() == 64 {
                self.undo.remove(0);
            }
            self.undo.push(prior);
            self.redo.clear();
        }
    }
    pub(super) fn history(&mut self, redo: bool) {
        let (from, to) = if redo {
            (&mut self.redo, &mut self.undo)
        } else {
            (&mut self.undo, &mut self.redo)
        };
        if let Some(s) = from.pop() {
            if let Some(prior) = self.previous.replace(s.clone()) {
                to.push(prior);
            }
            (self.target, self.grid, self.pose, self.clips, self.solid) = s;
        }
    }
    pub(super) fn zoom_at(&mut self, p: ScreenPoint, factor: f64) {
        let (_, scale) = fit(self.bounds.get(), self.resolution, self.navigation);
        let center = self.bounds.get().center();
        let current = self.navigation.zoom;
        let zoom = (current * factor).clamp(0.1, 64.);
        let shift = (1. - current / zoom) / scale;
        self.navigation.center[0] += f64::from(f32::from(p.x - center.x)) * shift;
        self.navigation.center[1] += f64::from(f32::from(p.y - center.y)) * shift;
        self.navigation.zoom = zoom;
    }
    fn frame_view(&mut self, selection: bool) {
        self.navigation = Navigation {
            zoom: 1.,
            center: self.resolution.map(|x| x / 2.),
        };
        if selection {
            let lo: Point = std::array::from_fn(|i| {
                self.target
                    .iter()
                    .map(|p| p[i])
                    .fold(f64::INFINITY, f64::min)
            });
            let hi: Point = std::array::from_fn(|i| {
                self.target
                    .iter()
                    .map(|p| p[i])
                    .fold(f64::NEG_INFINITY, f64::max)
            });
            self.navigation.center = std::array::from_fn(|i| (lo[i] + hi[i]) / 2.);
            self.navigation.zoom = (0.85
                * (self.resolution[0] / (hi[0] - lo[0]).max(1.))
                    .min(self.resolution[1] / (hi[1] - lo[1]).max(1.)))
            .clamp(0.1, 64.);
        }
    }
    fn load_reference(&mut self, cx: &mut Context<Self>) {
        let files = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Reference image".into()),
        });
        cx.spawn(async move |view, cx| {
            if let Ok(Ok(Some(files))) = files.await
                && let Some(file) = files.first()
            {
                let result = image::open(file)
                    .map_err(|e| e.to_string())
                    .and_then(|bitmap| {
                        let mut pixels = bitmap.into_rgba8();
                        for px in pixels.pixels_mut() {
                            px.0.swap(0, 2);
                        }
                        hephaestus_frame::image_from_bgra(
                            pixels.width(),
                            pixels.height(),
                            pixels.into_raw(),
                        )
                    });
                let _ = view.update(cx, |v, cx| {
                    match result {
                        Ok(image) => {
                            v.reference = Some(image);
                            v.message = None
                        }
                        Err(e) => v.message = Some(e),
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }
    pub(super) fn view_tools(&self, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(button("Frame").on_click(cx.listener(|v, _, _, cx| {
                v.frame_view(false);
                cx.notify();
            })))
            .child(button("Sign").on_click(cx.listener(|v, _, _, cx| {
                v.frame_view(true);
                cx.notify();
            })))
            .child(format!("{:.0} %", self.navigation.zoom * 100.))
            .child("Q Corners · W Mesh · E Vertices · R Rotate · S Scale · T Texture · P Pivot")
            .child(
                button(if self.guides {
                    "Hide guides"
                } else {
                    "Show guides"
                })
                .on_click(cx.listener(|v, _, _, cx| {
                    v.guides = !v.guides;
                    cx.notify();
                })),
            )
            .child(
                button("Reference image").on_click(cx.listener(|v, _, _, cx| v.load_reference(cx))),
            )
            .when(self.reference.is_some(), |v| {
                v.child(button("Back to video").on_click(cx.listener(|v, _, _, cx| {
                    v.reference = None;
                    cx.notify();
                })))
            })
    }
}
