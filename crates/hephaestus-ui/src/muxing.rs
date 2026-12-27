use super::button;
use gpui::{
    App, Application, Bounds, ClipboardItem, Context, FocusHandle, KeyDownEvent, PathPromptOptions,
    Window, WindowBounds, WindowOptions, div, prelude::*, px, relative, rgb, size,
};
use hephaestus_muxing::{Chapters, Composer};
use serde_json::Value;
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

type Outcome = Rc<RefCell<Result<Option<Value>, String>>>;

#[derive(Clone, Copy, PartialEq)]
enum Field {
    Name,
    Language,
    Group,
    Series,
    Episode,
    Credit,
    ReleaseDir,
    Output,
}

#[derive(Clone, Copy)]
enum Browse {
    Tracks,
    Chapters,
    Fonts,
    Attachments,
    ReleaseDir,
}

#[derive(Clone)]
struct DragTrack {
    index: usize,
    label: String,
}

impl Render for DragTrack {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .rounded_md()
            .px_3()
            .py_1()
            .bg(rgb(0x47423b))
            .text_color(rgb(0xffffff))
            .child(self.label.clone())
    }
}

struct Editor {
    project: Composer,
    active: usize,
    editing: Option<Field>,
    replace_text: bool,
    focus: FocusHandle,
    busy: bool,
    cancelling: bool,
    ticks: usize,
    completed: Option<Value>,
    copied: Option<&'static str>,
    error: Option<String>,
    outcome: Outcome,
}

fn json_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

fn json_warning(value: &Value) -> Option<String> {
    json_str(value, "warning").map(str::to_owned)
}

fn json_fonts(value: &Value) -> Option<u64> {
    value.get("fonts")?.as_u64()
}

fn completion_summary(value: &Value) -> String {
    let mut lines = Vec::new();
    if let Some(path) = json_str(value, "path") {
        lines.push(format!("Path: {path}"));
    }
    if let Some(group) = json_str(value, "group") {
        lines.push(format!("Group: {group}"));
    }
    if let Some(crc32) = json_str(value, "crc32") {
        lines.push(format!("CRC32: {crc32}"));
    }
    if let Some(sha256) = json_str(value, "sha256") {
        lines.push(format!("SHA-256: {sha256}"));
    }
    if let Some(fonts) = json_fonts(value) {
        lines.push(format!("Fonts: {fonts}"));
    }
    if let Some(warning) = json_warning(value) {
        lines.push(format!("Warning: {warning}"));
    }
    if lines.is_empty() {
        value.to_string()
    } else {
        lines.join("\n")
    }
}

impl Editor {
    fn move_track(&mut self, from: usize, to: usize) {
        if from != to && from < self.project.rows.len() && to < self.project.rows.len() {
            let row = self.project.rows.remove(from);
            self.project.rows.insert(to, row);
            self.active = to;
            self.editing = None;
        }
    }

    fn field_value(&self, field: Field) -> Option<String> {
        match field {
            Field::Name => self.project.rows.get(self.active).map(|r| r.name.clone()),
            Field::Language => self
                .project
                .rows
                .get(self.active)
                .map(|r| r.language.clone()),
            Field::Group => Some(self.project.group.clone()),
            Field::Series => Some(self.project.series.clone()),
            Field::Episode => Some(self.project.episode.clone()),
            Field::Credit => Some(self.project.credit.clone()),
            Field::ReleaseDir => Some(self.project.release_dir.to_string_lossy().into_owned()),
            Field::Output => Some(self.project.output.to_string_lossy().into_owned()),
        }
    }

    fn set_field_value(&mut self, field: Field, value: String) {
        match field {
            Field::Name => {
                if let Some(row) = self.project.rows.get_mut(self.active) {
                    row.name = value;
                }
            }
            Field::Language => {
                if let Some(row) = self.project.rows.get_mut(self.active) {
                    row.language = value;
                }
            }
            Field::Group => self.project.group = value,
            Field::Series => self.project.series = value,
            Field::Episode => self.project.episode = value,
            Field::Credit => self.project.credit = value,
            Field::ReleaseDir => self.project.release_dir = PathBuf::from(value),
            Field::Output => self.project.output = PathBuf::from(value),
        }
    }

