use super::Export;
use crate::{
    audible,
    monitor::{self, Event},
    progress::Progress,
    ui::Player,
};
use gpui::{
    App, Application, Bounds, Context, PathPromptOptions, Window, WindowBounds, WindowOptions, div,
    prelude::*, px, relative, rgb, size,
};
use serde_json::{Value, json};
use std::{cell::RefCell, fs::File, path::Path, rc::Rc, sync::mpsc, time::Duration};

#[derive(Clone, Copy, PartialEq)]
enum Field {
    Source,
    Output,
    Video,
}

struct Form {
    request: Export,
    tracks: usize,
    result: Rc<RefCell<Result<Option<Export>, String>>>,
    reply: Rc<RefCell<Value>>,
    background: Option<File>,
    task: Option<Task>,
    error: Option<String>,
    player: Player,
    offset: i64,
}

struct Task {
    started: std::time::Instant,
    elapsed: u64,
    events: mpsc::Receiver<Event>,
    percent: u8,
    label: String,
    result: Option<Result<Value, String>>,
    closing: bool,
}

fn location(path: &Path) -> String {
    match (path.file_name(), path.parent()) {
        (Some(name), Some(parent)) if !parent.as_os_str().is_empty() => {
            format!("{}  ·  {}", name.to_string_lossy(), parent.display())
        }
        _ => path.display().to_string(),
    }
}

fn button(label: &'static str, selected: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(label)
        .cursor_pointer()
        .rounded_md()
        .px_3()
        .py_1()
        .bg(rgb(if selected { 0x705033 } else { 0x343a41 }))
        .hover(|d| d.bg(rgb(0x51575f)))
        .child(label)
}

fn video_tracks(request: &mut Export) -> usize {
    let path = match request.operation.as_str() {
        "keyframes" => Some(&request.source),
        "all" => request.video.as_ref(),
        _ => None,
    };
    let Some(path) = path.filter(|p| p.is_file()) else { return 0 };
    let ffmpeg = super::tool(&request.ffmpeg, "ffmpeg");
    let Some(metadata) = super::probe(&ffmpeg, path, "V") else { return 0 };
    request.video_stream.get_or_insert_with(|| super::default_video(&metadata));
    metadata["streams"].as_array().map_or(0, Vec::len)
}

