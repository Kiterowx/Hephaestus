use super::{
    Curve, Mode,
    sample::{self, Samples},
};
use gpui::{
    App, Application, Bounds, Context, FocusHandle, KeyDownEvent, MouseButton, PathBuilder,
    PathPromptOptions, Pixels, RenderImage, Window, WindowBounds, WindowOptions, canvas, div, fill,
    point, prelude::*, px, rgb, size,
};
use hephaestus_ass::Renderer;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    fs::File,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

#[derive(Deserialize)]
pub struct Input {
    head: String,
    keep: String,
    strip: String,
    marker: String,
    line_start: i64,
    scale: f64,
    script_size: Option<[u32; 2]>,
    #[serde(default)]
    track_data: String,
    use_tracking: bool,
    remove_existing: bool,
}
type Point = [f64; 2];
type Output = Rc<RefCell<Result<Value, String>>>;
struct Overlay {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    image: Arc<RenderImage>,
}
struct View {
    pipe: File,
    samples: Samples,
    curve: Curve,
    input: Input,
    base: Point,
    offsets: Option<Vec<Point>>,
    dims: [u32; 2],
    frame: Arc<RenderImage>,
    index: usize,
    renderer: Option<Renderer>,
    overlay: Option<Overlay>,
    show: bool,
    graph: Arc<Vec<f64>>,
    tags: String,
    focus: FocusHandle,
    field: Option<(usize, String)>,
    busy: bool,
    cancelled: Arc<AtomicBool>,
    pending: Rc<RefCell<Option<mpsc::Receiver<()>>>>,
    error: String,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    timeline: Rc<Cell<Bounds<Pixels>>>,
    output: Output,
}
const NAMES: [&str; 9] = [
    "Radius (px)",
    "Maximum blur",
    "Exponent",
    "Quantization",
    "Smoothing (frames)",
    "Minimum run (frames)",
    "Transition (ms)",
    "Sample X (ASS)",
    "Sample Y (ASS)",
];
const INCREMENTS: [f64; 9] = [1., 0.25, 0.05, 0.05, 1., 1., 5., 1., 1.];

