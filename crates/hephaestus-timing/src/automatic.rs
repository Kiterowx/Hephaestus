use crate::{
    export,
    monitor::{self, Event},
    progress::Progress,
};
use gpui::{
    App, Application, Bounds, Context, Div, FocusHandle, PathPromptOptions, Window, WindowBounds,
    WindowOptions, div, prelude::*, px, rgb, size,
};
use hephaestus_frame::number::{NumberEditor, NumberSpec, NumberState, number, number_key};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    fs::File,
    path::{Path, PathBuf},
    rc::Rc,
    sync::mpsc,
    time::Duration,
};

const SETTINGS: &[(&str, &str)] = &[
    ("Lead in", "lead_in_ms"),
    ("Lead out", "lead_out_ms"),
    ("Max in", "max_lead_in_ms"),
    ("Max out", "max_lead_out_ms"),
    ("KF start", "kf_start_range_ms"),
    ("KF end", "kf_end_range_ms"),
    ("KF back", "kf_back_ms"),
    ("Min duration", "duration_floor_ms"),
    ("Smooth", "smooth_ms"),
    ("Fill gap", "fill_gap_ms"),
    ("Min island", "min_island_ms"),
    ("Search", "outer_search_ms"),
    ("CPS limit", "cps_flag"),
];

const LOUD: &[(&str, &str, f64, f64, f64)] = &[
    ("Average dB", "scream_avg_db", -100., 0., 1.),
    ("Peak dB", "scream_sample_db", -100., 0., 1.),
    ("Loud %", "scream_loud_ratio", 0., 100., 1.),
    ("Samples", "scream_min_samples", 1., 250., 1.),
    ("Min Z", "scream_robust_z", 0., 5., 0.05),
];

const TOOL_UTILITIES: &[&str] = &[
    "Waveform",
    "Separate vocals",
    "Signals",
    "Keyframes",
    "All files",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Timing,
    Tools,
    Loud,
}

impl View {
    fn as_str(self) -> &'static str {
        match self {
            Self::Timing => "timing",
            Self::Tools => "tools",
            Self::Loud => "loud",
        }
    }

    fn window_title(self) -> &'static str {
        match self {
            Self::Timing => "Hephaestus · Timing",
            Self::Tools => "Hephaestus · Tools",
            Self::Loud => "Hephaestus · Detect loud lines",
        }
    }

    fn heading(self) -> &'static str {
        match self {
            Self::Timing => "Timing",
            Self::Tools => "Tools",
            Self::Loud => "Detect loud lines",
        }
    }

    fn review_heading(self) -> &'static str {
        match self {
            Self::Timing => "Timing · Review",
            Self::Tools => "Tools",
            Self::Loud => "Detect loud lines · Review",
        }
    }
}

enum ToolOutcome {
    Saved(Vec<String>),
    Failed(String),
}

fn parse_view(data: &Value) -> Result<View, String> {
    match data.get("audio_view") {
        None | Some(Value::Null) => Ok(View::Timing),
        Some(Value::String(s)) => match s.as_str() {
            "timing" => Ok(View::Timing),
            "tools" => Ok(View::Tools),
            "loud" => Ok(View::Loud),
            _ => Err("Invalid audio_view.".into()),
        },
        _ => Err("Invalid audio_view.".into()),
    }
}

fn normalize_utility(v: &Value) -> Result<&'static str, String> {
    match v.as_str() {
        Some("Waveform" | "waveform") => Ok("Waveform"),
        Some("Separate vocals" | "vocals" | "isolate") => Ok("Separate vocals"),
        Some("Signals" | "signals") => Ok("Signals"),
        Some("Keyframes" | "keyframes") => Ok("Keyframes"),
        Some("All files" | "all") => Ok("All files"),
        _ => Err("Unsupported tool utility.".into()),
    }
}

fn validate(data: &Value) -> Result<View, String> {
    if !data.is_object() {
        return Err("Invalid request.".into());
    }
    if !data["job"].is_null() {
        return Err("Pending jobs are not supported.".into());
    }
    let view = parse_view(data)?;
    if data["tools"] == true && view != View::Tools {
        return Err("Invalid view configuration.".into());
    }
    if !data["summary"].is_null() && !data["summary"].is_string() {
        return Err("Invalid summary.".into());
    }
    match view {
        View::Tools => {
            if !data["summary"].is_null() {
                return Err("Tools view does not support review.".into());
            }
            if !data["action"].is_null() {
                return Err("Unsupported action in Tools.".into());
            }
            if !data["utility"].is_null() {
                normalize_utility(&data["utility"])?;
            }
        }
        View::Timing => {
            if !data["utility"].is_null() {
                return Err("Tool utilities are only available in Tools.".into());
            }
            if !data["action"].is_null() && data["action"] != "manual" {
                return Err("Unsupported action in Timing.".into());
            }
        }
        View::Loud => {
            if !data["utility"].is_null() {
                return Err("Tool utilities are only available in Tools.".into());
            }
            if !data["action"].is_null() && data["action"] != "loud" {
                return Err("Unsupported action in Detect loud lines.".into());
            }
        }
    }
    Ok(view)
}

pub(super) fn is_tools(data: &Value) -> Result<bool, String> {
    Ok(validate(data)? == View::Tools)
}

fn name(v: &Value) -> String {
    Path::new(v.as_str().unwrap_or(""))
        .file_name()
        .map_or_else(|| "None".to_owned(), |p| p.to_string_lossy().into_owned())
}

fn button(label: &'static str, on: bool) -> gpui::Stateful<Div> {
    div()
        .id(label)
        .rounded_md()
        .cursor_pointer()
        .px_3()
        .py_1()
        .bg(rgb(if on { 0x875629 } else { 0x343a41 }))
        .hover(|d| d.bg(rgb(0x51575f)))
        .child(label)
}

fn row() -> Div {
    div().flex().items_center().gap_2().flex_wrap()
}