impl Form {
    fn browse(&mut self, field: Field, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: field != Field::Output,
            directories: field == Field::Output,
            multiple: false,
            prompt: Some("Select".into()),
        });
        cx.spawn(async move |view, cx| {
            let paths = paths.await;
            let _ = view.update(cx, |v, cx| {
                match paths {
                    Ok(Ok(Some(paths))) => {
                        if let Some(p) = paths.into_iter().next() {
                            let r = &mut v.request;
                            match field {
                                Field::Source => {
                                    if r.output.as_os_str().is_empty()
                                        || r.source.parent() == Some(r.output.as_path())
                                    {
                                        r.output = p.parent().unwrap_or(Path::new("")).to_owned();
                                    }
                                    r.source = p;
                                    v.offset = 0;
                                }
                                Field::Output => r.output = p,
                                Field::Video => r.video = Some(p),
                            }
                            if field == Field::Video || (field == Field::Source && r.operation == "keyframes") {
                                r.video_stream = None;
                                v.tracks = video_tracks(r);
                            }
                            v.error = None;
                        }
                    }
                    Ok(Err(e)) => v.error = Some(e.to_string()),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn line(
        &self,
        field: Field,
        path: Option<&Path>,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let text = path
            .filter(|p| !p.as_os_str().is_empty())
            .map_or_else(|| "Choose a location".into(), location);
        div()
            .flex()
            .gap_2()
            .items_center()
            .child(div().flex_1().min_w_0().truncate().child(text))
            .child(
                button(label, false).on_click(cx.listener(move |v, _, _, cx| v.browse(field, cx))),
            )
    }

    fn preview(&mut self, vocals: bool) -> Result<(), String> {
        let mut file = self.request.source.clone();
        if vocals {
            let stem = file
                .file_stem()
                .and_then(|s| s.to_str())
                .ok_or("Choose an input file.")?;
            file = ["wav", "opus", "flac"]
                .into_iter()
                .map(|ext| self.request.output.join(format!("{stem} - Vocals.{ext}")))
                .find(|p| p.is_file())
                .ok_or("Separate the vocals before listening to them.")?;
        }
        let samples = audible(
            &self.request.ffmpeg,
            &file,
            self.offset,
            self.offset + 10000,
            if vocals { 0 } else { self.request.stream },
        )?;
        self.player.start(samples)
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.request.source.is_file() {
            self.error = Some("Choose an existing audio or video file.".into());
        } else if self.request.output.as_os_str().is_empty() {
            self.error = Some("Choose the output folder.".into());
        } else if self.background.is_some() {
            let mut request = self.request.clone();
            match super::prepare(&mut request) {
                Err(e) => self.error = Some(e),
                Ok(Some(mut install)) => {
                    install["resume"]["interactive"] = true.into();
                    *self.reply.borrow_mut() = install;
                    window.remove_window();
                    return;
                }
                Ok(None) => self.start(request, window, cx),
            }
        } else {
            *self.result.borrow_mut() = Ok(Some(self.request.clone()));
            window.remove_window();
            return;
        }
        cx.notify();
    }

    fn start(&mut self, request: Export, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pipe) = self.background.take() else { return };
        let (sender, events) = mpsc::channel();
        std::thread::spawn(move || {
            let result = monitor::acknowledge(pipe)
                .and_then(|()| super::execute(request, &mut Progress::channel(sender.clone())));
            let result = if result.is_err() && monitor::cancelled() {
                Err("Cancelled.".into())
            } else {
                result
            };
            let _ = sender.send(Event::Done(result));
        });
        *self.reply.borrow_mut() = json!({"background": true});
        self.error = None;
        self.task = Some(Task {
            started: std::time::Instant::now(),
            elapsed: 0,
            events,
            percent: 0,
            label: "Starting".into(),
            result: None,
            closing: false,
        });
        cx.spawn_in(window, async move |view, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                if !matches!(view.update_in(cx, |v, window, cx| v.poll(window, cx)), Ok(false)) {
                    break;
                }
            }
        })
        .detach();
    }

    fn poll(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(task) = &mut self.task else { return true };
        task.elapsed = task.started.elapsed().as_secs();
        loop {
            match task.events.try_recv() {
                Ok(Event::Progress(percent, label)) => (task.percent, task.label) = (percent, label),
                Ok(Event::Done(result)) => task.result = Some(result),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    task.result.get_or_insert(Err("The export stopped unexpectedly.".into()));
                    break;
                }
            }
        }
        cx.notify();
        if task.result.is_some() && task.closing {
            window.remove_window();
        }
        task.result.is_some()
    }

    fn close_requested(&mut self, cx: &mut Context<Self>) -> bool {
        match &mut self.task {
            Some(task) if task.result.is_none() => {
                monitor::cancel();
                task.closing = true;
                cx.notify();
                false
            }
            _ => true,
        }
    }

    fn progress_view(&self, task: &Task, cx: &mut Context<Self>) -> gpui::Div {
        let percent = if matches!(task.result, Some(Ok(_))) { 100 } else { task.percent };
        let status = match &task.result {
            Some(Ok(_)) => "Completed".to_owned(),
            Some(Err(_)) => "Not completed".to_owned(),
            None if monitor::cancelled() => "Cancelling…".to_owned(),
            None => task.label.clone(),
        };
        let mut page = div()
            .size_full()
            .p_6()
            .flex()
            .flex_col()
            .gap_2()
            .bg(rgb(0x1c2025))
            .text_color(rgb(0xf0eee9))
            .child(div().text_xl().child(title(&self.request.operation)))
            .child(status)
            .child(
                div()
                    .h_2()
                    .w_full()
                    .rounded_md()
                    .bg(rgb(0x343a41))
                    .child(div().h_full().rounded_md().bg(rgb(0x705033)).w(relative(f32::from(percent) / 100.))),
            )
            .child(format!("{percent}%   ·   {}:{:02} elapsed", task.elapsed / 60, task.elapsed % 60))
            .child(div().truncate().child(location(&self.request.source)));
        match &task.result {
            Some(Ok(value)) => {
                page = page.child("Outputs").child(div().id("outputs").flex_1().overflow_y_scroll().children(
                    value["outputs"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|p| p.as_str())
                        .map(|p| div().child(p.to_owned())),
                ));
            }
            Some(Err(e)) => page = page.child(div().id("error").flex_1().overflow_y_scroll().child(e.clone())),
            None => page = page.child(div().flex_1()),
        }
        page.child(div().flex().justify_end().child(if task.result.is_some() {
            button("Close", true).on_click(|_, w, _| w.remove_window())
        } else {
            button("Cancel", false).on_click(cx.listener(|_, _, _, cx| {
                monitor::cancel();
                cx.notify();
            }))
        }))
    }
}