fn parse_position(
    data: &str,
    n: usize,
    first: u32,
    reference: usize,
    dims: [u32; 2],
) -> Result<Vec<Point>, String> {
    let data = data.trim_start_matches('\u{feff}');
    let json = if data.trim_start().starts_with('{') {
        Some(serde_json::from_str::<Value>(data).map_err(|e| e.to_string())?)
    } else {
        None
    };
    let text = json
        .as_ref()
        .and_then(|v| v.get("ae"))
        .and_then(Value::as_str)
        .unwrap_or(data);
    let mut rows = Vec::new();
    let mut section = false;
    let mut source_size = dims;
    for line in text.lines() {
        let parts: Vec<_> = line.split_whitespace().collect();
        if parts.is_empty() {
            if !rows.is_empty() {
                break;
            }
            continue;
        }
        if !section {
            if let ["Source", axis @ ("Width" | "Height"), value] = parts.as_slice() {
                source_size[usize::from(*axis == "Height")] = value
                    .parse::<u32>()
                    .ok()
                    .filter(|&v| v > 0)
                    .ok_or("Invalid After Effects source dimensions.")?;
            }
            section = parts == ["Position"] || parts == ["Transform", "Position"];
            continue;
        }
        if parts[0] == "Frame" {
            continue;
        }
        if parts.len() < 3 {
            break;
        }
        let frame = parts[0]
            .parse::<i32>()
            .map_err(|_| "Invalid After Effects frame index.")?;
        if rows.last().is_some_and(|&(prev, _)| frame != prev + 1) {
            return Err("The track skips one or more frames.".into());
        }
        let mut q = [0.; 2];
        for j in 0..2 {
            q[j] = parts[j + 1]
                .parse::<f64>()
                .map_err(|_| "Invalid After Effects coordinate.")?;
            if !q[j].is_finite() {
                return Err("Invalid After Effects coordinate.".into());
            }
        }
        rows.push((frame, q));
    }
    let start = if let Some(record) = &json {
        let origin = record
            .get("start_frame")
            .and_then(Value::as_u64)
            .ok_or("The track has no start frame.")?;
        (first as u64)
            .checked_sub(origin)
            .ok_or("The selection starts before the track.")? as usize
    } else {
        if rows.len() != n {
            return Err("The After Effects track must cover the line's exact frame range.".into());
        }
        0
    };
    let selected = rows
        .get(start..start + n)
        .ok_or("The track ends before the line does.")?;
    let base = selected[reference].1;
    Ok(selected
        .iter()
        .map(|(_, p)| {
            std::array::from_fn(|i| {
                (p[i] - base[i]) * f64::from(dims[i]) / f64::from(source_size[i])
            })
        })
        .collect())
}
fn button(text: &'static str, active: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(text)
        .px_2()
        .py_1()
        .rounded_md()
        .bg(rgb(if active { 0x86562a } else { 0x373d44 }))
        .cursor_pointer()
        .child(text)
}
fn fit(b: Bounds<Pixels>, dims: [u32; 2]) -> (gpui::Point<Pixels>, f32) {
    let s =
        (f32::from(b.size.width) / dims[0] as f32).min(f32::from(b.size.height) / dims[1] as f32);
    (
        point(
            b.center().x - px(dims[0] as f32 * s / 2.),
            b.center().y - px(dims[1] as f32 * s / 2.),
        ),
        s,
    )
}
impl View {
    fn video_per_unit(&self, axis: usize) -> f64 {
        f64::from(self.dims[axis]) / f64::from(self.input.script_size.unwrap_or(self.dims)[axis])
    }
    fn value(&self, i: usize) -> f64 {
        match i {
            0 => self.samples.radius as f64,
            1 => self.curve.max_blur / self.input.scale,
            2 => self.curve.gamma,
            3 => self.curve.step / self.input.scale,
            4 => self.curve.smooth as f64,
            5 => self.curve.min_run as f64,
            6 => self.curve.transition_ms as f64,
            _ => self.point(self.index)[i - 7] / self.video_per_unit(i - 7),
        }
    }
    fn change(&mut self, i: usize, v: f64) {
        if !v.is_finite() {
            return;
        }
        match i {
            0 => {
                self.samples.radius =
                    v.round().clamp(2., self.dims[0].max(self.dims[1]) as f64) as i32;
                self.invalidate();
                return;
            }
            1 => self.curve.max_blur = v.max(0.) * self.input.scale,
            2 => self.curve.gamma = v.max(0.001),
            3 => self.curve.step = v.max(0.) * self.input.scale,
            4 => self.curve.smooth = v.round().max(1.) as usize,
            5 => self.curve.min_run = v.round().max(1.) as usize,
            6 => self.curve.transition_ms = v.round().clamp(0., i32::MAX as f64) as i64,
            _ => {
                let axis = i - 7;
                let coordinate =
                    (v * self.video_per_unit(axis)).clamp(0., f64::from(self.dims[axis] - 1));
                self.base[axis] += coordinate - self.point(self.index)[axis];
                self.invalidate();
                return;
            }
        }
        self.refresh();
    }
    fn invalidate(&mut self) {
        self.curve.variance.clear();
        self.tags.clear();
        self.graph = Default::default();
        self.update_overlay();
    }
    fn update_overlay(&mut self) {
        self.overlay = None;
        if !self.show {
            return;
        }
        let Some(renderer) = self.renderer.as_mut() else {
            return;
        };
        let event = if self.input.remove_existing {
            &self.input.strip
        } else {
            &self.input.keep
        };
        let ass = format!(
            "{}{}",
            self.input.head,
            event.replacen(&self.input.marker, &self.tags, 1)
        );
        let t = self.input.line_start
            + self.curve.times_ms[self.index].clamp(0, self.curve.duration_ms.saturating_sub(1));
        match renderer.render(&ass, t) {
            Ok(Some(o)) => {
                let (x, y, w, h) = (o.x, o.y, o.width, o.height);
                match o.into_image() {
                    Ok(image) => self.overlay = Some(Overlay { x, y, w, h, image }),
                    Err(err) => self.error = err,
                }
            }
            Ok(None) => {}
            Err(err) => self.error = err,
        }
    }
    fn refresh(&mut self) {
        if !self.curve.variance.is_empty() {
            match self.curve.curve() {
                Ok((tags, graph)) => {
                    self.tags = tags;
                    self.graph = Arc::new(graph);
                    self.error.clear();
                }
                Err(e) => {
                    self.tags.clear();
                    self.graph = Default::default();
                    self.error = e;
                }
            }
        }
        self.update_overlay();
    }
    fn point(&self, i: usize) -> Point {
        let d = if self.input.use_tracking {
            self.offsets.as_ref().map(|v| v[i]).unwrap_or([0.; 2])
        } else {
            [0.; 2]
        };
        [self.base[0] + d[0], self.base[1] + d[1]]
    }
    fn set_track(&mut self, text: &str) {
        match parse_position(
            text,
            self.curve.times_ms.len(),
            self.samples.first,
            (self.samples.reference - self.samples.first) as usize,
            self.dims,
        ) {
            Ok(values) => {
                self.offsets = Some(values);
                self.input.use_tracking = true;
                self.error.clear();
                self.invalidate();
            }
            Err(e) => self.error = e,
        }
    }
    fn import(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let files = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose an After Effects track or a Motion JSON file".into()),
        });
        cx.spawn(async move |view, cx| {
            if let Ok(Ok(Some(files))) = files.await
                && let Some(p) = files.first()
            {
                let data = std::fs::read_to_string(p);
                let _ = view.update(cx, |v, cx| {
                    match data {
                        Ok(text) => v.set_track(&text),
                        Err(e) => v.error = e.to_string(),
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }
    fn commit_field(&mut self) {
        if let Some((index, text)) = self.field.take()
            && let Ok(value) = text.replace(',', ".").parse::<f64>()
        {
            self.change(index, value);
        }
    }
    fn measure(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.commit_field();
        if self.input.use_tracking && self.offsets.is_none() {
            self.error = "Import a position track.".into();
            cx.notify();
            return;
        }
        self.samples.points = (0..self.curve.times_ms.len())
            .map(|i| self.point(i))
            .collect();
        let Ok(mut pipe) = self.pipe.try_clone() else {
            self.error = "Could not open the video channel.".into();
            return;
        };
        let samples = self.samples.clone();
        let n = samples.points.len();
        self.busy = true;
        let (done, pending) = mpsc::channel();
        *self.pending.borrow_mut() = Some(pending);
        let cancelled = self.cancelled.clone();
        let result = cx.background_executor().spawn(async move {
            let result = samples.measure(&mut pipe, n, || cancelled.load(Ordering::Relaxed));
            let _ = done.send(());
            result
        });
        cx.spawn(async move |view, cx| {
            let result = result.await;
            let _ = view.update(cx, |v, cx| {
                v.busy = false;
                match result {
                    Ok(values) => {
                        v.curve.variance = values;
                        v.refresh();
                    }
                    Err(e) => v.error = e,
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn seek(&mut self, index: usize) {
        if self.busy || index == self.index {
            return;
        }
        match sample::frame(&mut self.pipe, self.samples.first + index as u32)
            .and_then(|f| f.render_image())
        {
            Ok(image) => {
                self.index = index;
                self.frame = image;
                self.update_overlay();
            }
            Err(e) => self.error = e,
        }
    }
    fn key(&mut self, e: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some((i, s)) = &mut self.field else {
            return;
        };
        let k = &e.keystroke;
        match k.key.as_str() {
            "enter" => {
                let i = *i;
                let value = s.replace(',', ".").parse::<f64>();
                self.field = None;
                if let Ok(v) = value {
                    self.change(i, v);
                }
            }
            "escape" => self.field = None,
            "backspace" => {
                s.pop();
            }
            _ => {
                let text = if k.modifiers.control && k.key == "v" {
                    cx.read_from_clipboard().and_then(|v| v.text())
                } else if !k.modifiers.control {
                    k.key_char.clone()
                } else {
                    None
                };
                if let Some(ch) = text
                    && s.len() + ch.len() <= 32
                    && ch.chars().all(|c| c.is_ascii_digit() || ".,-".contains(c))
                {
                    s.push_str(&ch);
                }
            }
        }
        cx.notify();
    }
}
impl Render for View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rect = self.bounds.clone();
        let dims = self.dims;
        let image = self.frame.clone();
        let overlay = self
            .overlay
            .as_ref()
            .map(|o| (o.x, o.y, o.w, o.h, o.image.clone()));
        let point_bg = self.point(self.index);
        let radius = self.samples.radius as f32;
        let video = canvas(
            move |b, _, _| rect.set(b),
            move |b, _, win, _| {
                let (o, s) = fit(b, dims);
                let bounds = Bounds::new(o, size(px(dims[0] as f32 * s), px(dims[1] as f32 * s)));
                let _ = win.paint_image(bounds, Default::default(), image, 0, false);
                if let Some((x, y, w, h, image)) = overlay {
                    let pos = point(o.x + px(x as f32 * s), o.y + px(y as f32 * s));
                    let _ = win.paint_image(
                        Bounds::new(pos, size(px(w as f32 * s), px(h as f32 * s))),
                        Default::default(),
                        image,
                        0,
                        false,
                    );
                }
                let x = o.x + px(point_bg[0] as f32 * s);
                let y = o.y + px(point_bg[1] as f32 * s);
                let r = px(radius * s);
                let mut p = PathBuilder::stroke(px(1.5));
                p.move_to(point(x - r, y - r));
                p.line_to(point(x + r, y - r));
                p.line_to(point(x + r, y + r));
                p.line_to(point(x - r, y + r));
                p.close();
                if let Ok(p) = p.build() {
                    win.paint_path(p, rgb(0xffbd6a));
                }
            },
        )
        .size_full();
        let grid = self.timeline.clone();
        let graph = self.graph.clone();
        let times = self.curve.times_ms.clone();
        let index = self.index;
        let graph_el = canvas(
            move |b, _, _| grid.set(b),
            move |b, _, win, _| {
                win.paint_quad(fill(b, rgb(0x292e34)));
                let peak = graph.iter().copied().fold(0.1, f64::max);
                let span = (times[times.len() - 1] - times[0]).max(1) as f32;
                let x =
                    |i: usize| b.origin.x + b.size.width * ((times[i] - times[0]) as f32 / span);
                let mut p = PathBuilder::stroke(px(2.));
                for (i, v) in graph.iter().enumerate() {
                    let q = point(
                        x(i),
                        b.bottom() - px(2.) - (b.size.height - px(4.)) * (*v / peak) as f32,
                    );
                    if i == 0 {
                        p.move_to(q);
                    } else {
                        p.line_to(q);
                    }
                }
                if graph.len() > 1
                    && let Ok(p) = p.build()
                {
                    win.paint_path(p, rgb(0xf2a75d));
                }
                win.paint_quad(fill(
                    Bounds::new(point(x(index), b.origin.y), size(px(1.), b.size.height)),
                    rgb(0xebede9),
                ));
            },
        )
        .size_full();
        let mut controls = div()
            .id("blur-controls")
            .w(px(256.))
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        for (i, label) in NAMES.iter().enumerate() {
            let editing = self.field.as_ref().filter(|(n, _)| *n == i);
            let value = editing.map_or_else(
                || {
                    format!("{:.3}", self.value(i))
                        .trim_end_matches('0')
                        .trim_end_matches('.')
                        .to_owned()
                },
                |(_, s)| format!("{s}▏"),
            );
            let adjust = |text: &'static str, d: f64| {
                div()
                    .id((text, i))
                    .px_2()
                    .cursor_pointer()
                    .child(text)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if !v.busy {
                            v.commit_field();
                            v.change(i, v.value(i) + d * INCREMENTS[i]);
                            cx.notify();
                        }
                    }))
            };
            controls = controls.child(
                div()
                    .flex()
                    .gap_1()
                    .items_center()
                    .child(div().flex_1().child(*label))
                    .child(adjust("−", -1.))
                    .child(
                        div()
                            .id(("number", i))
                            .min_w(px(42.))
                            .bg(rgb(0x333940))
                            .text_center()
                            .cursor_pointer()
                            .child(value)
                            .on_click(cx.listener(move |v, _, w, cx| {
                                if !v.busy {
                                    v.commit_field();
                                    v.field = Some((i, String::new()));
                                    w.focus(&v.focus);
                                    cx.notify();
                                }
                            })),
                    )
                    .child(adjust("+", 1.)),
            );
        }
        controls = controls
            .child(
                button("Discrete", matches!(self.curve.mode, Mode::Discrete)).on_click(
                    cx.listener(|v, _, _, cx| {
                        if !v.busy {
                            v.curve.mode = Mode::Discrete;
                            v.refresh();
                            cx.notify();
                        }
                    }),
                ),
            )
            .child(
                button("Continuous", matches!(self.curve.mode, Mode::Continuous)).on_click(
                    cx.listener(|v, _, _, cx| {
                        if !v.busy {
                            v.curve.mode = Mode::Continuous;
                            v.refresh();
                            cx.notify();
                        }
                    }),
                ),
            )
            .child(
                button("Replace existing blur", self.input.remove_existing).on_click(cx.listener(
                    |v, _, _, cx| {
                        v.input.remove_existing = !v.input.remove_existing;
                        v.update_overlay();
                        cx.notify();
                    },
                )),
            )
            .child(
                button("Show sign", self.show).on_click(cx.listener(|v, _, _, cx| {
                    v.show = !v.show;
                    v.update_overlay();
                    cx.notify();
                })),
            )
            .child(
                button("Follow position track", self.input.use_tracking).on_click(cx.listener(
                    |v, _, _, cx| {
                        if !v.busy {
                            v.input.use_tracking = !v.input.use_tracking;
                            v.invalidate();
                            cx.notify();
                        }
                    },
                )),
            )
            .child(button("Import track", false).on_click(cx.listener(|v, _, _, cx| v.import(cx))))
            .child(
                button("Paste track", false).on_click(cx.listener(|v, _, _, cx| {
                    if !v.busy
                        && let Some(s) = cx.read_from_clipboard().and_then(|v| v.text())
                    {
                        v.set_track(&s);
                        cx.notify();
                    }
                })),
            );
        div().size_full().p_3().gap_2().flex().flex_col().bg(rgb(0x20242a)).text_color(rgb(0xefede9)).track_focus(&self.focus)
          .on_key_down(cx.listener(|v,e,_,cx|v.key(e,cx)))
          .child(div().flex_1().min_h_0().flex().gap_3().child(div().flex_1().overflow_hidden().on_mouse_down(MouseButton::Left,cx.listener(|v,e:&gpui::MouseDownEvent,_,cx|{
            if v.busy{return;}let(o,s)=fit(v.bounds.get(),v.dims);
            let q=[f32::from(e.position.x-o.x)/s,f32::from(e.position.y-o.y)/s];let old=v.point(v.index);
            if (0..2).all(|i|q[i]>=0.&&q[i]<v.dims[i] as f32){for i in 0..2{v.base[i]+=f64::from(q[i])-old[i];}v.invalidate();cx.notify();}
          })).child(video)).child(controls))
          .child(div().h(px(64.)).cursor_pointer().on_mouse_down(MouseButton::Left,cx.listener(|v,e:&gpui::MouseDownEvent,_,cx|{
            let b=v.timeline.get();let t=(f32::from(e.position.x-b.origin.x)/f32::from(b.size.width).max(1.)).clamp(0.,1.);
            let times=&v.curve.times_ms;let at=times[0]+((times[times.len()-1]-times[0]) as f32*t).round() as i64;
            let i=times.partition_point(|v|*v<at).min(times.len()-1);v.seek(i);cx.notify();
          })).child(graph_el))
          .child(div().flex().gap_2().items_center().child(div().flex_1().child(if self.busy{"Measuring sharpness…".into()}else if !self.error.is_empty(){self.error.clone()}else{format!("f{} · ({:.1}, {:.1})",self.samples.first+self.index as u32,point_bg[0],point_bg[1])}))
            .child(button("Cancel",false).on_click(|_,w,_|w.remove_window()))
            .child(button("Measure",self.tags.is_empty()).on_click(cx.listener(|v,_,_,cx|v.measure(cx))))
            .child(button("Apply",!self.busy && !self.tags.is_empty()).on_click(cx.listener(|v,_,w,_|{if !v.busy { v.commit_field(); } if !v.busy && !v.tags.is_empty(){
                *v.output.borrow_mut()=Ok(json!({"transform":v.tags,"settings":{
                    "radius":v.samples.radius,"max_blur":v.value(1),"curve":v.curve.gamma,"quant_step":v.value(3),"smooth":v.curve.smooth,"min_run":v.curve.min_run,"trans_ms":v.curve.transition_ms,
                    "mode":if matches!(v.curve.mode,Mode::Continuous){"Continuous (per-frame \\t)"}else{"Discrete (RLE transitions)"},"remove_existing":v.input.remove_existing,"use_tracking":v.input.use_tracking
                }}));w.remove_window();
            }}))))
    }
}
pub(super) fn edit(mut pipe: File, mut curve: Curve, input: Input) -> Result<Value, String> {
    let samples = curve.samples.take().ok_or("Choose a sample point.")?;
    let n = curve.times_ms.len();
    let index = samples
        .reference
        .checked_sub(samples.first)
        .ok_or("The reference frame falls outside the line.")? as usize;
    if index >= n
        || samples.points.len() != n
        || input.scale <= 0.
        || curve.duration_ms <= 0
        || input.script_size.is_some_and(|size| size.contains(&0))
    {
        return Err("Invalid blur frame range.".into());
    }
    let bg = sample::frame(&mut pipe, samples.reference)?;
    let dims = [bg.width, bg.height];
    let frame = bg.render_image()?;
    let result: Output = Rc::new(RefCell::new(Ok(Value::Null)));
    let output = result.clone();
    let cancelled = Arc::new(AtomicBool::new(false));
    let worker_flag = cancelled.clone();
    let pending = Rc::new(RefCell::new(None));
    let worker_pending = pending.clone();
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
                size(px(960.), px(640.)),
                cx,
            ))),
            ..Default::default()
        };
        let saved = output.clone();
        let opened = cx.open_window(options, move |window, cx| {
            window.set_window_title("Hephaestus · Blur");
            cx.new(|c| {
                let renderer = Renderer::installed(dims[0], dims[1]);
                let mut error = renderer
                    .as_ref()
                    .err()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                let offsets = if input.track_data.trim().is_empty() {
                    None
                } else {
                    parse_position(&input.track_data, n, samples.first, index, dims)
                        .map_err(|message| error = message)
                        .ok()
                };
                let mut v = View {
                    pipe,
                    base: samples.points[index],
                    samples,
                    curve,
                    input,
                    offsets,
                    dims,
                    frame,
                    index,
                    renderer: renderer.ok(),
                    overlay: None,
                    show: true,
                    graph: Default::default(),
                    tags: String::new(),
                    focus: c.focus_handle(),
                    field: None,
                    busy: false,
                    cancelled: worker_flag,
                    pending: worker_pending,
                    error,
                    bounds: Default::default(),
                    timeline: Default::default(),
                    output: saved,
                };
                v.update_overlay();
                v
            })
        });
        match opened {
            Ok(_) => cx.activate(true),
            Err(e) => {
                *output.borrow_mut() = Err(e.to_string());
                cx.quit();
            }
        }
    });
    cancelled.store(true, Ordering::Relaxed);
    if let Some(pending) = pending.borrow_mut().take() {
        let _ = pending.recv();
    }
    result.replace(Ok(Value::Null))
}