    fn next_field(&self, current: Field, backwards: bool) -> Field {
        let mut order = Vec::new();
        if self.project.tagged {
            order.extend([
                Field::Group,
                Field::Episode,
                Field::Series,
                Field::Credit,
                Field::ReleaseDir,
            ]);
        }
        if self.project.rows.get(self.active).is_some() {
            order.extend([Field::Name, Field::Language]);
        }
        if !self.project.tagged {
            order.push(Field::Output);
        }
        let Some(pos) = order.iter().position(|&f| f == current) else {
            return current;
        };
        let index = if backwards {
            (pos + order.len() - 1) % order.len()
        } else {
            (pos + 1) % order.len()
        };
        order[index]
    }

    fn type_text(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.completed.is_some() {
            return;
        }
        let Some(field) = self.editing else { return };
        let Some(mut text) = self.field_value(field) else {
            self.editing = None;
            return;
        };
        let ks = &event.keystroke;
        match ks.key.as_str() {
            "escape" | "enter" => self.editing = None,
            "tab" => {
                self.editing = Some(self.next_field(field, ks.modifiers.shift));
                self.replace_text = true;
            }
            "right" | "end" => self.replace_text = false,
            "a" if ks.modifiers.control || ks.modifiers.platform => self.replace_text = true,
            "c" if ks.modifiers.control || ks.modifiers.platform => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            "backspace" | "delete" => {
                if self.replace_text {
                    text.clear();
                } else {
                    text.pop();
                }
                self.replace_text = false;
                self.copied = None;
                self.set_field_value(field, text);
            }
            _ => {
                let value = if (ks.modifiers.control || ks.modifiers.platform) && ks.key == "v" {
                    cx.read_from_clipboard().and_then(|v| v.text())
                } else if !ks.modifiers.control && !ks.modifiers.platform {
                    ks.key_char.clone()
                } else {
                    None
                };
                if let Some(value) = value {
                    if self.replace_text {
                        text.clear();
                    }
                    self.replace_text = false;
                    self.copied = None;
                    text.extend(value.chars().filter(|c| !c.is_control()));
                    self.set_field_value(field, text);
                }
            }
        }
        cx.notify();
    }

