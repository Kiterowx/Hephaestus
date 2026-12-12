use super::*;
use gpui::{PathBuilder, Point};

#[derive(Default)]
pub(super) struct Trace {
    fixed: Rc<Stroke>,
    hover: Rc<Stroke>,
    anchors: Rc<Vec<[i32; 2]>>,
    target: Option<([i32; 2], bool, u32)>,
    click: Option<[i32; 2]>,
}

#[derive(Default)]
struct Stroke {
    vertices: Vec<[i32; 2]>,
    cache: RefCell<Option<(Point<Pixels>, f32, gpui::Path<Pixels>)>>,
}

impl Stroke {
    fn new(path: &[[i32; 2]]) -> Rc<Self> {
        let mut vertices: Vec<[i32; 2]> = Vec::new();
        for &p in path {
            if let [.., a, b] = vertices.as_slice() {
                let u = [b[0] - a[0], b[1] - a[1]];
                let v = [p[0] - b[0], p[1] - b[1]];
                if i64::from(u[0]) * i64::from(v[1]) == i64::from(u[1]) * i64::from(v[0])
                    && i64::from(u[0]) * i64::from(v[0]) + i64::from(u[1]) * i64::from(v[1]) > 0
                {
                    vertices.pop();
                }
            }
            vertices.push(p);
        }
        Rc::new(Self {
            vertices,
            cache: Default::default(),
        })
    }

    fn paint(&self, origin: Point<Pixels>, scale: f32, color: u32, win: &mut Window) {
        if self.vertices.len() < 2 {
            return;
        }
        let mut cache = self.cache.borrow_mut();
        if cache
            .as_ref()
            .is_none_or(|(p, s, _)| *p != origin || *s != scale)
        {
            let mut stroke = PathBuilder::stroke(px(1.8));
            for (i, &[x, y]) in self.vertices.iter().enumerate() {
                let p = point(
                    origin.x + px(x as f32 * scale),
                    origin.y + px(y as f32 * scale),
                );
                if i == 0 {
                    stroke.move_to(p);
                } else {
                    stroke.line_to(p);
                }
            }
            *cache = stroke.build().ok().map(|line| (origin, scale, line));
        }
        if let Some((_, _, line)) = cache.as_ref() {
            win.paint_path(line.clone(), rgb(color));
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Camera {
    pub zoom: f32,
    pub offset: [f32; 2],
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            zoom: 1.,
            offset: [0., 0.],
        }
    }
}

impl Camera {
    pub fn fit(self, bounds: Bounds<Pixels>, w: u32, h: u32) -> (Point<Pixels>, f32) {
        let scale = self.zoom
            * (f32::from(bounds.size.width) / w as f32)
                .min(f32::from(bounds.size.height) / h as f32);
        (
            point(
                bounds.center().x + px(self.offset[0] - w as f32 * scale / 2.),
                bounds.center().y + px(self.offset[1] - h as f32 * scale / 2.),
            ),
            scale,
        )
    }

    fn zoom_at(&mut self, bounds: Bounds<Pixels>, p: Point<Pixels>, delta: f32) {
        let old = self.zoom;
        self.zoom = (self.zoom * (delta / 110.).clamp(-1., 1.).exp()).clamp(0.5, 64.);
        let ratio = self.zoom / old;
        let cursor = [
            f32::from(p.x - bounds.center().x),
            f32::from(p.y - bounds.center().y),
        ];
        for (offset, cursor) in self.offset.iter_mut().zip(cursor) {
            *offset = cursor + (*offset - cursor) * ratio;
        }
    }
}

impl View {
    pub(super) fn unfinished(&self) -> bool {
        !self.lasso.anchors().is_empty()
    }

    pub(super) fn clear_preview(&mut self) {
        self.lasso.clear_preview();
        self.trace.target = None;
        if !self.trace.hover.vertices.is_empty() {
            self.trace.hover = Default::default();
        }
    }

    fn trace_fixed(&mut self) {
        self.trace.anchors = Rc::new(self.lasso.anchors().to_vec());
        self.trace.fixed = Stroke::new(self.lasso.path());
        self.clear_preview();
    }

    pub(super) fn undo_anchor(&mut self) {
        self.lasso.undo_anchor();
        self.trace.click = None;
        self.trace_fixed();
        self.error = None;
    }

    pub(super) fn clear_lasso(&mut self) {
        self.trace = Trace::default();
        self.lasso = Lasso::new(self.lasso_mode);
        self.lasso.set_long_arc(self.long_arc);
        self.error = None;
    }

    pub(super) fn select_tool(&mut self, tool: Tool) {
        if tool == self.tool {
            return;
        }
        let preview = |t| matches!(t, Tool::Compare | Tool::Patch | Tool::Original);
        let rebuild = preview(self.tool) || preview(tool);
        if self.unfinished() && !preview(tool) && tool != Tool::Lasso {
            self.error = Some("Finish or discard the lasso before changing tools.".into());
            return;
        }
        self.clear_preview();
        self.error = None;
        self.tool = tool;
        if !preview(tool) {
            self.last_selection = tool;
        }
        self.start = None;
        self.last = None;
        self.load_nodes();
        if rebuild {
            self.refresh();
        }
    }

