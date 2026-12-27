mod controls;
use super::{Request, ResultLines, Source, preview};
use gpui::{
    App, Application, Bounds, Context, RenderImage, Window, WindowBounds, WindowOptions, div, img,
    prelude::*, px, rgb, size,
};
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

struct FramePreview {
    lines: Arc<ResultLines>,
    original: Arc<RenderImage>,
    rendered: Option<Arc<RenderImage>>,
    opaque: bool,
    status: String,
}

struct Editor {
    request: Request,
    frame: usize,
    source: Option<Arc<Source>>,
    input: Option<Arc<RenderImage>>,
    result: Option<FramePreview>,
    cached: BTreeMap<usize, FramePreview>,
    status: String,
    revision: Arc<AtomicU64>,
    tracing: bool,
    converting: bool,
    completed_frames: Arc<AtomicUsize>,
    focus: gpui::FocusHandle,
    field: Option<(usize, String)>,
    menu: Option<usize>,
    outcome: Rc<RefCell<Result<Value, String>>>,
}

impl Editor {
    fn current_path(&self) -> &std::path::Path {
        if self.frame == 0 {
            &self.request.source
        } else {
            &self.request.sequence[self.frame - 1]
        }
    }

    fn is_svg(&self) -> bool {
        self.source
            .as_ref()
            .map(|s| s.tree.is_some())
            .unwrap_or_else(|| {
                self.current_path()
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
            })
    }

    fn compact_active(&self) -> bool {
        self.request.advanced
            && !self.is_svg()
            && matches!(self.request.options.mode.as_str(), "auto" | "color")
            && self.request.options.trace_profile == "compact"
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.cached.clear();
        if self.source.is_none() {
            self.input = None;
        }
        self.trace_current(cx);
    }

    fn seek(&mut self, frame: usize, cx: &mut Context<Self>) {
        if self.frame == frame || self.converting {
            return;
        }
        self.menu = None;
        self.field = None;
        if let Some(preview) = self.result.take() {
            let lines = &preview.lines.lines;
            let bytes = lines.iter().map(String::capacity).sum::<usize>()
                + lines.capacity() * size_of::<String>();
            if bytes <= 4 * 1024 * 1024 {
                if self.cached.len() >= 8 {
                    let far = *self
                        .cached
                        .keys()
                        .max_by_key(|k| k.abs_diff(frame))
                        .unwrap();
                    self.cached.remove(&far);
                }
                self.cached.insert(self.frame, preview);
            }
        }
        self.frame = frame;
        self.source = None;
        self.input = None;
        if let Some(preview) = self.cached.remove(&frame) {
            self.revision.fetch_add(1, Ordering::Relaxed);
            self.input = Some(preview.original.clone());
            self.status = preview.status.clone();
            self.result = Some(preview);
            cx.notify();
        } else {
            self.trace_current(cx);
        }
    }