    fn bare_input(
        &self,
        id: &'static str,
        field: Field,
        value: String,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let focused = self.editing == Some(field);
        div()
            .id(id)
            .flex_1()
            .min_w_0()
            .rounded_md()
            .px_3()
            .py_1()
            .min_h(px(30.))
            .bg(rgb(if focused { 0x504635 } else { 0x30343b }))
            .flex()
            .items_center()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(focused && self.replace_text && !value.is_empty(), |text| {
                        text.bg(rgb(0xf2bb6a)).text_color(rgb(0x1c2025))
                    })
                    .child(if focused && (!self.replace_text || value.is_empty()) {
                        format!("{value}▏")
                    } else {
                        value
                    }),
            )
            .when(!self.busy, |el| {
                el.on_click(cx.listener(move |view, _, window, cx| {
                    view.editing = Some(field);
                    view.replace_text = true;
                    view.focus.focus(window);
                    cx.notify();
                }))
            })
    }

    fn input(
        &self,
        label: &'static str,
        field: Field,
        value: String,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_xs().text_color(rgb(0xb8b8b8)).child(label))
            .child(self.bare_input(label, field, value, cx))
    }

    fn browse(&mut self, kind: Browse, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.editing = None;
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: !matches!(kind, Browse::Fonts | Browse::ReleaseDir),
            directories: matches!(kind, Browse::Fonts | Browse::ReleaseDir),
            multiple: !matches!(kind, Browse::Chapters | Browse::ReleaseDir),
            prompt: Some(
                match kind {
                    Browse::Tracks => "Add media tracks",
                    Browse::Chapters => "Choose XML or OGM chapters",
                    Browse::Fonts => "Add font folders",
                    Browse::Attachments => "Add attachments",
                    Browse::ReleaseDir => "Choose output folder",
                }
                .into(),
            ),
        });
        cx.spawn(async move |view, cx| {
            let result = paths.await;
            let _ = view.update(cx, |view, cx| {
                match result {
                    Ok(Ok(Some(paths))) => {
                        view.error = None;
                        view.copied = None;
                        for path in paths {
                            match kind {
                                Browse::Tracks => {
                                    let had_chapter_sources =
                                        !view.project.chapter_sources.is_empty();
                                    if let Err(e) = view.project.add_source(&path) {
                                        view.error = Some(e);
                                        break;
                                    }
                                    if view.project.output.as_os_str().is_empty() {
                                        if let Some(stem) = path.file_stem() {
                                            view.project.output = path.with_file_name(format!(
                                                "{} - mux.mkv",
                                                stem.to_string_lossy()
                                            ));
                                        }
                                    }
                                    if view.project.release_dir.as_os_str().is_empty() {
                                        if let Some(parent) = path.parent() {
                                            view.project.release_dir = parent.join("releases");
                                        }
                                    }
                                    if !had_chapter_sources && view.project.chapters.is_none() {
                                        if let Some(first) =
                                            view.project.chapter_sources.first().cloned()
                                        {
                                            view.project.chapters = Some(Chapters::Source(first));
                                        }
                                    }
                                    if view.active >= view.project.rows.len() {
                                        view.active = 0;
                                    }
                                }
                                Browse::Chapters => {
                                    view.project.chapters = Some(Chapters::File(path))
                                }
                                Browse::Fonts => {
                                    if !view.project.font_dirs.contains(&path) {
                                        view.project.font_dirs.push(path);
                                    }
                                }
                                Browse::Attachments => {
                                    if !view.project.attachments.contains(&path) {
                                        view.project.attachments.push(path);
                                    }
                                }
                                Browse::ReleaseDir => view.project.release_dir = path,
                            }
                        }
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(e)) => view.error = Some(e.to_string()),
                    Err(e) => view.error = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn output(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.editing = None;
        let p = &self.project.output;
        let dir = p
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .or_else(|| {
                (!self.project.release_dir.as_os_str().is_empty())
                    .then_some(self.project.release_dir.as_path())
            })
            .unwrap_or(Path::new("."));
        let paths = cx.prompt_for_new_path(dir, p.file_name().and_then(|n| n.to_str()));
        cx.spawn(async move |view, cx| {
            let result = paths.await;
            let _ = view.update(cx, |view, cx| {
                match result {
                    Ok(Ok(Some(path))) => {
                        view.project.output = path;
                        view.error = None;
                        view.copied = None;
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(e)) => view.error = Some(e.to_string()),
                    Err(e) => view.error = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.editing = None;
        self.copied = None;
        if !self.project.rows.iter().any(|r| r.selected) {
            self.error = Some("Select at least one track.".into());
            cx.notify();
            return;
        }
        if !self.project.tagged
            && (self.project.output.as_os_str().is_empty() || self.project.output.exists())
        {
            self.error = Some("Choose a new output file.".into());
            cx.notify();
            return;
        }
        self.project.reset_cancel();
        self.busy = true;
        self.cancelling = false;
        self.ticks = 0;
        self.error = None;
        self.completed = None;
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
                if !matches!(
                    view.update(cx, |v, cx| {
                        if v.busy {
                            v.ticks = v.ticks.wrapping_add(1);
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
        let project = self.project.clone();
        let task = cx
            .background_executor()
            .spawn(async move { project.submit() });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |v, cx| {
                v.busy = false;
                v.cancelling = false;
                match result {
                    Ok(value) => {
                        v.error = None;
                        *v.outcome.borrow_mut() = Ok(Some(value.clone()));
                        v.completed = Some(value);
                    }
                    Err(e) => {
                        v.error = Some(e);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn completion_view(&self, value: &Value, cx: &Context<Self>) -> gpui::Div {
        let path = json_str(value, "path");
        let group = json_str(value, "group");
        let crc32 = json_str(value, "crc32");
        let sha256 = json_str(value, "sha256");
        let fonts = json_fonts(value);
        let warning = json_warning(value);
        let details = completion_summary(value);
        let path_copy = path.map(str::to_owned);
        let crc_copy = crc32.map(str::to_owned);
        let sha_copy = sha256.map(str::to_owned);

        let title = match group {
            Some(g) => format!("Mux complete · [{g}]"),
            None => "Mux complete".into(),
        };

        let mut actions =
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(
                    button("Copy details", false).on_click(cx.listener(move |v, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(details.clone()));
                        v.copied = Some("Copied details");
                        cx.notify();
                    })),
                );
        if let Some(text) = path_copy {
            actions = actions.child(button("Copy path", false).on_click(cx.listener(
                move |v, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                    v.copied = Some("Copied path");
                    cx.notify();
                },
            )));
        }
        if let Some(text) = crc_copy {
            actions = actions.child(button("Copy CRC32", false).on_click(cx.listener(
                move |v, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                    v.copied = Some("Copied CRC32");
                    cx.notify();
                },
            )));
        }
        if let Some(text) = sha_copy {
            actions = actions.child(button("Copy SHA-256", false).on_click(cx.listener(
                move |v, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                    v.copied = Some("Copied SHA-256");
                    cx.notify();
                },
            )));
        }

        let mut card = div()
            .rounded_md()
            .p_3()
            .bg(rgb(0x15181c))
            .flex()
            .flex_col()
            .gap_1()
            .text_sm()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().text_color(rgb(0x8fc48a)).child(title))
                            .when_some(self.copied, |d, note| {
                                d.child(div().text_xs().text_color(rgb(0xb8b8b8)).child(note))
                            }),
                    )
                    .child(actions),
            );
        if let Some(p) = path {
            card = card.child(
                div()
                    .min_w(px(0.))
                    .text_color(rgb(0xf0eee9))
                    .child(format!("Path · {p}")),
            );
        }
        if let Some(c) = crc32 {
            card = card.child(
                div()
                    .min_w(px(0.))
                    .text_color(rgb(0xc9c5bd))
                    .child(format!("CRC32 · {c}")),
            );
        }
        if let Some(s) = sha256 {
            card = card.child(
                div()
                    .min_w(px(0.))
                    .text_color(rgb(0xc9c5bd))
                    .child(format!("SHA-256 · {s}")),
            );
        }
        if let Some(f) = fonts {
            card = card.child(
                div()
                    .min_w(px(0.))
                    .text_color(rgb(0xc9c5bd))
                    .child(format!("Fonts · {f}")),
            );
        }
        if let Some(w) = warning {
            card = card.child(
                div()
                    .min_w(px(0.))
                    .text_color(rgb(0xd8b35a))
                    .child(format!("Warning · {w}")),
            );
        }
        card
    }
}

impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div()
            .id(if self.completed.is_some() {
                "muxing-complete"
            } else {
                "muxing-scroll"
            })
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .p_5()
            .flex()
            .flex_col()
            .gap_3();

        if let Some(value) = &self.completed {
            body = body.child(self.completion_view(value, cx));
        } else {
            let idle = !self.busy;
            let mut tracks = div()
                .id("track-list")
                .flex_1()
                .min_h(px(120.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_1();
            if self.project.rows.is_empty() {
                tracks = tracks.child(
                    div()
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(0x262a30))
                        .text_sm()
                        .text_color(rgb(0xb8b8b8))
                        .child(
                            "No media tracks loaded. Click Add tracks to select video, audio, or subtitles.",
                        ),
                );
            }
            for (i, row) in self.project.rows.iter().enumerate() {
                let drag = DragTrack {
                    index: i,
                    label: row.source_label.clone(),
                };
                tracks = tracks.child(
                    div()
                        .id(("track", i))
                        .flex()
                        .items_center()
                        .gap_3()
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(if self.active == i { 0x47433b } else { 0x262a30 }))
                        .cursor_pointer()
                        .child(
                            div()
                                .id(("include", i))
                                .w(px(26.))
                                .flex_shrink_0()
                                .child(if row.selected { "☑" } else { "☐" })
                                .when(idle, |d| {
                                    d.on_click(cx.listener(move |v, _, _, cx| {
                                        if let Some(row) = v.project.rows.get_mut(i) {
                                            row.selected = !row.selected;
                                        }
                                        v.active = i;
                                        v.editing = None;
                                        cx.notify();
                                        cx.stop_propagation();
                                    }))
                                }),
                        )
                        .child(
                            div()
                                .w(px(72.))
                                .flex_shrink_0()
                                .text_sm()
                                .truncate()
                                .child(row.kind.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(format!("{} · {}", row.source_label, row.id)),
                        )
                        .child(
                            div()
                                .w(px(90.))
                                .flex_shrink_0()
                                .truncate()
                                .text_sm()
                                .child(row.codec.clone()),
                        )
                        .child(
                            div()
                                .w(px(68.))
                                .flex_shrink_0()
                                .truncate()
                                .child(row.language.clone()),
                        )
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.active = i;
                            v.editing = None;
                            cx.notify();
                        }))
                        .on_drag(drag, |d, _, _, cx| cx.new(|_| d.clone()))
                        .on_drop(cx.listener(move |v, d: &DragTrack, _, cx| {
                            if !v.busy {
                                v.move_track(d.index, i);
                                cx.notify();
                            }
                        })),
                );
            }

            body = body
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .child(div().text_xl().child("Muxing"))
                                .child(button("Ordinary mux", !self.project.tagged).when(
                                    idle,
                                    |b| {
                                        b.on_click(cx.listener(|v, _, _, cx| {
                                            v.project.tagged = false;
                                            v.editing = None;
                                            cx.notify();
                                        }))
                                    },
                                ))
                                .child(button("Tagged release", self.project.tagged).when(
                                    idle,
                                    |b| {
                                        b.on_click(cx.listener(|v, _, _, cx| {
                                            v.project.tagged = true;
                                            v.editing = None;
                                            cx.notify();
                                        }))
                                    },
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_2()
                                .child(button("Add tracks", false).when(idle, |b| {
                                    b.on_click(
                                        cx.listener(|v, _, _, cx| v.browse(Browse::Tracks, cx)),
                                    )
                                }))
                                .child(button("↑", false).when(idle, |b| {
                                    b.on_click(cx.listener(|v, _, _, cx| {
                                        v.move_track(v.active, v.active.saturating_sub(1));
                                        cx.notify();
                                    }))
                                }))
                                .child(button("↓", false).when(idle, |b| {
                                    b.on_click(cx.listener(|v, _, _, cx| {
                                        v.move_track(v.active, v.active.saturating_add(1));
                                        cx.notify();
                                    }))
                                })),
                        ),
                )
                .child(tracks);

            if let Some(r) = self.project.rows.get(self.active) {
                let mut flags = div().flex().flex_wrap().gap_2();
                for (k, (label, enabled)) in [
                    ("Default", r.default),
                    ("Forced", r.forced),
                    ("Hearing impaired", r.hearing_impaired),
                ]
                .into_iter()
                .enumerate()
                {
                    flags = flags.child(button(label, enabled).when(idle, |b| {
                        b.on_click(cx.listener(move |v, _, _, cx| {
                            if let Some(row) = v.project.rows.get_mut(v.active) {
                                let flag = match k {
                                    0 => &mut row.default,
                                    1 => &mut row.forced,
                                    _ => &mut row.hearing_impaired,
                                };
                                *flag = !*flag;
                                v.editing = None;
                                cx.notify();
                            }
                        }))
                    }));
                }
                body = body
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(self.input("Track name", Field::Name, r.name.clone(), cx))
                            .child(self.input(
                                "Language (BCP-47)",
                                Field::Language,
                                r.language.clone(),
                                cx,
                            )),
                    )
                    .child(flags);
            }

            if self.project.tagged {
                body = body.child(
                    div()
                        .rounded_md()
                        .p_3()
                        .bg(rgb(0x23272e))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .child(self.input(
                                    "Group",
                                    Field::Group,
                                    self.project.group.clone(),
                                    cx,
                                ))
                                .child(self.input(
                                    "Episode",
                                    Field::Episode,
                                    self.project.episode.clone(),
                                    cx,
                                ))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(rgb(0xb8b8b8))
                                                .child("Media"),
                                        )
                                        .child(div().flex().items_center().min_h(px(30.)).child(
                                            button("BD", self.project.bd).when(idle, |b| {
                                                b.on_click(cx.listener(|v, _, _, cx| {
                                                    v.project.bd = !v.project.bd;
                                                    v.editing = None;
                                                    cx.notify();
                                                }))
                                            }),
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_2()
                                .child(self.input(
                                    "Series",
                                    Field::Series,
                                    self.project.series.clone(),
                                    cx,
                                ))
                                .child(self.input(
                                    "Credit",
                                    Field::Credit,
                                    self.project.credit.clone(),
                                    cx,
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(0xb8b8b8))
                                        .child("Output folder"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap_2()
                                        .child(self.bare_input(
                                            "output-folder",
                                            Field::ReleaseDir,
                                            self.project.release_dir.display().to_string(),
                                            cx,
                                        ))
                                        .child(button("Output folder", false).when(idle, |b| {
                                            b.on_click(cx.listener(|v, _, _, cx| {
                                                v.browse(Browse::ReleaseDir, cx)
                                            }))
                                        })),
                                ),
                        ),
                );
            }

            let chapter = match &self.project.chapters {
                None => "None".into(),
                Some(Chapters::File(p)) | Some(Chapters::Source(p)) => p
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
            };
            let mut chapter_row = div().flex().flex_wrap().items_center().gap_2().child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(format!("Chapters · {chapter}")),
            );
            for (i, p) in self.project.chapter_sources.iter().enumerate() {
                let value = p.clone();
                let selected =
                    matches!(&self.project.chapters, Some(Chapters::Source(s)) if s == p);
                chapter_row = chapter_row.child(
                    div()
                        .id(("embedded", i))
                        .cursor_pointer()
                        .rounded_md()
                        .px_2()
                        .py_1()
                        .bg(rgb(if selected { 0x504635 } else { 0x33373e }))
                        .child(format!(
                            "From {}",
                            p.file_name().unwrap_or_default().to_string_lossy()
                        ))
                        .when(idle, |d| {
                            d.on_click(cx.listener(move |v, _, _, cx| {
                                v.project.chapters = Some(Chapters::Source(value.clone()));
                                cx.notify();
                            }))
                        }),
                );
            }
            body = body
                .child(
                    chapter_row
                        .child(button("XML / OGM", false).when(idle, |b| {
                            b.on_click(cx.listener(|v, _, _, cx| v.browse(Browse::Chapters, cx)))
                        }))
                        .child(button("None", false).when(idle, |b| {
                            b.on_click(cx.listener(|v, _, _, cx| {
                                v.project.chapters = None;
                                cx.notify();
                            }))
                        })),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().min_w_0().truncate().child(
                            if self.project.font_dirs.is_empty() {
                                "Fonts · Embedded and installed".into()
                            } else {
                                format!(
                                    "Font folders · {}",
                                    self.project
                                        .font_dirs
                                        .iter()
                                        .map(|p| p.display().to_string())
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                )
                            },
                        ))
                        .child(button("Add font folder", false).when(idle, |b| {
                            b.on_click(cx.listener(|v, _, _, cx| v.browse(Browse::Fonts, cx)))
                        }))
                        .when(!self.project.font_dirs.is_empty(), |d| {
                            d.child(button("Remove last folder", false).when(idle, |b| {
                                b.on_click(cx.listener(|v, _, _, cx| {
                                    v.project.font_dirs.pop();
                                    cx.notify();
                                }))
                            }))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().min_w_0().truncate().child(
                            if self.project.attachments.is_empty() {
                                "Attachments · Embedded".to_owned()
                            } else {
                                self.project
                                    .attachments
                                    .iter()
                                    .filter_map(|p| p.file_name())
                                    .map(|n| n.to_string_lossy())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            },
                        ))
                        .child(button("Add attachments", false).when(idle, |b| {
                            b.on_click(cx.listener(|v, _, _, cx| v.browse(Browse::Attachments, cx)))
                        }))
                        .when(!self.project.attachments.is_empty(), |row| {
                            row.child(button("Remove last", false).when(idle, |b| {
                                b.on_click(cx.listener(|v, _, _, cx| {
                                    v.project.attachments.pop();
                                    cx.notify();
                                }))
                            }))
                        }),
                );

            if !self.project.tagged {
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(0xb8b8b8))
                                .child("Output file"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .child(self.bare_input(
                                    "output-file",
                                    Field::Output,
                                    self.project.output.display().to_string(),
                                    cx,
                                ))
                                .child(button("Output file", false).when(idle, |b| {
                                    b.on_click(cx.listener(|v, _, _, cx| v.output(cx)))
                                })),
                        ),
                );
            }
        }

        let mut footer_body = div().px_5().py_3().flex().flex_col().gap_2();

        if self.busy {
            let secs = self.ticks / 5;
            let message = if self.cancelling {
                format!("Cancelling mux… ({secs}s)")
            } else if self.project.tagged {
                format!("Muxing tagged release… ({secs}s)")
            } else {
                format!("Muxing… ({secs}s)")
            };
            let fraction = ((self.ticks % 20) as f32 + 1.0) / 20.0;
            footer_body = footer_body.child(
                div()
                    .rounded_md()
                    .p_3()
                    .bg(rgb(0x23272e))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_sm()
                    .child(message)
                    .child(
                        div()
                            .h(px(5.))
                            .w_full()
                            .bg(rgb(0x404449))
                            .child(div().h_full().w(relative(fraction)).bg(rgb(0xd08a45))),
                    ),
            );
        }

        if let Some(err) = &self.error {
            let err_copy = err.clone();
            footer_body = footer_body.child(
                div()
                    .rounded_md()
                    .p_3()
                    .bg(rgb(0x2d1d1d))
                    .flex()
                    .flex_wrap()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_color(rgb(0xe07a6a))
                            .child(err.clone()),
                    )
                    .child(button("Copy error", false).on_click(cx.listener(
                        move |v, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(err_copy.clone()));
                            v.copied = Some("Copied error");
                            cx.notify();
                        },
                    ))),
            );
        }

        let actions =
            if self.busy {
                div().flex().flex_wrap().justify_end().gap_2().child(
                    button("Cancel", false).on_click(cx.listener(|v, _, _, cx| {
                        v.cancelling = true;
                        v.project.cancel();
                        cx.notify();
                    })),
                )
            } else if self.completed.is_some() {
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap_2()
                    .child(
                        button("Back to editor", false).on_click(cx.listener(|v, _, _, cx| {
                            v.completed = None;
                            v.copied = None;
                            cx.notify();
                        })),
                    )
                    .child(button("Close", true).on_click(|_, w, _| w.remove_window()))
            } else {
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap_2()
                    .child(button("Cancel", false).on_click(|_, w, _| w.remove_window()))
                    .child(
                        button(
                            if self.project.tagged {
                                "Mux release"
                            } else {
                                "Mux"
                            },
                            true,
                        )
                        .on_click(cx.listener(|v, _, _, cx| v.submit(cx))),
                    )
            };

        let footer = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .child(div().h(px(1.)).w_full().bg(rgb(0x30343b)))
            .child(footer_body.child(actions));

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x1c2025))
            .text_color(rgb(0xf0eee9))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::type_text))
            .child(body)
            .child(footer)
    }
}

pub fn edit(project: Composer) -> Result<Option<Value>, String> {
    let outcome: Outcome = Rc::new(RefCell::new(Ok(None)));
    let result = Rc::clone(&outcome);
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
                size(px(860.), px(650.)),
                cx,
            ))),
            ..Default::default()
        };
        let output = Rc::clone(&outcome);
        if let Err(e) = cx.open_window(options, move |w, cx| {
            w.set_window_title("Hephaestus · Muxing");
            let editor = cx.new(|cx| Editor {
                project,
                active: 0,
                editing: None,
                replace_text: false,
                focus: cx.focus_handle(),
                busy: false,
                cancelling: false,
                ticks: 0,
                completed: None,
                copied: None,
                error: None,
                outcome: output,
            });
            let weak = editor.downgrade();
            w.on_window_should_close(cx, move |_, cx| {
                weak.upgrade().is_none_or(|editor| {
                    let view = editor.read(cx);
                    if view.busy {
                        view.project.cancel();
                    }
                    !view.busy
                })
            });
            editor
        }) {
            *outcome.borrow_mut() = Err(e.to_string());
            cx.quit();
        } else {
            hephaestus_frame::activate(cx);
        }
    });
    result.replace(Ok(None))
}