    pub(super) fn set_region(&mut self, index: usize) {
        if self.active == index {
            return;
        }
        if self.unfinished() {
            self.error = Some("Finish or discard the lasso before changing regions.".into());
            return;
        }
        self.clear_lasso();
        self.active = index;
        self.start = None;
        self.last = None;
        self.load_nodes();
        self.refresh();
    }

    pub(super) fn finish_lasso(&mut self, straight: bool) {
        let Some(data) = self.data.as_ref() else {
            return;
        };
        let r = &data.regions[self.active];
        match self.lasso.finish(
            &mut self.wire,
            &data.frame,
            &r.mask,
            straight || self.straight,
            self.edge_width,
        ) {
            Ok(mask) => {
                let data = self.data.as_mut().unwrap();
                let r = &mut data.regions[self.active];
                let previous = Change {
                    mask: std::mem::replace(&mut r.mask, mask),
                    ink: r.ink.clone(),
                    points: r.prompts.clone(),
                    bounds: r.bounds,
                    ink_edited: r.ink_edited,
                    ink_sensitivity: data.sensitivity,
                    classic_ink: data.profile == "autogrask-classic",
                    sensitivity: None,
                };
                if !r.ink_edited {
                    r.ink = None;
                }
                if let Some(ink) = &mut r.ink {
                    for (v, &m) in ink.iter_mut().zip(r.mask.iter()) {
                        if m == 0 {
                            *v = 0;
                        }
                    }
                }
                r.invalidate_patch();
                self.save_change(previous);
                self.clear_lasso();
                self.refresh();
            }
            Err(e) => self.error = Some(e),
        }
    }

    fn anchor(&mut self, point: [i32; 2], straight: bool, close: bool) {
        if close && self.trace.click == Some(point) && self.unfinished() {
            self.finish_lasso(straight);
            return;
        }
        let data = self.data.as_ref().unwrap();
        self.error = self
            .lasso
            .anchor(
                &mut self.wire,
                &data.frame,
                &data.regions[self.active].mask,
                point,
                straight || self.straight,
                self.edge_width,
            )
            .err();
        if self.error.is_none() {
            self.trace_fixed();
            self.trace.click = Some(point);
        }
    }

    fn lasso_coordinate(&self, p: Point<Pixels>) -> Option<[i32; 2]> {
        let (w, h) = self.data.as_ref()?.frame.dimensions();
        let (origin, scale) = self.camera.fit(self.canvas_bounds.get(), w, h);
        if scale <= 0. {
            return None;
        }
        let axis = |v: Pixels, n: u32| {
            let value = f32::from(v) / scale;
            let margin = (1.5 / scale).max(0.5).min(n as f32 * 0.25);
            if value < -margin || value > n as f32 + margin {
                return None;
            }
            Some(if value <= margin {
                0
            } else if value >= n as f32 - margin {
                n as i32
            } else {
                value.round() as i32
            })
        };
        Some([axis(p.x - origin.x, w)?, axis(p.y - origin.y, h)?])
    }

