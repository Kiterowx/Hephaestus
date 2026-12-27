use super::{Point, Quad, Row, Selection, Session, Tracking, tracker};
use gpui::{
    App, Application, Bounds, ContentMask, Context, FocusHandle, KeyDownEvent, MouseButton,
    PathBuilder, Pixels, RenderImage, Window, WindowBounds, WindowOptions, canvas, div, fill,
    point, prelude::*, px, rgb, size,
};
use serde_json::Value;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

type Output = Rc<RefCell<Result<Value, String>>>;
type Screen = gpui::Point<Pixels>;
enum Drag {
    Corner(usize, Point, Quad),
    Region(Point, Quad),
    Exclusion,
}

fn weak(row: Option<Row>) -> bool {
    row.is_none_or(|r| r.inliers < 10 || r.rmse > 1.2)
}

fn shifted(quad: Quad, delta: Point, size: [u32; 2]) -> Quad {
    let d: Point = std::array::from_fn(|k| {
        let low = quad.iter().map(|p| p[k]).fold(f64::INFINITY, f64::min);
        let high = quad.iter().map(|p| p[k]).fold(f64::NEG_INFINITY, f64::max);
        let max = f64::from(size[k] - 1) - high;
        if -low <= max {
            delta[k].clamp(-low, max)
        } else {
            0.
        }
    });
    quad.map(|p| [p[0] + d[0], p[1] + d[1]])
}

fn nearest(keys: &BTreeMap<usize, Quad>, index: usize) -> (usize, Quad) {
    keys.range(..=index)
        .next_back()
        .into_iter()
        .chain(keys.range(index..).next())
        .min_by_key(|(i, _)| index.abs_diff(**i))
        .map(|(&i, &quad)| (i, quad))
        .expect("Motion requires a reference frame")
}

struct View {
    session: Arc<Session>,
    frame: Arc<RenderImage>,
    index: usize,
    quad: Quad,
    borrowed_reference: Option<usize>,
    selection: Selection,
    rows: Option<Arc<Vec<Row>>>,
    viewport: Rc<Cell<Bounds<Pixels>>>,
    timeline: Rc<Cell<Bounds<Pixels>>>,
    handle: Option<Drag>,
    moving: bool,
    sensitivity: usize,
    cached: Option<Arc<Tracking>>,
    requested: usize,
    seeking: bool,
    scrubbing: bool,
    picked: Option<Vec<Point>>,
    excluding: bool,
    busy: bool,
    cancelled: Arc<AtomicBool>,
    done: Arc<AtomicUsize>,
    error: String,
    focus: FocusHandle,
    editing_name: Option<String>,
    select_name: bool,
    result: Output,
}
impl Drop for View {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

fn button(label: &'static str, active: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(label)
        .px_3()
        .py_1()
        .rounded_md()
        .cursor_pointer()
        .bg(rgb(if active { 0x86562a } else { 0x343a40 }))
        .child(label)
}
fn fit(bounds: Bounds<Pixels>, size: [u32; 2]) -> (Screen, f32) {
    let scale = (f32::from(bounds.size.width) / size[0] as f32)
        .min(f32::from(bounds.size.height) / size[1] as f32);
    (
        point(
            bounds.center().x - px(size[0] as f32 * scale * 0.5),
            bounds.center().y - px(size[1] as f32 * scale * 0.5),
        ),
        scale,
    )
}
fn screen(origin: Screen, scale: f32, p: Point) -> Screen {
    point(
        origin.x + px(p[0] as f32 * scale),
        origin.y + px(p[1] as f32 * scale),
    )
}
fn stroke(points: impl IntoIterator<Item = Screen>, closed: bool, color: u32, window: &mut Window) {
    let mut path = PathBuilder::stroke(px(1.5));
    let mut points = points.into_iter();
    if let Some(p) = points.next() {
        path.move_to(p);
    } else {
        return;
    }
    for p in points {
        path.line_to(p);
    }
    if closed {
        path.close();
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, rgb(color));
    }
}
impl View {
    fn invalidate(&mut self) {
        self.rows = None;
        self.error.clear();
    }

