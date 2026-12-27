mod controls;
mod selection;

use super::button;
use gpui::{
    App, Application, Bounds, Context, MouseButton, Pixels, RenderImage, Window, WindowBounds,
    WindowOptions, canvas, div, point, prelude::*, px, relative, rgb, size,
};
use hephaestus_frame::number::{NumberState, number_key};
use hephaestus_mask::{
    Editor, Progress,
    lasso::{EditMode, Lasso, LiveWire},
};
use image::{Frame, GrayImage, Luma, Rgba, RgbaImage};
use serde_json::Value;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

type ResultValue = Rc<RefCell<Result<Option<Value>, String>>>;

#[derive(Copy, Clone, PartialEq)]
enum Tool {
    AddPoint,
    RemovePoint,
    Box,
    Brush,
    Erase,
    InkAdd,
    InkErase,
    Node,
    Lasso,
    Compare,
    Patch,
    Original,
}

#[derive(Clone)]
struct Change {
    mask: GrayImage,
    ink: Option<GrayImage>,
    points: Vec<[i32; 3]>,
    bounds: Option<[i32; 4]>,
    ink_edited: bool,
    ink_sensitivity: u8,
    classic_ink: bool,
    sensitivity: Option<u8>,
}

struct View {
    data: Option<Editor>,
    active: usize,
    tool: Tool,
    last_selection: Tool,
    radius: i32,
    hardness: u8,
    snap: bool,
    lasso: Lasso,
    wire: LiveWire,
    trace: selection::Trace,
    lasso_mode: EditMode,
    edge_width: u32,
    straight: bool,
    long_arc: bool,
    camera: selection::Camera,
    pan: Option<(gpui::Point<Pixels>, [f32; 2])>,
    advanced: bool,
    numbers: NumberState,
    number_preview: Option<(&'static str, f64)>,
    nodes: Vec<Vec<[f64; 2]>>,
    held: Option<(usize, usize)>,
    start: Option<[i32; 2]>,
    last: Option<[i32; 2]>,
    split: f32,
    image: Arc<RenderImage>,
    original: Option<Arc<RenderImage>>,
    dirty: bool,
    canvas_bounds: Rc<Cell<Bounds<Pixels>>>,
    history: Vec<(Vec<Change>, Vec<Change>)>,
    focus: gpui::FocusHandle,
    mode: &'static str,
    error: Option<String>,
    outcome: ResultValue,
    progress: Arc<Progress>,
    working: Option<(&'static str, Instant)>,
    job: u64,
}

fn frame_image(data: &Editor, i: usize, tool: Tool) -> Arc<RenderImage> {
    let r = &data.regions[i];
    let (w, h) = data.frame.dimensions();
    let out = RgbaImage::from_fn(w, h, |x, y| {
        let opacity = f32::from(r.mask.get_pixel(x, y)[0]) / 255.;
        let source = data.frame.get_pixel(x, y);
        let rgb = match tool {
            Tool::Original => source.0,
            Tool::Patch => {
                if let Some(layer) = r.rendered.as_ref().and_then(|p| p.layer.as_ref())
                    && r.patch.is_some()
                    && x >= layer.x
                    && y >= layer.y
                    && x - layer.x < layer.width
                    && y - layer.y < layer.height
                {
                    let i = 4 * ((y - layer.y) * layer.width + x - layer.x) as usize;
                    let a = u32::from(layer.bgra[i + 3]);
                    std::array::from_fn(|c| {
                        ((u32::from(source[c]) * (255 - a)
                            + u32::from(layer.bgra[i + 2 - c]) * a
                            + 127)
                            / 255) as u8
                    })
                } else {
                    source.0
                }
            }
            Tool::Compare => r.repaired.as_ref().map_or(source.0, |p| p[(x, y)].0),
            _ if r.ink.as_ref().is_some_and(|ink| ink[(x, y)][0] > 0) => [210, 68, 94],
            _ if opacity > 0. => std::array::from_fn(|c| {
                (f32::from(source[c]) * (1. - opacity * 0.5) + [54., 178., 130.][c] * opacity * 0.5)
                    .round() as u8
            }),
            _ => source.0,
        };
        Rgba([rgb[2], rgb[1], rgb[0], 255])
    });
    Arc::new(RenderImage::new([Frame::new(out)]))
}

impl View {
    fn refresh(&mut self) {
        if let Some(data) = &self.data {
            self.dirty = false;
            self.image = frame_image(data, self.active, self.tool);
            if matches!(self.tool, Tool::Compare | Tool::Patch) {
                self.original
                    .get_or_insert_with(|| frame_image(data, self.active, Tool::Original));
            } else {
                self.original = None;
            }
        }
    }

    fn load_nodes(&mut self) {
        self.held = None;
        self.nodes.clear();
        if self.tool == Tool::Node {
            let mask = &self.data.as_ref().unwrap().regions[self.active].mask;
            match hephaestus_mask::contour(mask).and_then(|s| hephaestus_mask::guide::paths(&s, 1))
            {
                Ok(p) => self.nodes = p,
                Err(e) => self.error = Some(e),
            }
        }
    }

    fn snapped(&self, p: [i32; 2]) -> [i32; 2] {
        if !self.snap
            || !matches!(
                self.tool,
                Tool::Node | Tool::Box | Tool::Brush | Tool::Erase
            )
        {
            return p;
        }
        let f = &self.data.as_ref().unwrap().frame;
        let mut best = p;
        let mut top = 24.;
        for y in (p[1] - 6).max(1)..=(p[1] + 6).min(f.height() as i32 - 2) {
            for x in (p[0] - 6).max(1)..=(p[0] + 6).min(f.width() as i32 - 2) {
                let luma = |x: i32, y: i32| {
                    let c = f[(x as u32, y as u32)];
                    (0.2126 * f64::from(c[0]))
                        + (0.7152 * f64::from(c[1]))
                        + (0.0722 * f64::from(c[2]))
                };
                let slope =
                    (luma(x + 1, y) - luma(x - 1, y)).hypot(luma(x, y + 1) - luma(x, y - 1));
                let score = slope / (1. + 0.12 * f64::from(x - p[0]).hypot(f64::from(y - p[1])));
                if score > top {
                    top = score;
                    best = [x, y];
                }
            }
        }
        best
    }

    fn coordinate(&self, p: gpui::Point<Pixels>) -> Option<[i32; 2]> {
        let (w, h) = self.data.as_ref()?.frame.dimensions();
        let (origin, scale) = self.camera.fit(self.canvas_bounds.get(), w, h);
        if scale <= 0. {
            return None;
        }
        let x = (f32::from(p.x - origin.x) / scale).floor() as i32;
        let y = (f32::from(p.y - origin.y) / scale).floor() as i32;
        ((0..w as i32).contains(&x) && (0..h as i32).contains(&y)).then_some([x, y])
    }

    fn remember(&mut self) {
        self.remember_change(None);
    }

    fn remember_change(&mut self, sensitivity: Option<u8>) {
        let change = self.snapshot(sensitivity);
        self.save_change(change);
    }

    fn snapshot(&self, sensitivity: Option<u8>) -> Change {
        let data = self.data.as_ref().unwrap();
        let r = &data.regions[self.active];
        Change {
            mask: r.mask.clone(),
            ink: r.ink.clone(),
            points: r.prompts.clone(),
            bounds: r.bounds,
            ink_edited: r.ink_edited,
            ink_sensitivity: data.sensitivity,
            classic_ink: data.profile == "autogrask-classic",
            sensitivity,
        }
    }

    fn invalidate_other_regions(&mut self) {
        for (i, region) in self.data.as_mut().unwrap().regions.iter_mut().enumerate() {
            if i == self.active {
                continue;
            }
            if !region.ink_edited {
                region.ink = None;
            }
            region.invalidate_patch();
        }
    }

    fn save_change(&mut self, change: Change) {
        let bytes = change.mask.len() + change.ink.as_ref().map_or(0, |m| m.len());
        let slots = (64 * 1024 * 1024 / bytes.max(1)).clamp(1, 16);
        let (past, future) = &mut self.history[self.active];
        while past.len() >= slots {
            past.remove(0);
        }
        past.push(change);
        future.clear();
    }

    fn history(&mut self, redo: bool) {
        if self.unfinished() {
            if !redo {
                self.undo_anchor();
            }
            return;
        }
        let (past, future) = &mut self.history[self.active];
        let (from, to) = if redo { (future, past) } else { (past, future) };
        if let Some(last) = from.pop() {
            let data = self.data.as_mut().unwrap();
            let classic_ink = data.profile == "autogrask-classic";
            let same_ink = last.ink_sensitivity == last.sensitivity.unwrap_or(data.sensitivity)
                && last.classic_ink == classic_ink;
            let r = &mut data.regions[self.active];
            let active = Change {
                mask: std::mem::replace(&mut r.mask, last.mask),
                ink: std::mem::replace(
                    &mut r.ink,
                    if same_ink || last.ink_edited {
                        last.ink
                    } else {
                        None
                    },
                ),
                points: std::mem::replace(&mut r.prompts, last.points),
                bounds: std::mem::replace(&mut r.bounds, last.bounds),
                ink_edited: std::mem::replace(&mut r.ink_edited, last.ink_edited),
                ink_sensitivity: data.sensitivity,
                classic_ink,
                sensitivity: last
                    .sensitivity
                    .map(|old| std::mem::replace(&mut data.sensitivity, old)),
            };
            to.push(active);
            r.invalidate_patch();
            if last.sensitivity.is_some() {
                self.invalidate_other_regions();
            }
            self.load_nodes();
            self.refresh();
        }
    }

    fn brush(&mut self, from: [i32; 2], to: [i32; 2]) {
        let r = &mut self.data.as_mut().unwrap().regions[self.active];
        let (w, h) = r.mask.dimensions();
        let ink = matches!(self.tool, Tool::InkAdd | Tool::InkErase);
        if ink {
            r.ink_edited = true;
        } else if !r.ink_edited {
            r.ink = None;
        }
        if ink && r.ink.is_none() {
            r.ink = Some(GrayImage::new(w, h));
        }
        let d = [to[0] - from[0], to[1] - from[1]];
        let len = (d[0] as f64).hypot(d[1] as f64).powi(2);
        let rad = self.radius;
        for y in (from[1].min(to[1]) - rad).max(0)..=(from[1].max(to[1]) + rad).min(h as i32 - 1) {
            for x in
                (from[0].min(to[0]) - rad).max(0)..=(from[0].max(to[0]) + rad).min(w as i32 - 1)
            {
                let a = f64::from(x - from[0]);
                let b = f64::from(y - from[1]);
                let t = if len == 0. {
                    0.
                } else {
                    ((a * d[0] as f64 + b * d[1] as f64) / len).clamp(0., 1.)
                };
                let dist = (a - t * d[0] as f64).hypot(b - t * d[1] as f64);
                if dist <= rad as f64 {
                    let core = rad as f64 * f64::from(self.hardness) / 100.;
                    let opacity = if dist <= core {
                        255
                    } else {
                        (255. * (rad as f64 - dist) / (rad as f64 - core)).round() as u8
                    };
                    if ink && r.mask[(x as u32, y as u32)][0] == 0 {
                        continue;
                    }
                    let target = if ink {
                        r.ink.as_mut().unwrap()
                    } else {
                        &mut r.mask
                    };
                    let old = target[(x as u32, y as u32)][0];
                    let updated = if matches!(self.tool, Tool::Brush | Tool::InkAdd) {
                        old.max(opacity)
                    } else {
                        old.min(255 - opacity)
                    };
                    target.put_pixel(x as u32, y as u32, Luma([updated]));
                    if !ink
                        && updated == 0
                        && let Some(ink) = &mut r.ink
                    {
                        ink.put_pixel(x as u32, y as u32, Luma([0]));
                    }
                }
            }
        }
        r.invalidate_patch();
    }

    fn node_gesture(&mut self, cursor: gpui::Point<Pixels>, new: bool) {
        let (width, height) = self.data.as_ref().unwrap().frame.dimensions();
        let (origin, scale) = self.camera.fit(self.canvas_bounds.get(), width, height);
        if scale <= 0. {
            return;
        }
        let mut p = [
            f64::from(f32::from(cursor.x - origin.x) / scale),
            f64::from(f32::from(cursor.y - origin.y) / scale),
        ];
        if new {
            self.last = None;
            self.held = self
                .nodes
                .iter()
                .enumerate()
                .flat_map(|(i, path)| {
                    path.iter()
                        .enumerate()
                        .map(move |(j, q)| ((i, j), (q[0] - p[0]).hypot(q[1] - p[1])))
                })
                .filter(|(_, d)| d * f64::from(scale) <= 8.)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(ij, _)| ij);
            return;
        }
        let Some((i, j)) = self.held else { return };
        p[0] = p[0].clamp(0., f64::from(width));
        p[1] = p[1].clamp(0., f64::from(height));
        let grid = p.map(|v| v.round() as i32);
        if self.snap
            && grid[0] > 0
            && grid[1] > 0
            && grid[0] < width as i32
            && grid[1] < height as i32
        {
            let snapped = self.snapped(grid);
            if snapped != grid {
                p = snapped.map(f64::from);
            }
        }
        let previous = self.nodes[i][j];
        if previous == p {
            return;
        }
        self.nodes[i][j] = p;
        match hephaestus_mask::guide::raster(&self.nodes, width, height) {
            Ok(mask) => {
                if self.last.is_none() {
                    self.remember();
                }
                self.last = Some(grid);
                let r = &mut self.data.as_mut().unwrap().regions[self.active];
                r.mask = mask;
                r.ink = None;
                r.ink_edited = false;
                r.invalidate_patch();
                self.refresh();
            }
            Err(e) => {
                self.nodes[i][j] = previous;
                self.error = Some(e);
            }
        }
    }

    fn gesture(&mut self, p: [i32; 2], new: bool) {
        let p = self.snapped(p);
        if new {
            if matches!(self.tool, Tool::AddPoint | Tool::RemovePoint | Tool::Box) {
                let r = &self.data.as_ref().unwrap().regions[self.active];
                let count = r.prompts.len() + usize::from(self.tool != Tool::Box);
                let boxed = self.tool == Tool::Box || r.bounds.is_some();
                self.error = hephaestus_mask::Models::check_points(count, boxed).err();
                if self.error.is_some() {
                    self.start = None;
                    self.last = None;
                    return;
                }
            }
            self.start = Some(p);
            self.last = Some(p);
            if !matches!(self.tool, Tool::Compare | Tool::Patch | Tool::Original) {
                self.remember();
            }
        }
        let Some(start) = self.start else { return };
        match self.tool {
            Tool::AddPoint | Tool::RemovePoint if new => {
                let r = &mut self.data.as_mut().unwrap().regions[self.active];
                r.prompts
                    .push([p[0], p[1], i32::from(self.tool == Tool::AddPoint)]);
            }
            Tool::Brush | Tool::Erase | Tool::InkAdd | Tool::InkErase => {
                if !new && self.last == Some(p) {
                    return;
                }
                self.brush(self.last.unwrap_or(p), p);
                self.dirty = true;
            }
            Tool::Box => {
                self.data.as_mut().unwrap().regions[self.active].bounds = Some([
                    start[0].min(p[0]),
                    start[1].min(p[1]),
                    start[0].max(p[0]),
                    start[1].max(p[1]),
                ]);
            }
            Tool::Compare | Tool::Patch => {
                self.split = p[0] as f32 / self.data.as_ref().unwrap().frame.width() as f32;
            }
            _ => {}
        }
        self.last = Some(p);
    }

    fn process(&mut self, action: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if self.data.is_none() {
            return;
        }
        if self.unfinished() {
            self.error = Some("Finish the lasso or press Escape to discard it.".into());
            cx.notify();
            return;
        }
        let previous = matches!(
            action,
            "segment" | "inside" | "whole" | "ink" | "find" | "grow" | "shrink"
        )
        .then(|| self.snapshot(None));
        let mut data = self.data.take().unwrap();
        let i = self.active;
        let mode = self.mode;
        let progress = Arc::clone(&data.progress);
        progress.reset();
        self.job += 1;
        let job = self.job;
        let label = match action {
            "segment" => "Segment",
            "inpaint" => "Rebuild",
            "preview" => "Video / ASS patch",
            "inside" => "Inside clip",
            "whole" => "Whole clip",
            "ink" | "threshold" => "Detect ink",
            "find" => "Find area",
            "grow" => "Expand",
            "shrink" => "Shrink",
            _ => "Apply",
        };
        self.working = Some((label, Instant::now()));
        let paint = move |image: RgbaImage| {
            progress.stage("Tracing ASS patch", u64::from(image.height()), false)?;
            hephaestus_drawing::pixels_to_ass_with(image, 0., 0., &mut |y| {
                progress.step(u64::from(y))
            })
        };
        let work = cx.background_spawn(async move {
            let result = match action {
                "segment" => data.refine(i).map(|_| None),
                "inpaint" => data.repair(i).map(|_| None),
                "preview" => data.render_patch(i, paint).map(|_| None),
                "inside" | "whole" => data.guide_mode(i, action == "inside").map(|_| None),
                "ink" | "threshold" => data.detect_ink(i).map(|_| None),
                "find" => (|| -> Result<Option<Value>, String> {
                    data.progress.stage("Finding area", 0, false)?;
                    let mask = hephaestus_mask::surface::global(&data.frame, 1)?
                        .into_iter()
                        .next()
                        .ok_or("No area detected.")?;
                    data.progress.check()?;
                    let r = &mut data.regions[i];
                    r.mask = mask;
                    r.ink = None;
                    r.ink_edited = false;
                    r.invalidate_patch();
                    Ok(None)
                })(),
                "grow" | "shrink" => {
                    let r = &mut data.regions[i];
                    r.mask = hephaestus_mask::surface::morph(&r.mask, 1, action == "grow");
                    r.ink = None;
                    r.ink_edited = false;
                    r.invalidate_patch();
                    Ok(None)
                }
                _ => data.finish(mode, paint).map(Some),
            };
            (data, result)
        });
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let live = view.update(cx, |v, cx| {
                    let live = v.job == job && v.working.is_some();
                    if live {
                        cx.notify();
                    }
                    live
                });
                if !matches!(live, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |view, cx| {
            let (data, result) = work.await;
            let _ = view.update_in(cx, |view, w, cx| {
                let cancelled = data.progress.cancelled();
                let immediate = data.immediate;
                view.data = Some(data);
                view.working = None;
                match result {
                    Ok(Some(_)) | Err(_) if cancelled => {
                        if immediate {
                            w.remove_window();
                        } else {
                            view.error = Some(format!("{label} cancelled."));
                        }
                    }
                    Ok(Some(value)) => {
                        *view.outcome.borrow_mut() = Ok(Some(value));
                        w.remove_window();
                    }
                    Ok(None) => {
                        if let Some(change) = previous {
                            view.save_change(change);
                        }
                        view.clear_lasso();
                        view.error = None;
                        if action == "inpaint" {
                            view.tool = Tool::Compare;
                        }
                        if action == "preview" {
                            view.tool = Tool::Patch;
                        }
                        view.load_nodes();
                        view.refresh();
                    }
                    Err(e) if immediate => {
                        *view.outcome.borrow_mut() = Err(e);
                        w.remove_window();
                    }
                    Err(e) => view.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Drop for View {
    fn drop(&mut self) {
        self.progress.cancel();
    }
}

impl Render for View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.dirty {
            self.refresh();
        }
        let root = div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|v, e: &gpui::KeyDownEvent, w, cx| {
                if v.working.is_none() && number_key(v, e, w, cx) {
                    return;
                }
                let k = &e.keystroke;
                if k.key == "escape" {
                    if v.working.is_some() {
                        v.progress.cancel();
                        cx.notify();
                    } else if v.unfinished() {
                        v.clear_lasso();
                        cx.notify();
                    } else {
                        w.remove_window();
                    }
                    return;
                }
                let Some(data) = &v.data else { return };
                let profiles = data.profile != "direct";
                match (k.modifiers.control, k.key.as_str()) {
                    (true, "z") => v.history(k.modifiers.shift),
                    (true, "y") => v.history(true),
                    (true, "enter") => v.process("apply", w, cx),
                    (false, "enter") if v.unfinished() => v.finish_lasso(k.modifiers.alt),
                    (false, "backspace") if v.unfinished() => {
                        v.undo_anchor();
                        v.error = None;
                    }
                    (false, "l") => v.select_tool(Tool::Lasso),
                    (false, "d") if profiles => v.process("ink", w, cx),
                    (false, "a") if profiles => v.process("find", w, cx),
                    (false, "s") => v.process("segment", w, cx),
                    (false, "r") => v.process("inpaint", w, cx),
                    (false, "space") => match v.tool {
                        Tool::Original => v.compare(w, cx),
                        Tool::Compare => v.process("preview", w, cx),
                        Tool::Patch => v.select_tool(v.last_selection),
                        _ => v.select_tool(Tool::Original),
                    },
                    (false, digit) if profiles && digit.len() == 1 => {
                        let tools = [
                            Tool::InkAdd,
                            Tool::InkErase,
                            Tool::Brush,
                            Tool::Erase,
                            Tool::Box,
                            Tool::AddPoint,
                            Tool::RemovePoint,
                        ];
                        if let Some(tool) = digit
                            .parse::<usize>()
                            .ok()
                            .and_then(|n| n.checked_sub(1))
                            .and_then(|n| tools.get(n))
                        {
                            v.select_tool(*tool);
                        } else {
                            return;
                        }
                    }
                    _ => return,
                }
                cx.notify();
            }))
            .size_full()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .bg(rgb(0x1c2025))
            .text_color(rgb(0xf0eee9));
        let Some(data) = self.data.as_ref() else {
            let (stage, native, fraction, part) = self.progress.status();
            let stage = if stage.is_empty() { "Starting" } else { stage };
            let cancelling = self.progress.cancelled();
            let (action, start) = self.working.expect("active mask operation");
            let seconds = start.elapsed().as_secs();
            let mut panel = div()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_xl().child(format!(
                    "{action} · {}:{:02} elapsed",
                    seconds / 60,
                    seconds % 60
                )));
            if let Some((index, count)) = part {
                panel = panel.child(format!("Region {index} / {count}"));
            }
            panel = panel.child(match fraction {
                Some(f) => format!("{stage} · {:.0}%", f * 100.),
                None => stage.to_owned(),
            });
            if let Some(f) = fraction {
                panel = panel.child(
                    div()
                        .w_full()
                        .h(px(6.))
                        .rounded_sm()
                        .bg(rgb(0x33373e))
                        .child(div().h_full().rounded_sm().w(relative(f)).bg(rgb(0xd08a45))),
                );
            }
            if cancelling {
                panel = panel.child(if native {
                    "Waiting for the current library call to finish…"
                } else {
                    "Cancelling…"
                });
            }
            return root.child(panel).child(
                div()
                    .flex()
                    .gap_1()
                    .child(div().flex_1())
                    .child(
                        button("Close without applying", false)
                            .on_click(|_, w, _| w.remove_window()),
                    )
                    .child(
                        button("Cancel", cancelling).on_click(cx.listener(|v, _, _, cx| {
                            v.progress.cancel();
                            cx.notify();
                        })),
                    ),
            );
        };
        let count = data.regions.len();
        let mut header = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .items_center()
            .child(div().flex_1().text_xl().child("Mask"));
        if count > 1 {
            header = header
                .child(
                    button("Previous", false).on_click(cx.listener(|v, _, _, cx| {
                        v.set_region(v.active.saturating_sub(1));
                        cx.notify();
                    })),
                )
                .child(format!("Region {} / {}", self.active + 1, count))
                .child(button("Next", false).on_click(cx.listener(|v, _, _, cx| {
                    v.set_region((v.active + 1).min(v.data.as_ref().unwrap().regions.len() - 1));
                    cx.notify();
                })));
        }
        let mut footer = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child("Output");
        for (key, label) in [
            ("clip", "Clip"),
            ("iclip", "Inverse clip"),
            ("shape", "Shape"),
            ("fill", "Repair patch"),
        ] {
            footer = footer.child(button(label, self.mode == key).on_click(cx.listener(
                move |v, _, _, cx| {
                    v.mode = key;
                    cx.notify();
                },
            )));
        }
        root.child(
            header
                .child(button("Undo", false).on_click(cx.listener(|v, _, _, cx| {
                    v.history(false);
                    cx.notify();
                })))
                .child(button("Redo", false).on_click(cx.listener(|v, _, _, cx| {
                    v.history(true);
                    cx.notify();
                }))),
        )
        .child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(self.viewport(cx))
                        .child(self.views(cx)),
                )
                .child(self.inspector(cx)),
        )
        .children(self.error.clone())
        .child(
            footer
                .child(div().flex_1())
                .child(button("Cancel", false).on_click(|_, w, _| w.remove_window()))
                .child(
                    button(
                        if self.mode == "fill" {
                            "Replace selected lines"
                        } else {
                            "Apply"
                        },
                        true,
                    )
                    .on_click(cx.listener(|v, _, w, cx| v.process("apply", w, cx))),
                ),
        )
    }
}

pub fn edit(data: Editor) -> Result<Option<Value>, String> {
    let mode = if data.profile == "direct" {
        "clip"
    } else {
        "fill"
    };
    let image = frame_image(&data, 0, Tool::AddPoint);
    let outcome: ResultValue = Rc::new(RefCell::new(Ok(None)));
    let output = Rc::clone(&outcome);
    Application::new().run(move |cx: &mut App| {
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(920.), px(600.)),
                cx,
            ))),
            ..Default::default()
        };
        let ret = Rc::clone(&outcome);
        if let Err(e) = cx.open_window(options, move |w, cx| {
            w.set_window_title("Hephaestus · Mask");
            let focus = cx.focus_handle();
            w.focus(&focus);
            let history = (0..data.regions.len())
                .map(|_| (Vec::new(), Vec::new()))
                .collect();
            let progress = Arc::clone(&data.progress);
            cx.new(|cx| {
                if data.immediate {
                    cx.defer_in(w, |view: &mut View, w, cx| view.process("apply", w, cx));
                }
                View {
                    data: Some(data),
                    active: 0,
                    tool: Tool::AddPoint,
                    last_selection: Tool::AddPoint,
                    radius: 14,
                    hardness: 100,
                    snap: false,
                    lasso: Lasso::new(EditMode::Add),
                    wire: LiveWire::default(),
                    trace: Default::default(),
                    lasso_mode: EditMode::Add,
                    edge_width: 12,
                    straight: false,
                    long_arc: false,
                    camera: selection::Camera::default(),
                    pan: None,
                    advanced: false,
                    numbers: NumberState::default(),
                    number_preview: None,
                    nodes: Vec::new(),
                    held: None,
                    start: None,
                    last: None,
                    split: 0.5,
                    image,
                    original: None,
                    dirty: false,
                    canvas_bounds: Rc::new(Cell::new(Bounds::default())),
                    history,
                    focus,
                    mode,
                    error: None,
                    outcome: ret,
                    progress,
                    working: None,
                    job: 0,
                }
            })
        }) {
            *outcome.borrow_mut() = Err(e.to_string());
            cx.quit();
        } else {
            hephaestus_frame::activate(cx);
        }
    });
    output.replace(Ok(None))
}
