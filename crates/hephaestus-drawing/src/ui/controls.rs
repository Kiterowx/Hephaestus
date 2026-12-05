use super::Editor;
use crate::options::Options;
use gpui::{Context, KeyDownEvent, div, prelude::*, rgb};

const FIELDS: [(&str, &str, bool); 15] = [
    ("size_percent", "Size % (0.01–100)", false),
    ("rgba_error", "Pixel RGBA error (0–7)", true),
    ("threshold", "Threshold %", false),
    ("p_scale", "ASS precision", true),
    ("simplify", "Contour error (px)", false),
    ("min_area", "Minimum area (px²)", false),
    ("denoise", "Median radius", true),
    ("blur", "Blur", false),
    ("line_warning", "Line warning", true),
    ("max_chars", "Character warning", true),
    ("max_pixels", "Pixel limit", true),
    ("svg_precision", "SVG decimals", true),
    ("svg_arc_degrees", "Curve angle (°)", false),
    ("x", "X", false),
    ("y", "Y", false),
];
const CHOICES: [(&str, &str, &[&str]); 4] = [
    (
        "mode",
        "Mode",
        &[
            "auto",
            "color",
            "alpha",
            "white-matte",
            "dark-matte",
            "luma",
        ],
    ),
    ("color", "Color", &["style", "source"]),
    (
        "trace_profile",
        "Profile",
        &["balanced", "quality", "compact"],
    ),
    ("position", "Position", &["0,0", "Active pos", "Manual"]),
];
fn choice_label<'a>(key: &str, value: &'a str) -> &'a str {
    if key == "trace_profile" && value == "compact" {
        "compact (lossy)"
    } else {
        value
    }
}
fn field(id: (&'static str, usize), text: String) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px_2()
        .py_1()
        .rounded_md()
        .text_sm()
        .bg(rgb(0x343b42))
        .cursor_pointer()
        .child(text)
}
impl Editor {
    fn option(&mut self, key: &str, value: serde_json::Value) -> Result<(), String> {
        let mut settings =
            serde_json::to_value(&self.request.options).map_err(|e| e.to_string())?;
        settings[key] = value;
        let options: Options = serde_json::from_value(settings).map_err(|e| e.to_string())?;
        options.validate()?;
        if key == "trace_profile" && options.trace_profile != "compact" {
            let quality = options.trace_profile == "quality";
            self.request.color_precision = if quality { 6 } else { 5 };
            self.request.filter_speckle = if quality { 2 } else { 4 };
            self.request.simplify = if quality { 4. } else { 5. };
            self.request.corner = 60;
        }
        self.request.options = options;
        Ok(())
    }
    pub(super) fn key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some((index, text)) = &mut self.field else {
            return;
        };
        let key = &event.keystroke;
        match key.key.as_str() {
            "enter" => {
                let (key, label, integer) = FIELDS[*index];
                let clean = text.trim().replace(',', ".");
                let value = if integer {
                    clean.parse::<u64>().ok().map(serde_json::Value::from)
                } else {
                    clean
                        .parse::<f64>()
                        .ok()
                        .and_then(serde_json::Number::from_f64)
                        .map(serde_json::Value::from)
                };
                if clean.is_empty() {
                    self.field = None;
                    cx.notify();
                    return;
                }
                if let Some(value) = value
                    && self.option(key, value).is_ok()
                {
                    self.field = None;
                    self.refresh(cx)
                } else {
                    self.status = format!("Invalid value for {label}.");
                }
            }
            "escape" => {
                self.field = None;
                self.refresh(cx);
            }
            "backspace" => {
                text.pop();
            }
            _ => {
                let incoming = if key.modifiers.control && key.key == "v" {
                    cx.read_from_clipboard().and_then(|v| v.text())
                } else if !key.modifiers.control {
                    key.key_char.clone()
                } else {
                    None
                };
                if let Some(s) = incoming
                    && text.len() + s.len() <= 20
                    && s.chars()
                        .all(|ch| ch.is_ascii_digit() || ".,-".contains(ch))
                {
                    text.push_str(&s);
                }
            }
        }
        cx.notify();
    }
    pub(super) fn controls(&self, cx: &mut Context<Self>) -> gpui::Div {
        let svg = self.is_svg();
        let multicolor_mode = matches!(self.request.options.mode.as_str(), "auto" | "color");
        let compact = self.compact_active();
        let settings = serde_json::to_value(&self.request.options).unwrap();
        let mut menus = div().flex().gap_2().flex_wrap();
        for (i, &(key, label, _)) in CHOICES.iter().enumerate() {
            if (key == "trace_profile" && (svg || !multicolor_mode)) || (key == "color" && compact)
            {
                continue;
            }
            let current = choice_label(key, settings[key].as_str().unwrap());
            menus = menus.child(
                field(("drawing-choice", i), format!("{label}: {current} ▾")).on_click(
                    cx.listener(move |v, _, _, cx| {
                        v.menu = if v.menu == Some(i) { None } else { Some(i) };
                        v.field = None;
                        cx.notify();
                    }),
                ),
            );
        }
        let mut panel = div().flex().flex_col().gap_1().child(menus);
        if let Some(i) = self
            .menu
            .filter(|&i| !(CHOICES[i].0 == "trace_profile" && (svg || !multicolor_mode)))
        {
            let (key, _, choices) = CHOICES[i];
            let mut row = div().flex().gap_1().flex_wrap();
            for (j, &item) in choices.iter().enumerate() {
                if item == "Active pos" && self.request.active_position.is_none() {
                    continue;
                }
                row = row.child(
                    field(("drawing-option", j), choice_label(key, item).into()).on_click(
                        cx.listener(move |v, _, _, cx| {
                            v.menu = None;
                            if let Err(e) = v.option(key, item.into()) {
                                v.status = e;
                                cx.notify();
                            } else {
                                v.refresh(cx);
                            }
                        }),
                    ),
                );
            }
            panel = panel.child(row);
        }
        let mut row = div().flex().gap_1().flex_wrap();
        for (i, &(key, label, _)) in FIELDS.iter().enumerate() {
            if (!svg && matches!(key, "svg_precision" | "svg_arc_degrees"))
                || (compact && matches!(key, "min_area" | "simplify" | "threshold"))
            {
                continue;
            }
            if key == "rgba_error"
                && (compact
                    || (self.request.options.mode != "color"
                        && !(self.request.options.mode == "auto"
                            && self.request.options.color == "source"))
                    || svg
                    || self
                        .source
                        .as_ref()
                        .is_some_and(|s| s.opaque_raster && !self.request.pixel))
            {
                continue;
            }
            if matches!(key, "x" | "y") && self.request.options.position != "Manual" {
                continue;
            }
            let value = self
                .field
                .as_ref()
                .filter(|(n, _)| *n == i)
                .map(|(_, s)| format!("{s}▏"))
                .unwrap_or_else(|| settings[key].to_string());
            row = row.child(
                field(("drawing-value", i), format!("{label}: {value}")).on_click(cx.listener(
                    move |v, _, w, cx| {
                        v.menu = None;
                        v.field = Some((i, String::new()));
                        w.focus(&v.focus);
                        cx.notify();
                    },
                )),
            );
        }
        panel.child(row)
    }
}