    fn key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if self.busy && event.keystroke.key == "escape" {
            self.cancelled.store(true, Ordering::Relaxed);
            cx.notify();
            return;
        }
        let Some(text) = &mut self.editing_name else {
            if self.picked.is_some() {
                match event.keystroke.key.as_str() {
                    "escape" => self.picked = None,
                    "backspace" => {
                        self.picked.as_mut().unwrap().pop();
                    }
                    "enter" => self.compute(cx),
                    _ => return,
                }
                self.error.clear();
                cx.notify();
            } else {
                match event.keystroke.key.as_str() {
                    "left" => self.seek(self.requested.saturating_sub(1), cx),
                    "right" => self.seek(
                        (self.requested + 1).min(self.session.request.centers_ms.len() - 1),
                        cx,
                    ),
                    _ => {}
                }
            }
            return;
        };
        let key = &event.keystroke;
        match key.key.as_str() {
            "enter" => self.selection.name = self.editing_name.take().unwrap(),
            "escape" => self.editing_name = None,
            "a" if key.modifiers.control => self.select_name = true,
            "backspace" => {
                if self.select_name {
                    text.clear()
                } else {
                    text.pop();
                }
                self.select_name = false;
            }
            keycode => {
                let insert = if key.modifiers.control && keycode == "v" {
                    cx.read_from_clipboard().and_then(|value| value.text())
                } else if !key.modifiers.control && !key.modifiers.alt {
                    key.key_char.clone()
                } else {
                    None
                };
                if let Some(insert) = insert {
                    if self.select_name {
                        text.clear();
                        self.select_name = false
                    }
                    let remaining = 160_usize.saturating_sub(text.chars().count());
                    text.extend(insert.chars().filter(|c| !c.is_control()).take(remaining));
                }
            }
        }
        cx.notify();
    }
    fn locate(&self, p: Screen) -> Point {
        let (origin, scale) = fit(self.viewport.get(), self.session.size);
        let delta = [f32::from(p.x - origin.x), f32::from(p.y - origin.y)];
        std::array::from_fn(|i| {
            f64::from(delta[i] / scale.max(0.001)).clamp(0., f64::from(self.session.size[i] - 1))
        })
    }
    fn seek(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.requested = index;
        if self.seeking || index == self.index {
            return;
        }
        self.seeking = true;
        self.handle = None;
        let session = self.session.clone();
        let image = cx
            .background_executor()
            .spawn(async move { session.image(index) });
        cx.spawn(async move |view, cx| {
            let image = image.await;
            let _ = view.update(cx, |v, cx| {
                v.seeking = false;
                if v.requested != index {
                    v.seek(v.requested, cx);
                } else {
                    match image {
                        Ok(frame) => {
                            cx.drop_image(std::mem::replace(&mut v.frame, frame), None);
                            v.index = index;
                            v.picked = None;
                            let (anchor, quad) = nearest(&v.selection.keys, index);
                            let row = v.cached.as_ref().and_then(|track| {
                                if track.selection.planar != v.selection.planar
                                    || track.selection.exclude != v.selection.exclude
                                    || nearest(&track.selection.keys, index) != (anchor, quad)
                                {
                                    return None;
                                }
                                if track.selection.stability == v.selection.stability
                                    && let Ok(rows) = &track.rows
                                {
                                    return Some(rows[index]);
                                }
                                track.measured[index]
                            });
                            v.quad = if anchor == index {
                                quad
                            } else {
                                row.map_or(quad, |r| r.corners)
                            };
                            v.borrowed_reference =
                                (anchor != index && row.is_none()).then_some(anchor);
                            v.error.clear();
                        }
                        Err(e) => {
                            v.requested = v.index;
                            v.error = e;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn scrub(&mut self, position: Screen, cx: &mut Context<Self>) {
        let b = self.timeline.get();
        let t = f32::from(position.x - b.origin.x) / f32::from(b.size.width).max(1.);
        let count = self.session.request.centers_ms.len();
        self.seek((t.clamp(0., 1.) * (count - 1) as f32).round() as usize, cx);
    }
    fn compute(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.seeking {
            return;
        }
        if let Some(points) = &self.picked {
            let Ok(quad) = points.as_slice().try_into() else {
                return;
            };
            self.quad = quad;
            self.borrowed_reference = None;
            self.selection.keys.insert(self.index, quad);
            self.picked = None;
            self.rows = None;
        }
        self.busy = true;
        self.cancelled.store(false, Ordering::Relaxed);
        self.done.store(0, Ordering::Relaxed);
        let done = self.done.clone();
        cx.spawn(async move |view, cx| {
            let mut last = 0;
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(120))
                    .await;
                if !matches!(
                    view.update(cx, |v, cx| {
                        let current = v.done.load(Ordering::Relaxed);
                        if current != last {
                            last = current;
                            cx.notify();
                        }
                        v.busy
                    }),
                    Ok(true)
                ) {
                    break;
                }
            }
        })
        .detach();
        self.error.clear();
        let (session, selection, cancelled) = (
            self.session.clone(),
            self.selection.clone(),
            self.cancelled.clone(),
        );
        let previous = self.cached.clone();
        let job = cx.background_executor().spawn(async move {
            session.track(&selection, previous.as_deref(), &cancelled, &done)
        });
        cx.spawn(async move |view, cx| {
            let result = job.await;
            let _ = view.update(cx, |v, cx| {
                v.busy = false;
                match result {
                    Ok(track) => {
                        if v.cancelled.load(Ordering::Relaxed) {
                            v.error = "Tracking canceled.".into();
                        } else {
                            match &track.rows {
                                Ok(rows) => {
                                    v.quad = rows[v.index].corners;
                                    v.borrowed_reference = None;
                                    v.rows = Some(rows.clone());
                                }
                                Err(e) => {
                                    v.rows = None;
                                    v.error = e.clone();
                                }
                            }

                            v.cached = Some(Arc::new(track));
                        }
                    }
                    Err(e) => {
                        v.rows = None;
                        v.error = e;
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dims = self.session.size;
        let frame = self.frame.clone();
        let quad = self.quad;
        let handles = self.picked.clone().unwrap_or_else(|| quad.to_vec());
        let loupes_at = handles.clone();
        let viewport = self.viewport.clone();
        let exclude = self.selection.exclude;
        let track = self.rows.clone();
        let image = canvas(
            move |bounds, _, _| viewport.set(bounds),
            move |bounds, _, window, _| {
                let (origin, scale) = fit(bounds, dims);
                let area = Bounds::new(
                    origin,
                    size(px(dims[0] as f32 * scale), px(dims[1] as f32 * scale)),
                );
                let _ = window.paint_image(area, Default::default(), frame, 0, false);
                if let Some(rows) = track {
                    for corner in 0..4 {
                        stroke(
                            rows.iter()
                                .map(|row| screen(origin, scale, row.corners[corner])),
                            false,
                            0x4ab7c3,
                            window,
                        );
                    }
                }
                stroke(
                    handles.iter().map(|&p| screen(origin, scale, p)),
                    handles.len() == 4,
                    0xffb75d,
                    window,
                );
                for p in handles {
                    let s = screen(origin, scale, p);
                    window.paint_quad(fill(
                        Bounds::new(point(s.x - px(4.), s.y - px(4.)), size(px(8.), px(8.))),
                        rgb(0xffb75d),
                    ));
                }
                if let Some([a, b]) = exclude {
                    stroke(
                        [a, [a[0], b[1]], b, [b[0], a[1]]].map(|p| screen(origin, scale, p)),
                        true,
                        0xf16869,
                        window,
                    );
                }
            },
        )
        .size_full();
        let mut loupes = div().flex().gap_1().min_h(px(54.));
        for p in loupes_at {
            let frame = self.frame.clone();
            loupes = loupes.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, _| {
                        w.with_content_mask(Some(ContentMask { bounds }), |w| {
                            let c = bounds.center();
                            let area = Bounds::new(
                                point(c.x - px(p[0] as f32 * 16.), c.y - px(p[1] as f32 * 16.)),
                                size(px(dims[0] as f32 * 16.), px(dims[1] as f32 * 16.)),
                            );
                            let _ = w.paint_image(area, Default::default(), frame, 0, false);
                            for (x, y) in [(6., 0.), (0., 6.)] {
                                stroke(
                                    [
                                        point(c.x - px(x), c.y - px(y)),
                                        point(c.x + px(x), c.y + px(y)),
                                    ],
                                    false,
                                    0xffb75d,
                                    w,
                                );
                            }
                        })
                    },
                )
                .w(px(70.))
                .h(px(54.)),
            );
        }
        let bar = self.timeline.clone();
        let (count, index, keys) = (
            self.session.request.centers_ms.len(),
            self.index,
            self.selection.keys.keys().copied().collect::<Vec<_>>(),
        );
        let cached = self.cached.clone();
        let selected = self.requested;
        let timeline = canvas(
            move |b, _, _| bar.set(b),
            move |b, _, w, _| {
                w.paint_quad(fill(b, rgb(0x393e45)));
                let x = |i: usize| b.origin.x + b.size.width * (i as f32 / (count - 1) as f32);
                if let Some(track) = cached {
                    let rows = &track.measured;
                    let width = b.size.width / (count - 1) as f32;
                    let mut start = 0;
                    while start < count {
                        if !weak(rows[start]) {
                            start += 1;
                            continue;
                        }
                        let interpolated = rows[start].is_none();
                        let mut end = start + 1;
                        while end < count && weak(rows[end]) && rows[end].is_none() == interpolated
                        {
                            end += 1;
                        }
                        let left = (x(start) - width * 0.5)
                            .max(b.origin.x)
                            .min(b.right() - px(1.));
                        let right = (x(end - 1) + width * 0.5).min(b.right());
                        w.paint_quad(fill(
                            Bounds::new(
                                point(left, b.origin.y),
                                size((right - left).max(px(1.)), b.size.height),
                            ),
                            rgb(if interpolated { 0x96454a } else { 0x805c33 }),
                        ));
                        start = end;
                    }
                    stroke(
                        rows.iter().enumerate().map(|(i, r)| {
                            point(
                                x(i),
                                b.bottom()
                                    - b.size.height
                                        * (r.map_or(0, |v| v.inliers) as f32 / 48.).min(1.),
                            )
                        }),
                        false,
                        0x65c5ac,
                        w,
                    );
                }
                for i in keys {
                    w.paint_quad(fill(
                        Bounds::new(point(x(i) - px(2.), b.origin.y), size(px(4.), px(5.))),
                        rgb(0xffb75d),
                    ));
                }
                stroke(
                    [
                        point(x(selected), b.origin.y),
                        point(x(selected), b.bottom()),
                    ],
                    false,
                    0xffffff,
                    w,
                );
            },
        )
        .size_full();
        let absolute = self.session.request.start_frame as usize + index;
        let status = if self.busy {
            if self.cancelled.load(Ordering::Relaxed) {
                "Stopping tracking...".into()
            } else {
                format!(
                    "Tracking {} / {} frames",
                    self.done.load(Ordering::Relaxed),
                    count
                )
            }
        } else if self.seeking {
            format!(
                "Loading frame {}",
                self.session.request.start_frame as usize + selected
            )
        } else if !self.error.is_empty() {
            self.error.clone()
        } else if let Some(points) = &self.picked {
            if points.len() == 4 {
                "Four corners set · Track to continue · Right-click to undo".into()
            } else {
                format!(
                    "Click corner {} of 4 in order · Right-click to undo",
                    points.len() + 1
                )
            }
        } else if let Some(rows) = &self.rows {
            let r = rows[index];
            if r.inliers == 0 {
                format!("Frame {absolute} · Interpolated through occlusion")
            } else {
                format!(
                    "Frame {absolute} · {} points · {:.2} px error",
                    r.inliers, r.rmse
                )
            }
        } else if self.selection.keys.contains_key(&index) {
            format!("Frame {absolute} · Reference frame")
        } else if self.cached.as_ref().is_some_and(|track| {
            track.measured[index].is_none()
                && track.selection.keys == self.selection.keys
                && track.selection.planar == self.selection.planar
                && track.selection.exclude == self.selection.exclude
                && track.selection.stability == self.selection.stability
        }) {
            format!("Frame {absolute} · No measurement. Set a reference here.")
        } else if let Some(anchor) = self.borrowed_reference {
            format!(
                "Frame {absolute} · Outline from reference {}",
                self.session.request.start_frame as usize + anchor
            )
        } else {
            format!("Frame {absolute} · Adjust the four corners")
        };
        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|v, e, _, cx| v.key(e, cx)))
            .size_full()
            .p_3()
            .gap_2()
            .flex()
            .flex_col()
            .bg(rgb(0x20242a))
            .text_color(rgb(0xefede9))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        button("Transform", !self.selection.planar).on_click(cx.listener(
                            |v, _, _, cx| {
                                if !v.busy {
                                    v.selection.planar = false;
                                    v.invalidate();
                                    cx.notify();
                                }
                            },
                        )),
                    )
                    .child(
                        button("Corner pin", self.selection.planar).on_click(cx.listener(
                            |v, _, _, cx| {
                                if !v.busy {
                                    v.selection.planar = true;
                                    v.invalidate();
                                    cx.notify();
                                }
                            },
                        )),
                    )
                    .child(button("Exclude region", self.excluding).on_click(cx.listener(
                        |v, _, _, cx| {
                            if !v.busy {
                                v.excluding = !v.excluding;
                                v.moving = false;
                                v.picked = None;
                                cx.notify();
                            }
                        },
                    )))
                    .child(button("Clear exclusion", false).on_click(cx.listener(
                        |v, _, _, cx| {
                            if !v.busy {
                                v.selection.exclude = None;
                                v.excluding = false;
                                v.invalidate();
                                cx.notify();
                            }
                        },
                    )))
                    .child(button("Pick four corners", self.picked.is_some()).on_click(cx.listener(
                        |v, _, w, cx| {
                            if !v.busy {
                                v.moving = false;
                                v.picked = if v.picked.is_some() { None } else { Some(Vec::with_capacity(4)) };
                                v.excluding = false;
                                v.error.clear();
                                w.focus(&v.focus);
                                cx.notify();
                            }
                        },
                    ))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("motion-name")
                            .px_2()
                            .py_1()
                            .flex()
                            .gap_1()
                            .cursor_text()
                            .bg(rgb(if self.editing_name.is_some() {
                                0x56422e
                            } else {
                                0x343a40
                            }))
                            .child("Name:")
                            .child(
                                div()
                                    .when(self.editing_name.is_some() && self.select_name, |d| {
                                        d.bg(rgb(0xf6ab55)).text_color(rgb(0x1c2025))
                                    })
                                    .when(self.editing_name.is_some() && !self.select_name, |d| {
                                        d.border_r_1().border_color(rgb(0xf0eee9))
                                    })
                                    .child(self.editing_name.as_ref().unwrap_or(&self.selection.name).clone()),
                            )
                            .on_click(cx.listener(|v, _, w, cx| {
                                if v.editing_name.is_none() {
                                    v.editing_name = Some(v.selection.name.clone());
                                    v.select_name = true;
                                }
                                w.focus(&v.focus);
                                cx.notify();
                            })),
                    )
                    .when(!self.selection.planar, |row| {
                        row.child(div().child("Stabilization")).children(
                            [
                                ("Unfiltered", 0.),
                                ("Light · 0.25 px", 0.25),
                                ("Moderate · 0.5 px", 0.5),
                            ]
                            .into_iter()
                            .map(|(label, value)| {
                                button(label, self.selection.stability == value).on_click(
                                    cx.listener(move |v, _, _, cx| {
                                        if !v.busy && v.selection.stability != value {
                                            v.selection.stability = value;
                                            v.invalidate();
                                            cx.notify();
                                        }
                                    }),
                                )
                            }),
                        )
                    }),
            )
            .child(div().flex().gap_2().items_center()
                .child(button("Move region", self.moving).on_click(cx.listener(|v, _, _, cx| {
                    if !v.busy && !v.seeking {
                        v.moving = !v.moving;
                        v.excluding = false;
                        v.picked = None;
                        v.handle = None;
                        cx.notify();
                    }
                })))
                .child("Drag sensitivity")
                .children([("25%", 25), ("50%", 50), ("100%", 100), ("200%", 200)].into_iter().map(|(label, gain)| {
                    button(label, self.sensitivity == gain).on_click(cx.listener(move |v, _, _, cx| {
                        v.sensitivity = gain;
                        cx.notify();
                    }))
                })))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|v, e: &gpui::MouseDownEvent, w, cx| {
                            if v.busy || v.seeking {
                                return;
                            }
                            let (origin, scale) = fit(v.viewport.get(), v.session.size);
                            let [width, height] = v.session.size;
                            let area = Bounds::new(origin, size(px(width as f32 * scale), px(height as f32 * scale)));
                            if !area.contains(&e.position) { return; }
                            let p = v.locate(e.position);
                            if v.picked.is_some() {
                                let points = v.picked.as_mut().unwrap();
                                if points.len() < 4 {
                                    points.push(p);
                                    v.error.clear();
                                    if let Ok(q) = points.as_slice().try_into()
                                        && !tracker::valid_region(q, v.session.size) {
                                        points.pop();
                                        v.error = "Place the corners in order around a convex area of at least 64 square pixels.".into();
                                    }
                                    w.focus(&v.focus);
                                    cx.notify();
                                }
                            } else if v.excluding {
                                v.selection.exclude = Some([p, p]);
                                v.invalidate();
                                v.handle = Some(Drag::Exclusion);
                                cx.notify();
                            } else if v.moving {
                                if tracker::contains(v.quad, p) {
                                    v.handle = Some(Drag::Region(p, v.quad));
                                }
                            } else {
                                v.handle = (0..4)
                                    .min_by(|&a, &b| {
                                        let distance = |i: usize| {
                                            (v.quad[i][0] - p[0]).hypot(v.quad[i][1] - p[1])
                                        };
                                        distance(a).total_cmp(&distance(b))
                                    })
                                    .filter(|&i| {
                                        (v.quad[i][0] - p[0]).hypot(v.quad[i][1] - p[1])
                                            * f64::from(scale)
                                            < 18.
                                    }).map(|i| Drag::Corner(i, p, v.quad));
                            }
                        }),
                    )
                    .on_mouse_down(MouseButton::Right, cx.listener(|v, _, _, cx| {
                        if let Some(points) = &mut v.picked {
                            points.pop();
                            v.error.clear();
                            cx.notify();
                        }
                    }))
                    .on_mouse_move(cx.listener(|v, e: &gpui::MouseMoveEvent, _, cx| {
                        if !e.dragging() {
                            v.handle = None;
                            return;
                        }
                        let p = v.locate(e.position);
                        if let Some(drag) = &v.handle {
                            let gain = v.sensitivity as f64 / 100.;
                            let delta = |a: Point| [(p[0] - a[0]) * gain, (p[1] - a[1]) * gain];
                            let q = match *drag {
                                Drag::Exclusion => {
                                    if let Some(rect) = &mut v.selection.exclude { rect[1] = p; }
                                    cx.notify();
                                    return;
                                }
                                Drag::Region(a, quad) => shifted(quad, delta(a), v.session.size),
                                Drag::Corner(i, a, mut quad) => {
                                    let d = delta(a);
                                    for k in 0..2 {
                                        quad[i][k] = (quad[i][k] + d[k]).clamp(0., f64::from(v.session.size[k] - 1));
                                    }
                                    quad
                                }
                            };
                            if q != v.quad && tracker::valid_region(q, v.session.size) {
                                v.quad = q;
                                v.borrowed_reference = None;
                                v.selection.keys.insert(v.index, q);
                                v.invalidate();
                                cx.notify();
                            }
                        }
                    }))
                    .on_mouse_up(MouseButton::Left, cx.listener(|v, _, _, _| v.handle = None))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(|v, _, _, _| v.handle = None))
                    .child(image),
            )
            .child(
                div()
                    .flex()
                    .gap_3()
                    .items_center()
                    .child(loupes)
                    .child(div().flex().flex_col().child(status).when(self.cached.is_some(), |labels| {
                        labels.child(div().flex().gap_2().text_xs()
                            .when(self.rows.is_none(), |row| row.child("Last track"))
                            .child(div().text_color(rgb(0x65c5ac)).child("Tracked points"))
                            .child(div().text_color(rgb(0xffb75d)).child("Weak"))
                            .child(div().text_color(rgb(0xf39195)).child("No measurement")))
                    })),
            )
            .when(self.busy, |v| {
                let fraction = self.done.load(Ordering::Relaxed) as f32 / count as f32;
                v.child(canvas(|_, _, _| (), move |b, _, w, _| {
                    w.paint_quad(fill(b, rgb(0x393e45)));
                    w.paint_quad(fill(Bounds::new(b.origin, size(b.size.width * fraction.min(1.), b.size.height)), rgb(0x65c5ac)));
                }).w_full().h(px(4.)))
            })
            .child(
                div()
                    .h(px(25.))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|v, e: &gpui::MouseDownEvent, _, cx| {
                            v.scrubbing = !v.busy;
                            v.scrub(e.position, cx);
                        }),
                    )
                    .on_mouse_move(cx.listener(|v, e: &gpui::MouseMoveEvent, _, cx| {
                        if e.dragging() && v.scrubbing { v.scrub(e.position, cx); }
                    }))
                    .on_mouse_up(MouseButton::Left, cx.listener(|v, _, _, _| v.scrubbing = false))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(|v, _, _, _| v.scrubbing = false))
                    .child(timeline),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        button("Previous", false).on_click(
                            cx.listener(|v, _, _, cx| v.seek(v.requested.saturating_sub(1), cx)),
                        ),
                    )
                    .child(
                        button("Next", false).on_click(cx.listener(|v, _, _, cx| {
                            v.seek(
                                (v.requested + 1).min(v.session.request.centers_ms.len() - 1),
                                cx,
                            )
                        })),
                    )
                    .child(button("Next weak span", false).on_click(cx.listener(|v, _, _, cx| {
                        if let Some(track) = &v.cached {
                            let rows = &track.measured;
                            let mut spans = (0..rows.len()).filter(|&i| weak(rows[i]) && (i == 0 || !weak(rows[i-1])));
                            let next = spans.clone().find(|&i| i > v.requested).or_else(|| spans.next());
                            if let Some(i) = next { v.seek(i, cx); }
                            else { v.error = "No weak spans in this track.".into(); cx.notify(); }
                        }
                    })))
                    .child(button("Set reference frame", false).on_click(cx.listener(
                        |v, _, _, cx| {
                            if !v.busy && !v.seeking && v.picked.is_none() {
                                v.selection.keys.insert(v.index, v.quad);
                                v.borrowed_reference = None;
                                v.invalidate();
                                cx.notify();
                            }
                        },
                    )))
                    .child(div().flex_1())
                    .when(self.busy, |row| row.child(button("Stop", true).on_click(cx.listener(|v, _, _, cx| {
                        v.cancelled.store(true, Ordering::Relaxed); cx.notify();
                    }))))
                    .child(button("Cancel", false).on_click(|_, w, _| w.remove_window()))
                    .child(
                        button("Track", self.rows.is_none())
                            .on_click(cx.listener(|v, _, _, cx| v.compute(cx))),
                    )
                    .child(button("Apply", self.rows.is_some()).on_click(cx.listener(
                        |v, _, w, _| {
                            if !v.busy && !v.seeking && v.picked.is_none()
                                && v.rows.is_some() && let Some(track) = &v.cached
                            {
                                if let Some(name) = v.editing_name.take() {
                                    v.selection.name = name;
                                }
                                *v.result.borrow_mut() = v.session.record(track, &v.selection.name);
                                w.remove_window();
                            }
                        },
                    ))),
            )
    }
}
pub(super) fn edit(session: Arc<Session>, frame: Arc<RenderImage>) -> Result<Value, String> {
    let result: Output = Rc::new(RefCell::new(Ok(Value::Null)));
    let output = result.clone();
    let [w, h] = session.size.map(f64::from);
    let quad = [
        [0.24 * w, 0.24 * h],
        [0.76 * w, 0.24 * h],
        [0.76 * w, 0.76 * h],
        [0.24 * w, 0.76 * h],
    ];
    let index = session.request.reference;
    Application::new().run(move |cx: &mut App| {
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(960.), px(680.)),
                cx,
            ))),
            ..Default::default()
        };
        let selection = Selection {
            keys: BTreeMap::from([(index, quad)]),
            planar: session.request.planar,
            stability: session.request.stability.unwrap_or(0.25),
            name: session.request.name.clone(),
            exclude: None,
        };
        let result = output.clone();
        let opened = cx.open_window(options, move |w, cx| {
            w.set_window_title("Hephaestus · Motion");
            cx.new(|ctx| {
                let focus = ctx.focus_handle();
                w.focus(&focus);
                View {
                    session,
                    frame,
                    quad,
                    borrowed_reference: None,
                    index,
                    selection,
                    rows: None,
                    viewport: Default::default(),
                    timeline: Default::default(),
                    handle: None,
                    moving: false,
                    sensitivity: 100,
                    cached: None,
                    requested: index,
                    seeking: false,
                    scrubbing: false,
                    picked: None,
                    excluding: false,
                    busy: false,
                    cancelled: Default::default(),
                    done: Default::default(),
                    error: String::new(),
                    focus,
                    editing_name: None,
                    select_name: false,
                    result,
                }
            })
        });
        match opened {
            Ok(_) => hephaestus_frame::activate(cx),
            Err(e) => {
                *output.borrow_mut() = Err(e.to_string());
                cx.quit();
            }
        }
    });
    result.replace(Ok(Value::Null))
}
