use super::button;
use gpui::{
    App, Application, Bounds, Context, Window, WindowBounds, WindowOptions, div, prelude::*, px,
    rgb, size,
};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    ffi::OsStr,
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    rc::Rc,
};

type Outcome = Rc<RefCell<Result<Value, String>>>;

struct History {
    tracks: Vec<String>,
    active: usize,
    align: bool,
    confirm: bool,
    outcome: Outcome,
}

impl History {
    fn finish(&self, action: &str, window: &mut Window) {
        *self.outcome.borrow_mut() =
            Ok(json!({"index": self.active + 1, "action": action, "align": self.align}));
        window.remove_window();
    }
}

impl Render for History {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div()
            .id("history-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        for (i, label) in self.tracks.iter().enumerate() {
            list = list.child(
                div()
                    .id(("history", i))
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .truncate()
                    .cursor_pointer()
                    .bg(rgb(if self.active == i { 0x47433b } else { 0x262a30 }))
                    .child(label.clone())
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.active = i;
                        v.confirm = false;
                        cx.notify();
                    })),
            );
        }
        let footer = div().flex().items_center().justify_end().gap_2();
        let footer = if self.confirm {
            footer
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .text_color(rgb(0xf2bb6a))
                        .child(format!("Delete and restore {}?", self.tracks[self.active])),
                )
                .child(button("Back", false).on_click(cx.listener(|v, _, _, cx| {
                    v.confirm = false;
                    cx.notify();
                })))
                .child(
                    button("Delete permanently", true)
                        .on_click(cx.listener(|v, _, w, _| v.finish("restore", w))),
                )
        } else {
            footer
                .child(button("Close", false).on_click(|_, w, _| w.remove_window()))
                .child(
                    button("Delete and restore", false).on_click(cx.listener(|v, _, _, cx| {
                        v.confirm = true;
                        cx.notify();
                    })),
                )
                .child(
                    button("Reapply", true)
                        .on_click(cx.listener(|v, _, w, _| v.finish("reapply", w))),
                )
        };
        div()
            .size_full()
            .p_5()
            .flex()
            .flex_col()
            .gap_3()
            .bg(rgb(0x1c2025))
            .text_color(rgb(0xf0eee9))
            .child(div().text_xl().child("Project history"))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0xb8b8b8))
                    .child("Tracks are saved alongside the ASS file. Reapply uses the saved After Effects data."),
            )
            .child(list)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child("Alignment"))
                    .child(button("Original frames", !self.align).on_click(cx.listener(
                        |v, _, _, cx| {
                            v.align = false;
                            cx.notify();
                        },
                    )))
                    .child(button("Align to selection start", self.align).on_click(
                        cx.listener(|v, _, _, cx| {
                            v.align = true;
                            cx.notify();
                        }),
                    )),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(if self.confirm { 0xf2bb6a } else { 0xb8b8b8 }))
                    .child("Deleting a track restores this project's original lines, including any lines you edited later. Undo can recover the edits. The track file is permanently deleted."),
            )
            .child(footer)
    }
}

fn choose(tracks: Vec<String>) -> Result<Value, String> {
    let outcome: Outcome = Rc::new(RefCell::new(Ok(Value::Null)));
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
                size(px(680.), px(460.)),
                cx,
            ))),
            ..Default::default()
        };
        let output = Rc::clone(&outcome);
        if let Err(e) = cx.open_window(options, move |w, cx| {
            w.set_window_title("Hephaestus · Motion history");
            cx.new(|_| History {
                tracks,
                active: 0,
                align: false,
                confirm: false,
                outcome: output,
            })
        }) {
            *outcome.borrow_mut() = Err(e.to_string());
            cx.quit();
        } else {
            cx.activate(true);
        }
    });
    result.replace(Ok(Value::Null))
}

fn read_tracks(stream: &File) -> Result<Vec<String>, String> {
    let mut data = Vec::new();
    BufReader::new(stream)
        .take(1024 * 1024)
        .read_until(b'\n', &mut data)
        .map_err(|e| e.to_string())?;
    if !data.ends_with(b"\n") {
        return Err("Incomplete history request".into());
    }
    let input: Value = serde_json::from_slice(&data).map_err(|e| e.to_string())?;
    input["tracks"]
        .as_array()
        .filter(|tracks| !tracks.is_empty())
        .ok_or("Missing track list")?
        .iter()
        .map(|t| {
            t.as_str()
                .map(str::to_owned)
                .ok_or_else(|| "Invalid track label".to_owned())
        })
        .collect()
}

pub fn session(path: &OsStr) -> Result<(), String> {
    if !path
        .to_str()
        .and_then(|s| s.strip_prefix(r"\\.\pipe\hephaestus-"))
        .is_some_and(|token| token.len() == 32 && token.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err("Invalid history session name.".into());
    }
    let mut stream = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    match read_tracks(&stream).and_then(choose) {
        Ok(value) => stream
            .write_all(value.to_string().as_bytes())
            .map_err(|e| e.to_string()),
        Err(message) => {
            let _ = stream.write_all(message.as_bytes());
            Err(message)
        }
    }
}