    fn trace_current(&mut self, cx: &mut Context<Self>) {
        let id = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        self.status = "Tracing…".into();
        self.result = None;
        cx.notify();
        if self.tracing {
            return;
        }
        self.tracing = true;
        let revision = self.revision.clone();
        let source = self.source.clone();
        let input = self.input.clone();
        let mut request = self.request.clone();
        if self.frame > 0 {
            request.source = request.sequence[self.frame - 1].clone();
        }
        request.sequence.clear();
        request.revision = Some((revision.clone(), id));
        let task = cx.background_executor().spawn(async move {
            if revision.load(Ordering::Relaxed) != id {
                return Err("Preview superseded.".to_owned());
            }
            let source = match source {
                Some(source) => source,
                None => Arc::new(Source::open(&request)?),
            };
            if revision.load(Ordering::Relaxed) != id {
                return Err("Preview superseded.".to_owned());
            }
            let original = input.unwrap_or_else(|| preview::original(&source));
            let result = source.trace(&request).and_then(|out| {
                if revision.load(Ordering::Relaxed) != id {
                    return Err("Preview superseded.".to_owned());
                }
                let compact = request.advanced
                    && source.tree.is_none()
                    && matches!(request.options.mode.as_str(), "auto" | "color")
                    && request.options.trace_profile == "compact";
                let mut status = format!(
                    "{} × {} px  ·  {} lines  ·  {} nodes  ·  {} bytes",
                    out.width,
                    out.height,
                    out.lines.len(),
                    out.nodes,
                    out.bytes
                );
                if compact {
                    status.push_str("  ·  Compact palette (lossy)");
                }
                if out.proxy.is_some() {
                    status.push_str("  ·  Raster preview without ASS effects");
                }
                let rendered = match preview::rendered(&request, &out) {
                    Ok(image) => Some(image),
                    Err(error) => {
                        status.push_str(&format!("  ·  ASS preview: {error}"));
                        None
                    }
                };
                Ok(FramePreview {
                    lines: Arc::new(out),
                    original: original.clone(),
                    rendered,
                    opaque: source.opaque_raster,
                    status,
                })
            });
            Ok((source, original, result))
        });
        cx.spawn(async move |entity, cx| {
            let done = task.await;
            let _ = entity.update(cx, |view, cx| {
                view.tracing = false;
                if view.revision.load(Ordering::Relaxed) != id {
                    if view.result.is_none() && !view.converting {
                        view.trace_current(cx);
                    }
                    return;
                }
                match done {
                    Ok((source, original, result)) => {
                        view.source = Some(source);
                        view.input = Some(original);
                        match result {
                            Ok(preview) => {
                                view.status = preview.status.clone();
                                view.result = Some(preview);
                            }
                            Err(e) => view.status = e,
                        }
                    }
                    Err(e) => view.status = e,
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(current) = &self.result else {
            return;
        };
        if self.converting {
            return;
        }
        let mut previews: BTreeMap<_, _> = self
            .cached
            .iter()
            .map(|(&i, p)| (i, p.lines.clone()))
            .collect();
        previews.insert(self.frame, current.lines.clone());
        self.converting = true;
        self.menu = None;
        self.field = None;
        let request = self.request.clone();
        let revision = self.revision.clone();
        let id = revision.load(Ordering::Relaxed);
        self.status = "Converting…".into();
        let completed = self.completed_frames.clone();
        completed.store(0, Ordering::Relaxed);
        if !request.sequence.is_empty() {
            cx.spawn(async move |view, cx| {
                let mut last = 0;
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(120))
                        .await;
                    let active = view.update(cx, |v, cx| {
                        let done = v.completed_frames.load(Ordering::Relaxed);
                        if done != last {
                            last = done;
                            cx.notify();
                        }
                        v.converting
                    });
                    if !matches!(active, Ok(true)) {
                        break;
                    }
                }
            })
            .detach();
        }
        let task = cx.background_executor().spawn(async move {
            request.converted(previews, true, |frames| {
                completed.store(frames, Ordering::Relaxed);
                revision.load(Ordering::Relaxed) == id
            })
        });
        cx.spawn_in(window, async move |entity, cx| {
            let result = task.await;
            let _ = entity.update_in(cx, |v, w, cx| {
                if v.revision.load(Ordering::Relaxed) != id {
                    return;
                }
                match result {
                    Ok(response) => {
                        *v.outcome.borrow_mut() = Ok(response);
                        w.remove_window();
                    }
                    Err(e) => {
                        v.converting = false;
                        v.status = e;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        self.revision.fetch_add(1, Ordering::Relaxed);
    }
}

fn button(label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(label)
        .px_3()
        .py_1()
        .rounded_md()
        .bg(rgb(0x343b42))
        .hover(|e| e.bg(rgb(0x4a535b)))
        .cursor_pointer()
        .child(label)
}

fn panel(label: &'static str, image: Option<Arc<RenderImage>>) -> gpui::Div {
    div()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .overflow_hidden()
        .flex()
        .flex_col()
        .gap_1()
        .child(label)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .relative()
                .overflow_hidden()
                .bg(rgb(0x000000))
                .children(image.map(|v| {
                    img(v)
                        .absolute()
                        .inset_0()
                        .size_full()
                        .object_fit(gpui::ObjectFit::Contain)
                })),
        )
}

impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let svg = self.is_svg();
        let compact = self.compact_active();
        let request = &self.request;
        let path = self.current_path();
        let opaque = self
            .source
            .as_ref()
            .map(|s| s.opaque_raster)
            .or_else(|| self.result.as_ref().map(|p| p.opaque))
            .unwrap_or(false);
        let can_compact =
            !svg && (!request.advanced || matches!(request.options.mode.as_str(), "auto" | "color"));
        let trace = if request.pixel {
            "Pixel boundaries"
        } else {
            "Vector contours"
        };
        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|v, e, _, cx| v.key(e, cx)))
            .size_full()
            .p_5()
            .flex()
            .flex_col()
            .gap_3()
            .bg(rgb(0x1c2025))
            .text_color(rgb(0xf0eee9))
            .child(
                div().text_xl().child(
                    path.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap_3()
                    .child(panel("Original", self.input.clone()))
                    .child(panel(
                        if self
                            .result
                            .as_ref()
                            .is_some_and(|p| p.lines.proxy.is_some())
                        {
                            "Raster preview"
                        } else {
                            "ASS"
                        },
                        self.result.as_ref().and_then(|p| p.rendered.clone()),
                    )),
            )
            .when(!self.converting, |page| {
                let group = |label| div().flex().items_center().gap_2().child(label);
                page.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .when(!compact, |d| {
                            d.child(button(trace).on_click(cx.listener(|v, _, _, cx| {
                                v.request.pixel = !v.request.pixel;
                                v.menu = None;
                                v.field = None;
                                v.refresh(cx);
                            })))
                        })
                        .when(can_compact, |d| {
                            let toggle = if compact {
                                button("Compact palette (lossy): On").bg(rgb(0x53504a))
                            } else {
                                button("Compact palette (lossy)")
                            };
                            d.child(toggle.on_click(cx.listener(|v, _, _, cx| {
                                if v.compact_active() {
                                    v.request.options.trace_profile = "balanced".into();
                                } else {
                                    v.request.advanced = true;
                                    v.request.options.trace_profile = "compact".into();
                                }
                                v.menu = None;
                                v.field = None;
                                v.refresh(cx);
                            })))
                        })
                        .when(compact, |d| {
                            let mut reduction = group("Reduction");
                            for (label, level) in [
                                ("Light", "light"),
                                ("Medium", "medium"),
                                ("Strong", "strong"),
                            ] {
                                reduction = reduction.child(
                                    if request.options.reduction == level {
                                        button(label).bg(rgb(0x53504a)).cursor_default()
                                    } else {
                                        button(label).on_click(cx.listener(move |v, _, _, cx| {
                                            v.request.options.reduction = level.into();
                                            v.menu = None;
                                            v.field = None;
                                            v.refresh(cx);
                                        }))
                                    },
                                );
                            }
                            d.child(reduction)
                        })
                        .when(
                            request.advanced
                                && !compact
                                && self.result.as_ref().is_some_and(|r| r.lines.pixels),
                            |d| {
                                d.child(
                                    button(if request.options.merge_edges {
                                        "Merge edges: On"
                                    } else {
                                        "Merge edges: Off"
                                    })
                                    .on_click(cx.listener(
                                        |v, _, _, cx| {
                                            v.request.options.merge_edges =
                                                !v.request.options.merge_edges;
                                            v.menu = None;
                                            v.field = None;
                                            v.refresh(cx);
                                        },
                                    )),
                                )
                            },
                        )
                        .when(opaque && !request.pixel && !compact, |d| {
                            let precision = group("Color bits")
                                .child(button("−").on_click(cx.listener(|v, _, _, cx| {
                                    v.request.color_precision =
                                        (v.request.color_precision - 1).max(1);
                                    v.refresh(cx);
                                })))
                                .child(request.color_precision.to_string())
                                .child(button("+").on_click(cx.listener(|v, _, _, cx| {
                                    v.request.color_precision =
                                        (v.request.color_precision + 1).min(8);
                                    v.refresh(cx);
                                })));
                            let speckle = group("Speckle")
                                .child(button("Less").on_click(cx.listener(|v, _, _, cx| {
                                    v.request.filter_speckle =
                                        v.request.filter_speckle.saturating_sub(1);
                                    v.refresh(cx);
                                })))
                                .child(request.filter_speckle.to_string())
                                .child(button("More").on_click(cx.listener(|v, _, _, cx| {
                                    v.request.filter_speckle =
                                        (v.request.filter_speckle + 1).min(128);
                                    v.refresh(cx);
                                })));
                            let corner = group("Corner")
                                .child(button("−5°").on_click(cx.listener(|v, _, _, cx| {
                                    v.request.corner = (v.request.corner - 5).max(0);
                                    v.refresh(cx);
                                })))
                                .child(request.corner.to_string())
                                .child(button("+5°").on_click(cx.listener(|v, _, _, cx| {
                                    v.request.corner = (v.request.corner + 5).min(180);
                                    v.refresh(cx);
                                })));
                            let simplify = group("Simplify")
                                .child(button("Finer").on_click(cx.listener(|v, _, _, cx| {
                                    v.request.simplify = (v.request.simplify - 0.5).max(1.);
                                    v.refresh(cx);
                                })))
                                .child(request.simplify.to_string())
                                .child(button("Coarser").on_click(cx.listener(|v, _, _, cx| {
                                    v.request.simplify = (v.request.simplify + 0.5).min(30.);
                                    v.refresh(cx);
                                })));
                            d.child(precision)
                                .child(speckle)
                                .child(corner)
                                .child(simplify)
                        }),
                )
            })
            .when(request.advanced && !self.converting, |d| {
                d.child(self.controls(cx))
            })
            .when(!request.sequence.is_empty() && !self.converting, |page| {
                let last = request.sequence.len();
                let mut row = div().flex().items_center().gap_2().child(format!(
                    "Frame {} of {}",
                    self.frame + 1,
                    last + 1
                ));
                for (label, frame) in [("First", 0), ("Middle", last / 2), ("Last", last)] {
                    if label == "Middle" && last == 1 {
                        continue;
                    }
                    row = row.child(if frame == self.frame {
                        button(label).bg(rgb(0x53504a)).cursor_default()
                    } else {
                        button(label).on_click(cx.listener(move |v, _, _, cx| v.seek(frame, cx)))
                    });
                }
                page.child(row)
            })
            .when(self.converting && !request.sequence.is_empty(), |page| {
                let done = self.completed_frames.load(Ordering::Relaxed);
                let total = request.sequence.len() + 1;
                page.child(format!("Converted {done} / {total} frames"))
                    .child(
                        div().w_full().h(px(5.)).bg(rgb(0x33373e)).child(
                            div()
                                .h_full()
                                .w(gpui::relative(done as f32 / total as f32))
                                .bg(rgb(0xf6ab55)),
                        ),
                    )
            })
            .when(!self.converting || request.sequence.is_empty(), |page| {
                page.child(self.status.clone())
            })
            .child(
                div()
                    .flex()
                    .gap_2()
                    .justify_end()
                    .when(!self.converting, |row| {
                        row.child(
                            button(if request.advanced {
                                "Basic options"
                            } else {
                                "Advanced options"
                            })
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.request.advanced = !v.request.advanced;
                                v.field = None;
                                v.menu = None;
                                v.refresh(cx);
                            })),
                        )
                    })
                    .child(button("Cancel").on_click(|_, w, _| w.remove_window()))
                    .child(
                        if !self.converting && self.result.is_some() && self.field.is_none() {
                            button("Apply").on_click(cx.listener(|v, _, w, cx| v.apply(w, cx)))
                        } else {
                            button("Apply").cursor_default().opacity(0.45)
                        },
                    ),
            )
    }
}

pub(super) fn edit(request: Request) -> Result<Value, String> {
    let value = Rc::new(RefCell::new(Ok(Value::Null)));
    let copy = value.clone();
    Application::new().run(move |cx: &mut App| {
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(950.), px(570.)), cx);
        let outcome = copy.clone();
        if let Err(error) = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |w, cx| {
                w.set_window_title("Hephaestus · Drawing");
                cx.new(|cx| {
                    let mut view = Editor {
                        request,
                        frame: 0,
                        source: None,
                        input: None,
                        result: None,
                        cached: BTreeMap::new(),
                        status: String::new(),
                        revision: Arc::new(AtomicU64::new(0)),
                        tracing: false,
                        converting: false,
                        completed_frames: Arc::default(),
                        focus: cx.focus_handle(),
                        field: None,
                        menu: None,
                        outcome,
                    };
                    view.refresh(cx);
                    view
                })
            },
        ) {
            *copy.borrow_mut() = Err(error.to_string());
            cx.quit();
        } else {
            hephaestus_frame::activate(cx);
        }
    });
    value.replace(Ok(Value::Null))
}