fn caption(s: &str) -> Div {
    div()
        .text_sm()
        .text_color(rgb(0xb7c5d0))
        .child(s.to_owned())
}

fn inputs(files: &[PathBuf], busy: bool) -> Result<Value, String> {
    let mut paths = json!({});
    for path in files {
        let file = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        let kind = if file.ends_with(".json") {
            "wave"
        } else if busy {
            [
                ("_retimes_30.txt", "sil30"),
                ("_retimes_40.txt", "sil40"),
                ("_retimes_50.txt", "sil50"),
                ("_retimes_vad.tsv", "vad"),
                ("_retimes_flux.tsv", "flux"),
                ("_envelope.tsv", "env"),
            ]
            .into_iter()
            .find(|(s, _)| file.ends_with(s))
            .map(|(_, k)| k)
            .ok_or_else(|| format!("Unrecognized signal: {file}"))?
        } else {
            return Err("Choose a Wave2json waveform (.json).".into());
        };
        if !paths[kind].is_null() {
            return Err(format!("Choose only one {kind} file."));
        }
        paths[kind] = json!(path);
    }
    Ok(paths)
}

fn prepare_timing(
    mut data: Value,
    manual: bool,
    sender: mpsc::Sender<Event>,
) -> Result<Value, String> {
    data["audio_view"] = json!("timing");
    let post = manual || data["mode"] == "Post-Timing";
    let raw = data["mode"] == "Raw Timing";
    let busy = data["detector"] == "Busy";
    let mut result = json!({
        "audio_view": "timing",
        "config": data["config"],
        "mode": data["mode"],
        "detector": data["detector"],
    });
    {
        let work_dir = || -> Result<PathBuf, String> {
            data["temp"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .ok_or_else(|| "Missing work folder.".to_owned())
        };
        let run = |op: &str, src: &Value, out: &Path, stream: &Value| {
            let mut p = Progress::channel(sender.clone());
            export::run(
                json!({
                    "operation": op,
                    "source": src,
                    "output": out,
                    "ffmpeg": data["ffmpeg"],
                    "home": data["home"],
                    "device": data["device"],
                    "stream": stream,
                    "video_stream": data["video_track"],
                }),
                Path::new("."),
                &mut p,
                None,
            )
        };
        if !raw && !(manual && data["keys"] == "Aegisub" && data["count"] == 0) {
            result["keys"] = data["keys"].clone();
            result["video_ms"] = data["video_ms"].clone();
            if data["keys"] == "Detect cuts" {
                let path = work_dir()?.join("cuts.log");
                run("keyframes", &data["video"], &path, &json!(0))?;
                result["log"] = json!(path);
            } else if data["keys"] == "Import log" {
                result["log"] = data["log"].clone();
            }
        }
        if !post {
            if data["source"] == "Import" {
                result["paths"] = data["paths"].clone();
            } else {
                let tmp = work_dir()?;
                let vocals = data["source"] == "Vocals";
                let audio = &data[if vocals { "vocals" } else { "audio" }];
                let track = if vocals {
                    json!(0)
                } else {
                    data["track"].clone()
                };
                let output = if busy {
                    tmp
                } else {
                    tmp.join("wave.json")
                };
                let reply = run(
                    if busy { "signals" } else { "waveform" },
                    audio,
                    &output,
                    &track,
                )?;
                let files: Vec<PathBuf> =
                    serde_json::from_value(reply["outputs"].clone()).map_err(|e| e.to_string())?;
                result["paths"] = inputs(&files, busy)?;
                result["audio_label"] = json!(format!(
                    "{} · track {}",
                    name(audio),
                    track.as_u64().unwrap_or(0) + 1
                ));
            }
        }
    }
    if manual {
        result["action"] = json!("manual");
        result["track"] = data["track"].clone();
        result["vocals"] = json!(data["source"] == "Vocals");
    }
    result["setup"] = data;
    Ok(result)
}

fn analyze_loud(mut data: Value, sender: mpsc::Sender<Event>) -> Result<Value, String> {
    let mut p = Progress::channel(sender);
    let vocals = data["source"] == "Vocals";
    let key = if vocals { "vocals" } else { "audio" };
    let source = PathBuf::from(
        data[key]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("Choose an audio file.")?,
    );
    let stream = if vocals {
        0
    } else {
        data["track"].as_u64().unwrap_or(0) as usize
    };
    let scope = if data["scope"] == "All dialogue" {
        "All dialogue"
    } else {
        "Selected lines"
    };
    let lines_key = if scope == "All dialogue" {
        "dialogue"
    } else {
        "lines"
    };
    let ff = export::tool(&data["ffmpeg"].as_str().map(PathBuf::from), "ffmpeg");
    let scores =
        crate::loud::analyze(&ff, &source, stream, &data["loud"], &data[lines_key], &mut p)?;
    data["audio_view"] = json!("loud");
    data["scope"] = json!(scope);
    let loud = data["loud"].clone();
    Ok(json!({
        "audio_view": "loud",
        "action": "loud",
        "scores": scores,
        "scope": scope,
        "loud": loud,
        "setup": data,
    }))
}

fn export_tools(d: &Value, sender: mpsc::Sender<Event>) -> Result<Value, String> {
    let mut p = Progress::channel(sender);
    let op = match normalize_utility(&d["utility"])? {
        "Waveform" => "waveform",
        "Separate vocals" => "isolate",
        "Signals" => "signals",
        "Keyframes" => "keyframes",
        "All files" => "all",
        _ => return Err("Unsupported tool utility.".into()),
    };
    let is_video = op == "keyframes";
    let vocals = !is_video && !matches!(op, "isolate" | "all") && d["source"] == "Vocals";
    let key = if is_video {
        "video"
    } else if vocals {
        "vocals"
    } else {
        "audio"
    };
    let source = PathBuf::from(
        d[key]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("Choose a media file.")?,
    );
    let stream = if is_video || vocals {
        0
    } else {
        d["track"].as_u64().unwrap_or(0)
    };
    let folder = d["folder"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| source.parent().map(Path::to_path_buf))
        .ok_or("Choose an output folder.")?;
    let mut req = json!({
        "source": source,
        "stream": stream,
        "home": d["home"],
        "ffmpeg": d["ffmpeg"],
        "device": d["device"],
        "separator": d["separator"],
        "model_dir": d["model_dir"],
        "video_stream": d["video_track"],
        "keyframe_suffix": d["suffix"],
        "operation": op,
        "output": folder,
        "overwrite": d["overwrite"] == true,
    });
    if matches!(op, "all" | "isolate") {
        req["profile"] = json!(if d["profile"] == "Quality" {
            "quality"
        } else {
            "fast"
        });
        req["format"] = json!(if d["format"] == "WAV" { "wav" } else { "opus" });
    }
    if op == "all" {
        req["video"] = d["video"].clone();
    }
    if op != "waveform" {
        return export::run(req, Path::new("."), &mut p, None);
    }
    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    let mut spans = Vec::new();
    if d["span"] == "Selected span" || d["span"] == "Each line" {
        let lines = d["lines"].as_array().ok_or("Select dialogue first.")?;
        for l in lines {
            let a = l["start_ms"].as_u64().ok_or("Invalid range.")?;
            let b = l["end_ms"].as_u64().ok_or("Invalid range.")?;
            if b > a {
                spans.push((a, b, 1));
            }
        }
        if spans.is_empty() {
            return Err("Select lines of positive duration.".into());
        }
        if d["span"] == "Selected span" {
            spans = vec![(
                spans.iter().map(|s| s.0).min().unwrap(),
                spans.iter().map(|s| s.1).max().unwrap(),
                spans.len(),
            )];
        }
    } else {
        spans.push((0, 0, 0));
    }
    let mut outputs = Vec::new();
    for (i, (a, b, n)) in spans.into_iter().enumerate() {
        let suffix = if d["span"] == "Each line" {
            format!("_{}_{}_{}", i + 1, a, b)
        } else if n > 0 {
            format!("_{a}_{b}")
        } else {
            String::new()
        };
        let dest = folder.join(format!("{stem}{suffix}.waveform.json"));
        req["output"] = json!(dest);
        if n > 0 {
            req["range"] = json!({"startMs": a, "endMs": b, "lineCount": n});
        }
        export::run(req.clone(), Path::new("."), &mut p, None)
            .map_err(|e| format!("{e}\nFiles already saved: {}", outputs.len()))?;
        outputs.push(dest);
    }
    Ok(json!({"outputs": outputs}))
}

pub(super) fn background(data: Value, pipe: File) -> Result<Value, String> {
    let view = validate(&data)?;
    if view != View::Tools {
        return Err("Background mode is only supported for Tools.".into());
    }
    monitor::acknowledge(pipe)?;
    show(data, View::Tools)?;
    Ok(json!({"background": true}))
}

pub(super) fn open(data: Value) -> Result<Value, String> {
    let view = validate(&data)?;
    show(data, view)
}

struct Form {
    view: View,
    data: Value,
    audio_tracks: Value,
    video_tracks: Value,
    focus: FocusHandle,
    numbers: NumberState,
    settings: bool,
    pending: bool,
    percent: u8,
    closing: bool,
    status: String,
    outcome: Option<ToolOutcome>,
    out: Rc<RefCell<Value>>,
}

impl NumberEditor for Form {
    fn numbers(&mut self) -> &mut NumberState {
        &mut self.numbers
    }

    fn change_number(
        &mut self,
        label: &'static str,
        value: f64,
        _: bool,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.view {
            View::Loud => {
                if let Some((_, key, ..)) = LOUD.iter().find(|(k, ..)| *k == label) {
                    self.data["loud"][*key] = json!(value);
                    cx.notify();
                }
            }
            View::Timing => {
                if let Some((_, key)) = SETTINGS.iter().find(|(k, _)| *k == label) {
                    self.data["config"][*key] = json!(value as i64);
                    cx.notify();
                }
            }
            View::Tools => {}
        }
    }
}

impl Form {
    fn choose(&mut self, key: &'static str, label: &'static str, cx: &mut Context<Self>) {
        self.status.clear();
        if self.view == View::Timing && (label == "Import" || label == "Import log") {
            let busy = label == "Import" && self.data["detector"] == "Busy";
            let picker = cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: busy,
                prompt: Some("Import".into()),
            });
            cx.spawn(async move |view, cx| {
                let picked = picker.await;
                let _ = view.update(cx, |v, cx| {
                    if let Ok(Ok(Some(files))) = picked
                        && !files.is_empty()
                    {
                        if key == "keys" {
                            v.data["log"] = json!(files[0]);
                        } else {
                            match inputs(&files, busy) {
                                Ok(p) => v.data["paths"] = p,
                                Err(e) => {
                                    v.status = e;
                                    cx.notify();
                                    return;
                                }
                            }
                        }
                        v.data[key] = json!(label);
                        cx.notify();
                    }
                });
            })
            .detach();
        } else {
            self.data[key] = json!(label);
        }
        cx.notify();
    }

    fn choices(&self, key: &'static str, labels: &[&'static str], cx: &mut Context<Self>) -> Div {
        let mut bar = row();
        for &label in labels {
            bar = bar.child(
                button(label, self.data[key] == label)
                    .on_click(cx.listener(move |v, _, _, cx| v.choose(key, label, cx))),
            );
        }
        bar
    }

    fn close(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.pending {
            return true;
        }
        self.closing = true;
        monitor::cancel();
        cx.notify();
        false
    }

    fn spawn_worker<F>(&mut self, label: &str, work: F, w: &mut Window, cx: &mut Context<Self>)
    where
        F: FnOnce(mpsc::Sender<Event>) -> Result<Value, String> + Send + 'static,
    {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let r = work(tx.clone());
            let _ = tx.send(Event::Done(r));
        });
        self.pending = true;
        self.percent = 0;
        self.status = label.to_owned();
        self.outcome = None;
        cx.notify();
        cx.spawn_in(w, async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                if !matches!(
                    view.update_in(cx, |v, w, cx| {
                        loop {
                            match rx.try_recv() {
                                Ok(Event::Progress(p, s)) => {
                                    v.percent = p;
                                    v.status = format!("{s}   {p}%");
                                    cx.notify();
                                }
                                Err(mpsc::TryRecvError::Empty) => return true,
                                done => {
                                    v.pending = false;
                                    if v.closing {
                                        w.remove_window();
                                        return false;
                                    }
                                    let result = match done {
                                        Ok(Event::Done(r)) => r,
                                        _ => Err("Operation stopped.".into()),
                                    };
                                    match v.view {
                                        View::Tools => {
                                            v.outcome = Some(match result {
                                                Ok(reply) => ToolOutcome::Saved(
                                                    reply["outputs"]
                                                        .as_array()
                                                        .into_iter()
                                                        .flatten()
                                                        .filter_map(|p| {
                                                            p.as_str().map(str::to_owned)
                                                        })
                                                        .collect(),
                                                ),
                                                Err(e) => ToolOutcome::Failed(e),
                                            });
                                            v.status.clear();
                                            cx.notify();
                                            return false;
                                        }
                                        View::Timing | View::Loud => match result {
                                            Ok(reply) => {
                                                *v.out.borrow_mut() = reply;
                                                w.remove_window();
                                                return false;
                                            }
                                            Err(e) => {
                                                v.status = e;
                                                cx.notify();
                                                return false;
                                            }
                                        },
                                    }
                                }
                            }
                        }
                    }),
                    Ok(true)
                ) {
                    break;
                }
            }
        })
        .detach();
    }

    fn start_timing(&mut self, manual: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.view != View::Timing {
            return;
        }
        let d = &self.data;
        let error = if manual {
            if d["audio"].as_str().filter(|s| !s.is_empty()).is_none() {
                "Load audio in Aegisub for manual correction."
            } else {
                ""
            }
        } else if d["mode"] != "Raw Timing" && d["keys"] == "Aegisub" && d["count"] == 0 {
            "Load keyframes, import a v1 log or detect cuts."
        } else if d["mode"] != "Raw Timing"
            && d["keys"] == "Import log"
            && d["log"].as_str().filter(|s| !s.is_empty()).is_none()
        {
            "Import a v1 keyframe log first."
        } else if d["mode"] != "Raw Timing"
            && d["keys"] == "Detect cuts"
            && d["video"].as_str().filter(|s| !s.is_empty()).is_none()
        {
            "Load video in Aegisub to detect cuts."
        } else if d["mode"] != "Raw Timing" && d["mapped"] != true {
            "Load video or timecodes in Aegisub to map frames."
        } else if d["mode"] != "Post-Timing"
            && d["source"] == "Import"
            && (d["paths"].is_null()
                || (d["detector"] == "Lazy" && d["paths"]["wave"].is_null()))
        {
            "Import a waveform for Lazy or timing signals for Busy."
        } else if d["mode"] != "Post-Timing"
            && d["source"] != "Import"
            && d[if d["source"] == "Vocals" { "vocals" } else { "audio" }]
                .as_str()
                .filter(|s| !s.is_empty())
                .is_none()
        {
            "Load audio in Aegisub or import timing signals."
        } else {
            ""
        };
        if !error.is_empty() {
            self.status = error.into();
            cx.notify();
            return;
        }
        let mut data = self.data.clone();
        data["video_ms"] = json!(
            export::duration_us(
                &self.video_tracks,
                data["video_track"].as_u64().unwrap_or(0) as usize
            )
            .map(|v| v / 1000)
        );
        self.spawn_worker(
            "Preparing timing",
            move |tx| prepare_timing(data, manual, tx),
            w,
            cx,
        );
    }

    fn start_loud(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.view != View::Loud {
            return;
        }
        let d = &self.data;
        let vocals = d["source"] == "Vocals";
        let media_key = if vocals { "vocals" } else { "audio" };
        if d[media_key].as_str().filter(|s| !s.is_empty()).is_none() {
            self.status = "Choose an audio file.".into();
            cx.notify();
            return;
        }
        let all_dialogue = d["scope"] == "All dialogue";
        let lines_key = if all_dialogue { "dialogue" } else { "lines" };
        if d[lines_key].as_array().is_none_or(Vec::is_empty) {
            self.status = if all_dialogue {
                "No dialogue lines available.".into()
            } else {
                "Select at least one dialogue line.".into()
            };
            cx.notify();
            return;
        }
        let data = self.data.clone();
        self.spawn_worker(
            "Detecting loud lines",
            move |tx| analyze_loud(data, tx),
            w,
            cx,
        );
    }

    fn start_tools(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.view != View::Tools {
            return;
        }
        let d = &self.data;
        let Ok(utility) = normalize_utility(&d["utility"]) else {
            self.status = "Unsupported tool utility.".into();
            cx.notify();
            return;
        };
        let is_video = utility == "Keyframes";
        let separation = matches!(utility, "Separate vocals" | "All files");
        let vocals = !is_video && !separation && d["source"] == "Vocals";
        let media_key = if is_video {
            "video"
        } else if vocals {
            "vocals"
        } else {
            "audio"
        };
        if d[media_key].as_str().filter(|s| !s.is_empty()).is_none() {
            self.status = if is_video {
                "Choose a video file.".into()
            } else {
                "Choose an audio file.".into()
            };
            cx.notify();
            return;
        }
        if utility == "Waveform" && (d["span"] == "Selected span" || d["span"] == "Each line") {
            let valid = d["lines"].as_array().is_some_and(|lines| {
                lines.iter().any(|l| {
                    matches!(
                        (l["start_ms"].as_u64(), l["end_ms"].as_u64()),
                        (Some(a), Some(b)) if b > a
                    )
                })
            });
            if !valid {
                self.status = "Select lines of positive duration.".into();
                cx.notify();
                return;
            }
        }
        let data = self.data.clone();
        self.spawn_worker("Exporting files", move |tx| export_tools(&data, tx), w, cx);
    }

    fn timing_settings(&self, cx: &mut Context<Self>) -> Div {
        let mut body = div().flex().flex_col().gap_3().child(caption(
            "Milliseconds except CPS · click a value to type · Enter to confirm",
        ));
        for group in SETTINGS.chunks(4) {
            let mut r = row();
            for &(label, key) in group {
                let value = self.data["config"][key].as_f64().unwrap_or(0.);
                let min = if matches!(key, "cps_flag" | "smooth_ms" | "min_island_ms") {
                    1.
                } else {
                    0.
                };
                let max: f64 = if key == "cps_flag" { 100. } else { 5000. };
                let default = self.data["defaults"][key].as_f64().unwrap_or(value);
                let spec = NumberSpec::new(label, min, max.max(value), 1., default);
                r = r.child(
                    div()
                        .w(px(166.))
                        .child(number(spec, value, &self.numbers, cx)),
                );
            }
            body = body.child(r);
        }
        let mut flags = row();
        for (label, key) in [
            ("Auto Otsu", "auto_otsu"),
            ("Edge cleanup", "edge_spill_cleanup"),
            ("Skip signs", "skip_signs"),
            ("Show details", "show_stats"),
        ] {
            let selected = self.data["config"][key] == true;
            flags = flags.child(button(label, selected).on_click(cx.listener(
                move |v, _, _, cx| {
                    v.data["config"][key] = json!(!selected);
                    cx.notify();
                },
            )));
        }
        body = body.child(flags);
        for (key, label) in [("style_filter", "Style"), ("extra_style", "Extra style")] {
            let current = &self.data["config"][key];
            body = body.child(
                row()
                    .child(
                        button(label, false).on_click(cx.listener(move |v, _, _, cx| {
                            if let Some(styles) = v.data["styles"].as_array()
                                && !styles.is_empty()
                            {
                                let mut choices = styles.clone();
                                if key == "extra_style" {
                                    choices.drain(..3.min(choices.len()));
                                    choices.insert(0, json!(""));
                                }
                                let i = choices
                                    .iter()
                                    .position(|s| s == &v.data["config"][key])
                                    .map_or(0, |i| (i + 1) % choices.len());
                                v.data["config"][key] = choices[i].clone();
                                cx.notify();
                            }
                        })),
                    )
                    .child(
                        current
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .unwrap_or("None")
                            .to_owned(),
                    ),
            );
        }
        body
    }

    fn tracks(&self, video: bool, cx: &mut Context<Self>) -> Div {
        let (key, metadata, label) = if video {
            ("video_track", &self.video_tracks, "Video track")
        } else {
            ("track", &self.audio_tracks, "Audio track")
        };
        let n = metadata["streams"].as_array().map_or(0, Vec::len);
        if n < 2 {
            return row();
        }
        let i = self.data[key].as_u64().unwrap_or(0) as usize;
        let lang = metadata["streams"][i]["tags"]["language"]
            .as_str()
            .unwrap_or("");
        row()
            .child(
                button(label, false).on_click(cx.listener(move |v, _, _, cx| {
                    v.data[key] = json!((i + 1) % n);
                    cx.notify();
                })),
            )
            .child(format!("{} / {n}  {lang}", i + 1))
    }

    fn browse(&mut self, key: &'static str, cx: &mut Context<Self>) {
        let folder = key == "folder";
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: Some("Select".into()),
        });
        cx.spawn(async move |view, cx| {
            if let Ok(Ok(Some(files))) = picker.await
                && let Some(path) = files.first()
            {
                let _ = view.update(cx, |v, cx| {
                    v.status.clear();
                    v.data[key] = json!(path);
                    if !folder {
                        let ff =
                            export::tool(&v.data["ffmpeg"].as_str().map(PathBuf::from), "ffmpeg");
                        if key == "video" {
                            v.video_tracks = export::probe(&ff, path, "V").unwrap_or_default();
                            v.data["video_track"] = json!(export::default_video(&v.video_tracks));
                        } else {
                            v.audio_tracks = export::probe(&ff, path, "a").unwrap_or_default();
                            v.data["source"] = json!("Audio");
                            v.data["track"] = json!(0);
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn tools_setup(&self, cx: &mut Context<Self>) -> Div {
        let d = &self.data;
        let op = d["utility"].as_str().unwrap_or("Waveform");
        let mut body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.choices("utility", TOOL_UTILITIES, cx));
        let separation = matches!(op, "Separate vocals" | "All files");
        if op != "Keyframes" {
            if !separation && !d["vocals"].is_null() {
                body = body.child(self.choices("source", &["Audio", "Vocals"], cx));
            }
            let voice = !separation && d["source"] == "Vocals";
            body = body.child(
                row()
                    .child(
                        button("Audio file", false)
                            .on_click(cx.listener(|v, _, _, cx| v.browse("audio", cx))),
                    )
                    .child(name(&d[if voice { "vocals" } else { "audio" }]))
                    .when(!voice, |r| r.child(self.tracks(false, cx))),
            );
        }
        if matches!(op, "Keyframes" | "All files") {
            body = body.child(
                row()
                    .child(
                        button("Video file", false)
                            .on_click(cx.listener(|v, _, _, cx| v.browse("video", cx))),
                    )
                    .child(name(&d["video"]))
                    .child(self.tracks(true, cx)),
            );
        }
        if separation {
            body = body
                .child(self.choices("profile", &["Fast", "Quality"], cx))
                .child(caption("Fast uses MDX-Net. Quality uses BS-RoFormer."))
                .child(self.choices("format", &["Opus", "WAV"], cx));
        }
        if op == "Waveform" {
            body =
                body.child(self.choices("span", &["Full audio", "Selected span", "Each line"], cx));
        }
        let overwrite = d["overwrite"] == true;
        body.child(
            row()
                .child(
                    button("Output folder", false)
                        .on_click(cx.listener(|v, _, _, cx| v.browse("folder", cx))),
                )
                .child(button("Overwrite files", overwrite).on_click(cx.listener(
                    move |v, _, _, cx| {
                        v.data["overwrite"] = json!(!overwrite);
                        cx.notify();
                    },
                ))),
        )
        .child(caption(
            d["folder"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("Save next to source"),
        ))
    }

    fn loud_setup(&self, cx: &mut Context<Self>) -> Div {
        let d = &self.data;
        let voice = d["source"] == "Vocals";
        let selected_count = d["lines"]
            .as_array()
            .map(Vec::len)
            .or_else(|| d["selected"].as_u64().map(|n| n as usize));
        let dialogue_count = d["dialogue"].as_array().map(Vec::len);
        let scope_label = if d["scope"] == "All dialogue" {
            match dialogue_count {
                Some(n) => format!("Scope · All dialogue ({n} lines)"),
                None => "Scope · All dialogue".to_owned(),
            }
        } else {
            match selected_count {
                Some(n) => format!("Scope · Selected lines ({n} lines)"),
                None => "Scope · Selected lines".to_owned(),
            }
        };
        let mut body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(caption(
                "Flag loud intervals in Effect with [SCREAM]. Times are unchanged.",
            ));
        if !d["vocals"].is_null() {
            body = body.child(self.choices("source", &["Audio", "Vocals"], cx));
        }
        body = body
            .child(
                row()
                    .child(
                        button("Audio file", false)
                            .on_click(cx.listener(|v, _, _, cx| v.browse("audio", cx))),
                    )
                    .child(name(&d[if voice { "vocals" } else { "audio" }]))
                    .when(!voice, |r| r.child(self.tracks(false, cx))),
            )
            .child(self.choices("scope", &["Selected lines", "All dialogue"], cx))
            .child(caption(&scope_label))
            .child(caption("Thresholds · click a value to type · Enter to confirm"));
        for group in LOUD.chunks(3) {
            let mut r = row();
            for &(label, key, lo, hi, step) in group {
                let value = d["loud"][key].as_f64().unwrap_or(lo);
                let default = d["loud_defaults"][key].as_f64().unwrap_or(value);
                r = r.child(div().w(px(205.)).child(number(
                    NumberSpec::new(label, lo.min(value), hi.max(value), step, default),
                    value,
                    &self.numbers,
                    cx,
                )));
            }
            body = body.child(r);
        }
        let clean = d["loud"]["scream_clean_previous"] == true;
        body.child(
            row().child(
                button("Replace previous flags", clean).on_click(cx.listener(
                    move |v, _, _, cx| {
                        v.data["loud"]["scream_clean_previous"] = json!(!clean);
                        cx.notify();
                    },
                )),
            ),
        )
    }

    fn timing_setup(&self, cx: &mut Context<Self>) -> Div {
        let d = &self.data;
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(caption(&format!(
                "{} selected · style {}",
                d["selected"].as_u64().unwrap_or(0),
                d["config"]["style_filter"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("All")
            )))
            .child(self.choices("mode", &["Full Timing", "Raw Timing", "Post-Timing"], cx));
        if d["mode"] != "Post-Timing" {
            let busy = d["detector"] == "Busy";
            body = body
                .child(caption(if busy {
                    "Voice · generate signals or import multiple Retimes, envelope and waveform files"
                } else {
                    "Voice · generate a waveform or import Wave2json"
                }))
                .child(self.choices("detector", &["Lazy", "Busy"], cx));
            let mut opts = Vec::new();
            if !d["audio"].is_null() {
                opts.push("Audio");
            }
            if !d["vocals"].is_null() {
                opts.push("Vocals");
            }
            opts.push("Import");
            let mut source = self.choices("source", &opts, cx);
            if d["source"] == "Audio" {
                source = source.child(self.tracks(false, cx));
            }
            let desc = match d["source"].as_str() {
                Some("Audio") => name(&d["audio"]),
                Some("Vocals") => name(&d["vocals"]),
                _ => d["paths"]
                    .as_object()
                    .map(|p| {
                        p.iter()
                            .filter(|(k, _)| busy || k.as_str() == "wave")
                            .map(|(_, v)| name(v))
                            .collect::<Vec<_>>()
                            .join(" · ")
                    })
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Choose files".into()),
            };
            body = body.child(source).child(caption(&desc));
        } else {
            body = body.child(caption("Use existing line times · no voice detection"));
        }
        if d["mode"] != "Raw Timing" {
            let opts = if d["video"].is_null() {
                vec!["Aegisub", "Import log"]
            } else {
                vec!["Aegisub", "Detect cuts", "Import log"]
            };
            let mut keys = self.choices("keys", &opts, cx);
            if d["keys"] == "Detect cuts" {
                keys = keys.child(self.tracks(true, cx));
            }
            let desc = match d["keys"].as_str() {
                Some("Detect cuts") => format!("Scene changes · {}", name(&d["video"])),
                Some("Import log") => format!("Aegisub v1 · {}", name(&d["log"])),
                _ => format!(
                    "{} loaded · {}",
                    d["count"].as_u64().unwrap_or(0),
                    if d["active_log"].is_null() {
                        name(&d["video"])
                    } else {
                        name(&d["active_log"])
                    }
                ),
            };
            let c = &d["config"];
            body = body
                .child(caption(&format!(
                    "Keyframes · start {} ms · end {} ms · back {} ms",
                    c["kf_start_range_ms"].as_i64().unwrap_or(0),
                    c["kf_end_range_ms"].as_i64().unwrap_or(0),
                    c["kf_back_ms"].as_i64().unwrap_or(0)
                )))
                .child(keys)
                .child(caption(&desc));
        } else {
            body = body.child(caption("Voice boundaries only · no keyframes or padding"));
        }
        body
    }
}

impl Render for Form {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div()
            .size_full()
            .flex()
            .flex_col()
            .p_5()
            .gap_3()
            .bg(rgb(0x20252b))
            .text_color(rgb(0xf0eee9))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|v, e: &gpui::KeyDownEvent, w, cx| {
                let editing_numbers = !v.pending
                    && v.data["summary"].is_null()
                    && ((v.view == View::Timing && v.settings) || v.view == View::Loud);
                if editing_numbers && number_key(v, e, w, cx) {
                    return;
                }
                if e.keystroke.key == "escape" && v.close(cx) {
                    w.remove_window();
                }
            }));
        let cancel = button("Cancel", false).on_click(cx.listener(|v, _, w, cx| {
            if v.close(cx) {
                w.remove_window();
            }
        }));
        let scroll = div()
            .flex_1()
            .min_h_0()
            .id("timing-content")
            .overflow_y_scroll();
        if self.pending {
            return root
                .child(div().text_xl().child(self.view.heading()))
                .child(if self.closing {
                    "Cancelling".to_owned()
                } else {
                    self.status.clone()
                })
                .child(
                    div().h(px(5.)).w_full().bg(rgb(0x343a41)).child(
                        div()
                            .h_full()
                            .w(gpui::relative(self.percent as f32 / 100.))
                            .bg(rgb(0xe89643)),
                    ),
                )
                .child(row().child(cancel));
        }
        if self.view != View::Tools
            && let Some(message) = self.data["summary"].as_str()
        {
            let mut footer = row()
                .child(button("Back", false).on_click(cx.listener(|v, _, w, _| {
                    *v.out.borrow_mut() = json!({
                        "back": true,
                        "audio_view": v.view.as_str(),
                    });
                    w.remove_window();
                })))
                .child(cancel);
            if self.data["ready"].as_bool().unwrap_or(true) {
                let apply_label = match (self.view, self.data["scope"].as_str()) {
                    (View::Loud, Some("All dialogue")) => "Apply to all dialogue",
                    (View::Loud, Some("Selected lines")) => "Apply to selection",
                    (View::Loud, _) => "Apply",
                    (View::Timing, _) => "Apply to selection",
                    (View::Tools, _) => "Apply",
                };
                footer = footer.child(button(apply_label, true).on_click(cx.listener(
                    |v, _, w, _| {
                        let mut reply = json!({
                            "apply": true,
                            "audio_view": v.view.as_str(),
                        });
                        if v.view == View::Loud
                            && let Some(scope) = v.data["scope"].as_str()
                        {
                            reply["scope"] = json!(scope);
                        }
                        *v.out.borrow_mut() = reply;
                        w.remove_window();
                    },
                )));
            }
            let mut page = root.child(div().text_xl().child(self.view.review_heading()));
            if self.view == View::Loud
                && let Some(scope) = self.data["scope"].as_str()
            {
                page = page.child(caption(&format!("Scope · {scope}")));
            }
            return page.child(scroll.child(message.to_owned())).child(footer);
        }
        match self.view {
            View::Tools => {
                if let Some(outcome) = &self.outcome {
                    let back = button("Back", false).on_click(cx.listener(|v, _, _, cx| {
                        v.outcome = None;
                        v.status.clear();
                        cx.notify();
                    }));
                    let close = button("Close", true).on_click(|_, w, _| w.remove_window());
                    return match outcome {
                        ToolOutcome::Saved(files) => root
                            .child(div().text_xl().child("Tools · Completed"))
                            .child(caption(&format!("Saved {} file(s)", files.len())))
                            .child(
                                scroll.child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .children(files.iter().map(|p| div().child(p.clone()))),
                                ),
                            )
                            .child(row().child(back).child(close)),
                        ToolOutcome::Failed(err) => root
                            .child(div().text_xl().child("Tools · Not completed"))
                            .child(
                                scroll.child(div().text_color(rgb(0xffad85)).child(err.clone())),
                            )
                            .child(row().child(back).child(close)),
                    };
                }
                root.child(div().text_xl().child("Tools"))
                    .child(scroll.child(self.tools_setup(cx)))
                    .when(!self.status.is_empty(), |d| {
                        d.child(div().text_color(rgb(0xffad85)).child(self.status.clone()))
                    })
                    .child(
                        row()
                            .child(button("Close", false).on_click(|_, w, _| w.remove_window()))
                            .child(
                                button("Export", true)
                                    .on_click(cx.listener(|v, _, w, cx| v.start_tools(w, cx))),
                            ),
                    )
            }
            View::Loud => {
                let mut footer = row();
                if self.data["loud_defaults"].is_object() {
                    footer = footer.child(button("Defaults", false).on_click(cx.listener(
                        |v, _, _, cx| {
                            v.data["loud"] = v.data["loud_defaults"].clone();
                            v.numbers = NumberState::default();
                            v.status.clear();
                            cx.notify();
                        },
                    )));
                }
                footer = footer.child(cancel).child(
                    button("Analyze", true)
                        .on_click(cx.listener(|v, _, w, cx| v.start_loud(w, cx))),
                );
                root.child(div().text_xl().child("Detect loud lines"))
                    .child(scroll.child(self.loud_setup(cx)))
                    .when(!self.status.is_empty(), |d| {
                        d.child(div().text_color(rgb(0xffad85)).child(self.status.clone()))
                    })
                    .child(footer)
            }
            View::Timing => {
                if self.settings {
                    return root
                        .child(div().text_xl().child("Timing · Settings"))
                        .child(scroll.child(self.timing_settings(cx)))
                        .child(
                            row()
                                .child(button("Defaults", false).on_click(cx.listener(
                                    |v, _, _, cx| {
                                        v.data["config"] = v.data["defaults"].clone();
                                        v.numbers = NumberState::default();
                                        cx.notify();
                                    },
                                )))
                                .child(button("Back", true).on_click(cx.listener(
                                    |v, _, _, cx| {
                                        v.settings = false;
                                        v.numbers = NumberState::default();
                                        cx.notify();
                                    },
                                ))),
                        );
                }
                let mut footer = row().child(button("Settings", false).on_click(cx.listener(
                    |v, _, _, cx| {
                        v.settings = true;
                        cx.notify();
                    },
                )));
                if !self.data["audio"].is_null() {
                    footer = footer.child(
                        button("Manual correction", false)
                            .on_click(cx.listener(|v, _, w, cx| v.start_timing(true, w, cx))),
                    );
                }
                root.child(div().text_xl().child("Timing"))
                    .child(scroll.child(self.timing_setup(cx)))
                    .when(!self.status.is_empty(), |d| {
                        d.child(div().text_color(rgb(0xffad85)).child(self.status.clone()))
                    })
                    .child(
                        footer.child(cancel).child(
                            button("Preview timing", true)
                                .on_click(cx.listener(|v, _, w, cx| v.start_timing(false, w, cx))),
                        ),
                    )
            }
        }
    }
}

fn show(mut data: Value, view: View) -> Result<Value, String> {
    let out = Rc::new(RefCell::new(Value::Null));
    let saved = out.clone();
    let ffmpeg = export::tool(&data["ffmpeg"].as_str().map(PathBuf::from), "ffmpeg");
    let probe = |key: &str, kind: &str| {
        data[key]
            .as_str()
            .and_then(|p| export::probe(&ffmpeg, Path::new(p), kind))
            .unwrap_or(Value::Null)
    };
    let audio_tracks = probe("audio", "a");
    let video_tracks = probe("video", "V");
    data["audio_view"] = json!(view.as_str());
    if data["track"].is_null() {
        data["track"] = json!(0);
    }
    if data["video_track"].is_null() {
        data["video_track"] = json!(export::default_video(&video_tracks));
    }
    match view {
        View::Timing => {
            if data["mode"].is_null() {
                data["mode"] = json!("Full Timing");
            }
            if data["detector"].is_null() {
                data["detector"] = json!("Lazy");
            }
            if data["keys"].is_null() {
                data["keys"] = json!("Aegisub");
            }
            if data["source"].is_null() {
                data["source"] = json!(if !data["vocals"].is_null() {
                    "Vocals"
                } else if !data["audio"].is_null() {
                    "Audio"
                } else {
                    "Import"
                });
            }
            if !data["config"].is_object() {
                data["config"] = if data["defaults"].is_object() {
                    data["defaults"].clone()
                } else {
                    json!({})
                };
            }
        }
        View::Tools => {
            let utility = if data["utility"].is_null() {
                "Waveform"
            } else {
                normalize_utility(&data["utility"])?
            };
            data["utility"] = json!(utility);
            if data["source"] != "Vocals" || data["vocals"].is_null() {
                data["source"] = json!(if data["audio"].is_null() && !data["vocals"].is_null() {
                    "Vocals"
                } else {
                    "Audio"
                });
            }
            if data["span"].is_null() {
                data["span"] = json!("Full audio");
            }
            if data["profile"].is_null() {
                data["profile"] = json!("Fast");
            }
            if data["format"].is_null() {
                data["format"] = json!("Opus");
            }
        }
        View::Loud => {
            if data["source"] != "Vocals" || data["vocals"].is_null() {
                data["source"] = json!(if data["audio"].is_null() && !data["vocals"].is_null() {
                    "Vocals"
                } else {
                    "Audio"
                });
            }
            if data["summary"].is_null()
                && data["scope"] != "Selected lines"
                && data["scope"] != "All dialogue"
            {
                let empty_selection = data["lines"].as_array().is_some_and(Vec::is_empty)
                    && data["dialogue"].as_array().is_some_and(|d| !d.is_empty());
                data["scope"] = json!(if empty_selection {
                    "All dialogue"
                } else {
                    "Selected lines"
                });
            }
            if !data["loud"].is_object() {
                data["loud"] = json!({
                    "scream_avg_db": -14.0,
                    "scream_sample_db": -3.0,
                    "scream_loud_ratio": 25.0,
                    "scream_min_samples": 8.0,
                    "scream_robust_z": 1.5,
                    "scream_clean_previous": true,
                });
            }
            if data["loud_defaults"].is_null() {
                data["loud_defaults"] = data["loud"].clone();
            }
        }
    }
    Application::new().run(move |cx: &mut App| {
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(780.), px(540.)), cx);
        let reply = saved.clone();
        if let Err(e) = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |w, cx| {
                w.set_window_title(view.window_title());
                let focus = cx.focus_handle();
                w.focus(&focus);
                let form = cx.new(|_| Form {
                    view,
                    data,
                    focus,
                    audio_tracks,
                    video_tracks,
                    numbers: NumberState::default(),
                    settings: false,
                    pending: false,
                    percent: 0,
                    closing: false,
                    status: String::new(),
                    outcome: None,
                    out: reply,
                });
                let weak = form.downgrade();
                w.on_window_should_close(cx, move |_, cx| {
                    weak.update(cx, |v, cx| v.close(cx)).unwrap_or(true)
                });
                form
            },
        ) {
            *saved.borrow_mut() = json!({"error": e.to_string()});
            cx.quit();
        } else {
            cx.activate(true);
        }
    });
    Ok(out.take())
}