impl Render for Form {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(task) = &self.task {
            return self.progress_view(task, cx);
        }
        let r = &self.request;
        let mut page = div()
            .size_full()
            .p_6()
            .flex()
            .flex_col()
            .gap_2()
            .bg(rgb(0x1c2025))
            .text_color(rgb(0xf0eee9))
            .child(div().text_xl().child(title(&r.operation)))
            .child("Input file")
            .child(self.line(Field::Source, Some(&r.source), "Choose input", cx))
            .child("Output folder")
            .child(self.line(Field::Output, Some(&r.output), "Choose output", cx));
        if matches!(
            r.operation.as_str(),
            "signals" | "retimes" | "spectral" | "envelope"
        ) {
            let mut row = div().flex().flex_wrap().gap_2();
            for (value, label) in [
                ("signals", "Timing set"),
                ("retimes", "Silence, speech and flux"),
                ("envelope", "RMS envelope"),
                ("spectral", "Spectrum"),
            ] {
                row = row.child(button(label, r.operation == value).on_click(cx.listener(
                    move |v, _, _, cx| {
                        v.request.operation = value.into();
                        cx.notify();
                    },
                )));
            }
            page = page.child("Signals to export").child(row);
        }
        if r.operation == "all" {
            let mut row = self.line(Field::Video, r.video.as_deref(), "Choose video", cx);
            if r.video.is_some() {
                row = row.child(button("Clear video", false).on_click(cx.listener(
                    |v, _, _, cx| {
                        v.request.video = None;
                        v.request.video_stream = None;
                        v.tracks = 0;
                        cx.notify();
                    },
                )));
            }
            page = page.child("Video for keyframes").child(row);
        }
        if self.tracks > 1 {
            let track = r.video_stream.unwrap_or(0);
            page = page.child(div().flex().gap_2().items_center()
                .child(format!("Video track {} of {}", track + 1, self.tracks))
                .child(button("Next track", false).on_click(cx.listener(move |v, _, _, cx| {
                    v.request.video_stream = Some((track + 1) % v.tracks);
                    cx.notify();
                }))));
        }
        if matches!(r.operation.as_str(), "isolate" | "all") {
            let mut profile = div().flex().gap_2().items_center().child("Separation");
            for (value, label) in [("quality", "BS-RoFormer"), ("fast", "MDX-Net")] {
                profile = profile.child(
                    button(label, r.profile.as_deref().unwrap_or("quality") == value).on_click(
                        cx.listener(move |v, _, _, cx| {
                            v.request.profile = Some(value.into());
                            cx.notify();
                        }),
                    ),
                );
            }
            let mut format = div().flex().gap_2().items_center().child("Vocals");
            for (value, label) in [("opus", "Opus"), ("wav", "WAV")] {
                format = format.child(
                    button(label, r.format.as_deref().unwrap_or("opus") == value).on_click(
                        cx.listener(move |v, _, _, cx| {
                            v.request.format = Some(value.into());
                            cx.notify();
                        }),
                    ),
                );
            }
            let mut audition = div()
                .flex()
                .items_center()
                .gap_2()
                .child(format!("{} s", self.offset / 1000));
            for (name, delta) in [("−10 s", -10000), ("+10 s", 10000)] {
                audition = audition.child(button(name, false).on_click(cx.listener(
                    move |v, _, _, cx| {
                        v.offset = (v.offset + delta).max(0);
                        cx.notify();
                    },
                )));
            }
            for (name, vocals) in [("Play mix", false), ("Play vocals", true)] {
                audition = audition.child(button(name, false).on_click(cx.listener(
                    move |v, _, _, cx| {
                        v.error = v.preview(vocals).err();
                        cx.notify();
                    },
                )));
            }
            page = page.child(profile).child(format).child(audition);
        }
        page.child(
            div()
                .flex()
                .child(
                    button("Replace existing outputs", r.overwrite).on_click(cx.listener(
                        |v, _, _, cx| {
                            v.request.overwrite = !v.request.overwrite;
                            cx.notify();
                        },
                    )),
                ),
        )
        .children(self.error.clone())
        .child(div().flex_1())
        .child(
            div()
                .flex()
                .justify_end()
                .gap_2()
                .child(button("Cancel", false).on_click(|_, w, _| w.remove_window()))
                .child(button("Run", true).on_click(cx.listener(|v, _, w, cx| v.confirm(w, cx)))),
        )
    }
}

fn title(operation: &str) -> &'static str {
    match operation {
        "isolate" => "Separate vocals",
        "all" => "Vocals and timing signals",
        "keyframes" => "Keyframes",
        _ => "Timing signals",
    }
}

pub(super) fn select(request: Export) -> Result<Option<Export>, String> {
    show(request, None).0
}

pub(super) fn run(request: Export, background: File) -> Result<Value, String> {
    let (result, reply) = show(request, Some(background));
    result.map(|_| reply)
}

fn show(mut request: Export, background: Option<File>) -> (Result<Option<Export>, String>, Value) {
    let tracks = video_tracks(&mut request);
    let result = Rc::new(RefCell::new(Ok(None)));
    let reply = Rc::new(RefCell::new(Value::Null));
    let saved = Rc::clone(&result);
    let answer = Rc::clone(&reply);
    Application::new().run(move |cx: &mut App| {
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(
            None,
            size(
                px(650.),
                px(match request.operation.as_str() {
                    "all" => 570.,
                    "keyframes" => 500.,
                    _ => 460.,
                }),
            ),
            cx,
        );
        let state = Rc::clone(&saved);
        if let Err(e) = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |w, cx| {
                w.set_window_title(&format!("Hephaestus · {}", title(&request.operation)));
                let form = cx.new(|_| Form {
                    request,
                    tracks,
                    result: state,
                    reply: answer,
                    background,
                    task: None,
                    error: None,
                    player: Player::default(),
                    offset: 0,
                });
                let weak = form.downgrade();
                w.on_window_should_close(cx, move |_, cx| {
                    weak.update(cx, |v, cx| v.close_requested(cx)).unwrap_or(true)
                });
                form
            },
        ) {
            *saved.borrow_mut() = Err(e.to_string());
            cx.quit();
        } else {
            hephaestus_frame::activate(cx);
        }
    });
    (result.replace(Ok(None)), reply.take())
}