    pub(super) fn viewport(&self, cx: &mut Context<Self>) -> gpui::Div {
        let data = self.data.as_ref().unwrap();
        let (w, h) = data.frame.dimensions();
        let r = &data.regions[self.active];
        let editing = !matches!(self.tool, Tool::Compare | Tool::Patch | Tool::Original);
        let points = if editing {
            r.prompts.clone()
        } else {
            Vec::new()
        };
        let selection = if editing { r.bounds } else { None };
        let frame = Arc::clone(&self.image);
        let original = self.original.clone();
        let bound = Rc::clone(&self.canvas_bounds);
        let split = matches!(self.tool, Tool::Compare | Tool::Patch).then_some(self.split);
        let camera = self.camera;
        let nodes: Vec<_> = if self.tool == Tool::Node {
            self.nodes
                .iter()
                .flatten()
                .step_by((self.nodes.iter().map(Vec::len).sum::<usize>() / 1400).max(1))
                .copied()
                .collect()
        } else {
            Vec::new()
        };
        let trace = (self.tool == Tool::Lasso).then(|| {
            (
                Rc::clone(&self.trace.anchors),
                Rc::clone(&self.trace.fixed),
                Rc::clone(&self.trace.hover),
            )
        });
        let drawing = canvas(
            move |b, _, _| bound.set(b),
            move |b, _, win, _| {
                let (o, s) = camera.fit(b, w, h);
                let bounds = Bounds::new(o, size(px(w as f32 * s), px(h as f32 * s)));
                let _ = win.paint_image(bounds, Default::default(), frame, 0, false);
                if let (Some(f), Some(source)) = (split, original) {
                    let mask = gpui::ContentMask {
                        bounds: Bounds::new(o, size(px(w as f32 * s * f), px(h as f32 * s))),
                    };
                    win.with_content_mask(Some(mask), |win| {
                        let _ = win.paint_image(bounds, Default::default(), source, 0, false);
                    });
                }
                let at = |x: f32, y: f32| point(o.x + px(s * x), o.y + px(s * y));
                for [x, y, c] in points {
                    let p = at(x as f32 + 0.5, y as f32 + 0.5);
                    win.paint_quad(gpui::fill(
                        Bounds::new(point(p.x - px(3.), p.y - px(3.)), size(px(6.), px(6.))),
                        rgb(if c == 1 { 0x25da83 } else { 0xfb5959 }),
                    ));
                }
                for [x, y] in nodes {
                    let p = at(x as f32, y as f32);
                    win.paint_quad(gpui::fill(
                        Bounds::new(point(p.x - px(2.), p.y - px(2.)), size(px(4.), px(4.))),
                        rgb(0xf6ab55),
                    ));
                }
                if let Some([x0, y0, x1, y1]) = selection {
                    let a = at(x0 as f32, y0 as f32);
                    let b = at(x1 as f32 + 1., y1 as f32 + 1.);
                    for (p, wh) in [
                        (a, size(b.x - a.x, px(1.))),
                        (point(a.x, b.y), size(b.x - a.x, px(1.))),
                        (a, size(px(1.), b.y - a.y)),
                        (point(b.x, a.y), size(px(1.), b.y - a.y)),
                    ] {
                        win.paint_quad(gpui::fill(Bounds::new(p, wh), rgb(0xffb566)));
                    }
                }
                if let Some((anchors, path, preview)) = trace {
                    path.paint(o, s, 0xf6ab55, win);
                    preview.paint(o, s, 0xfaf2dc, win);
                    for &[x, y] in anchors.iter() {
                        let p = at(x as f32, y as f32);
                        win.paint_quad(gpui::fill(
                            Bounds::new(point(p.x - px(3.), p.y - px(3.)), size(px(6.), px(6.))),
                            rgb(0xffcb84),
                        ));
                    }
                }
                if let Some(f) = split {
                    win.paint_quad(gpui::fill(
                        Bounds::new(at(f * w as f32, 0.), size(px(2.), bounds.size.height)),
                        rgb(0xf4f4f4),
                    ));
                }
            },
        )
        .size_full();
        div()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .bg(rgb(0x14181c))
            .on_scroll_wheel(cx.listener(|v, e: &gpui::ScrollWheelEvent, _, cx| {
                v.camera.zoom_at(
                    v.canvas_bounds.get(),
                    e.position,
                    f32::from(e.delta.pixel_delta(px(16.)).y),
                );
                v.clear_preview();
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|v, e: &gpui::MouseDownEvent, _, _| {
                    v.pan = Some((e.position, v.camera.offset));
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, e: &gpui::MouseDownEvent, _, cx| {
                    if v.tool == Tool::Lasso {
                        if let Some(p) = v.lasso_coordinate(e.position) {
                            v.anchor(p, e.modifiers.alt, e.click_count == 2);
                            cx.notify();
                        }
                    } else if v.tool == Tool::Node {
                        v.node_gesture(e.position, true);
                        cx.notify();
                    } else if let Some(p) = v.coordinate(e.position) {
                        v.gesture(p, true);
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|v, e: &gpui::MouseMoveEvent, _, cx| {
                if let Some((start, offset)) = v.pan {
                    if e.pressed_button == Some(MouseButton::Middle) {
                        v.camera.offset = [
                            offset[0] + f32::from(e.position.x - start.x),
                            offset[1] + f32::from(e.position.y - start.y),
                        ];
                        v.clear_preview();
                        cx.notify();
                        return;
                    }
                    v.pan = None;
                }
                if v.tool == Tool::Lasso && v.unfinished() {
                    if let Some(p) = v.lasso_coordinate(e.position) {
                        let target = (p, e.modifiers.alt || v.straight, v.edge_width);
                        if v.trace.target == Some(target) {
                            return;
                        }
                        v.trace.target = Some(target);
                        let data = v.data.as_ref().unwrap();
                        v.lasso.hover(
                            &mut v.wire,
                            &data.frame,
                            p,
                            e.modifiers.alt || v.straight,
                            v.edge_width,
                        );
                        v.trace.hover = Stroke::new(v.lasso.preview());
                    } else if v.trace.target.is_some() {
                        v.clear_preview();
                    } else {
                        return;
                    }
                    cx.notify();
                } else if e.dragging() && e.pressed_button == Some(MouseButton::Left) {
                    if v.tool == Tool::Node {
                        v.node_gesture(e.position, false);
                        cx.notify();
                    } else if let Some(p) = v.coordinate(e.position) {
                        v.gesture(p, false);
                        cx.notify();
                    }
                } else {
                    v.start = None;
                    v.held = None;
                }
            }))
            .child(drawing)
    }
}
