use gpui::{
    Bounds, ClipboardItem, Context, Div, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Window, canvas, div, fill, point, prelude::*, px, rgb, size,
};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy)]
pub struct NumberSpec {
    label: &'static str,
    min: f64,
    max: f64,
    step: f64,
    default: f64,
    logarithmic: bool,
    minimum_label: Option<&'static str>,
}

impl NumberSpec {
    pub const fn new(label: &'static str, min: f64, max: f64, step: f64, default: f64) -> Self {
        Self {
            label,
            min,
            max,
            step,
            default,
            logarithmic: false,
            minimum_label: None,
        }
    }

    pub const fn logarithmic(mut self) -> Self {
        self.logarithmic = true;
        self
    }

    pub const fn minimum_label(mut self, text: &'static str) -> Self {
        self.minimum_label = Some(text);
        self
    }

    fn fraction(self, value: f64) -> f64 {
        if self.max == self.min {
            return 0.;
        }
        let value = value.clamp(self.min, self.max);
        if self.logarithmic {
            (value / self.min).ln() / (self.max / self.min).ln()
        } else {
            (value - self.min) / (self.max - self.min)
        }
    }

    fn quantize(self, value: f64) -> f64 {
        (self.min + ((value - self.min) / self.step).round() * self.step).clamp(self.min, self.max)
    }

    fn value(self, fraction: f64) -> f64 {
        let t = fraction.clamp(0., 1.);
        self.quantize(if self.logarithmic {
            self.min * (self.max / self.min).powf(t)
        } else {
            self.min + (self.max - self.min) * t
        })
    }

    fn format(self, value: f64) -> String {
        let precision = (0..=6)
            .find(|&digits| {
                let scale = 10_f64.powi(digits);
                [self.min, self.step].iter().all(|v| {
                    let scaled = v * scale;
                    (scaled - scaled.round()).abs() <= 1e-8
                })
            })
            .unwrap_or(6) as usize;
        format!("{value:.precision$}")
    }
}

#[derive(Clone, Copy)]
struct Drag {
    spec: NumberSpec,
    first: f64,
    last: f64,
    start_x: f32,
    left: f32,
    width: f32,
    fine: bool,
    changed: bool,
}

impl Drag {
    fn at(self, x: f32) -> f64 {
        let t = if self.fine {
            self.spec.fraction(self.first) + f64::from((x - self.start_x) / self.width) * 0.1
        } else {
            f64::from((x - self.left) / self.width)
        };
        self.spec.value(t)
    }
}

struct Entry {
    spec: NumberSpec,
    text: String,
    selected: bool,
}

#[derive(Default)]
pub struct NumberState {
    drag: Option<Drag>,
    entry: Option<Entry>,
    selected: Option<(NumberSpec, f64)>,
}

impl NumberState {
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }
}

pub trait NumberEditor: Render {
    fn numbers(&mut self) -> &mut NumberState;
    fn change_number(
        &mut self,
        label: &'static str,
        value: f64,
        commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
}

fn set<V: NumberEditor>(
    view: &mut V,
    spec: NumberSpec,
    value: f64,
    commit: bool,
    window: &mut Window,
    cx: &mut Context<V>,
) {
    view.numbers().selected = Some((spec, value));
    view.change_number(spec.label, value, commit, window, cx);
    cx.notify();
}

fn finish_drag<V: NumberEditor>(
    view: &mut V,
    x: f32,
    label: &str,
    window: &mut Window,
    cx: &mut Context<V>,
) {
    let Some(drag) = view.numbers().drag.filter(|drag| drag.spec.label == label) else {
        return;
    };
    let value = drag.at(x);
    view.numbers().drag = None;
    if drag.changed || drag.first != value {
        set(view, drag.spec, value, true, window, cx);
    } else {
        cx.notify();
    }
}

fn accept<V: NumberEditor>(view: &mut V, window: &mut Window, cx: &mut Context<V>) -> bool {
    let Some(entry) = view.numbers().entry.as_ref() else {
        return false;
    };
    let spec = entry.spec;
    let Ok(value) = entry.text.replace(',', ".").parse::<f64>() else {
        return false;
    };
    if !value.is_finite() || !(spec.min..=spec.max).contains(&value) {
        return false;
    }
    let value = spec.quantize(value);
    view.numbers().entry = None;
    if view
        .numbers()
        .selected
        .is_none_or(|(_, current)| current != value)
    {
        set(view, spec, value, true, window, cx);
    }
    true
}

pub fn number_key<V: NumberEditor>(
    view: &mut V,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<V>,
) -> bool {
    let key = &event.keystroke;
    if key.key == "escape"
        && let Some(drag) = view.numbers().drag.take()
    {
        set(view, drag.spec, drag.first, true, window, cx);
        view.numbers().selected = None;
        return true;
    }
    if let Some(entry) = &mut view.numbers().entry {
        match key.key.as_str() {
            "escape" => view.numbers().entry = None,
            "enter" | "tab" => {
                accept(view, window, cx);
            }
            "a" if key.modifiers.control => entry.selected = true,
            "c" if key.modifiers.control => {
                cx.write_to_clipboard(ClipboardItem::new_string(entry.text.clone()))
            }
            "backspace" | "delete" => {
                if entry.selected {
                    entry.text.clear();
                } else {
                    entry.text.pop();
                }
                entry.selected = false;
            }
            _ => {
                let text = if key.modifiers.control && key.key == "v" {
                    cx.read_from_clipboard().and_then(|item| item.text())
                } else if !key.modifiers.control && !key.modifiers.alt {
                    key.key_char.clone()
                } else {
                    None
                };
                if let Some(text) = text {
                    let text = text.trim();
                    let size = if entry.selected { 0 } else { entry.text.len() };
                    if !text.is_empty()
                        && size + text.len() <= 24
                        && text
                            .chars()
                            .all(|c| c.is_ascii_digit() || ".,-+".contains(c))
                    {
                        if entry.selected {
                            entry.text.clear();
                        }
                        entry.text.push_str(text);
                        entry.selected = false;
                    }
                }
            }
        }
    } else if let Some((spec, value)) = view.numbers().selected {
        match key.key.as_str() {
            "left" | "right" if !key.modifiers.control => {
                let direction = if key.key == "left" { -1. } else { 1. };
                let steps = if key.modifiers.shift { 10. } else { 1. };
                set(
                    view,
                    spec,
                    spec.quantize(value + steps * direction * spec.step),
                    true,
                    window,
                    cx,
                );
            }
            "c" if key.modifiers.control => {
                cx.write_to_clipboard(ClipboardItem::new_string(spec.format(value)))
            }
            "home" => set(view, spec, spec.default, true, window, cx),
            "enter" if !key.modifiers.control => {
                view.numbers().entry = Some(Entry {
                    spec,
                    text: spec.format(value),
                    selected: true,
                });
            }
            _ => {
                view.numbers().selected = None;
                return false;
            }
        }
    } else {
        return false;
    }
    cx.notify();
    true
}

pub fn number<V: NumberEditor>(
    spec: NumberSpec,
    value: f64,
    state: &NumberState,
    cx: &mut Context<V>,
) -> Div {
    let label = spec.label;
    let entry = state.entry.as_ref().filter(|e| e.spec.label == label);
    let color = if let Some(e) = entry {
        if e.text
            .replace(',', ".")
            .parse::<f64>()
            .is_ok_and(|n| (spec.min..=spec.max).contains(&n))
        {
            0xffc17b
        } else {
            0xff947f
        }
    } else {
        0xf0eee9
    };
    let text = match (entry, spec.minimum_label) {
        (Some(e), _) => e.text.clone(),
        (None, Some(text)) if value == spec.min => text.to_owned(),
        _ => spec.format(value),
    };
    let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let layout = Rc::clone(&bounds);
    let fraction = spec.fraction(value) as f32;
    let track = canvas(
        move |b, _, _| layout.set(b),
        move |b, _, w, _| {
            let center = b.center().y;
            let start = point(b.left(), center - px(2.));
            let pos = b.size.width * fraction;
            w.paint_quad(fill(
                Bounds::new(start, size(b.size.width, px(4.))),
                rgb(0x51565a),
            ));
            w.paint_quad(fill(Bounds::new(start, size(pos, px(4.))), rgb(0xdb9249)));
            w.paint_quad(fill(
                Bounds::new(
                    point(start.x + pos - px(2.), center - px(6.)),
                    size(px(4.), px(12.)),
                ),
                rgb(0xffba67),
            ));
        },
    )
    .size_full();
    let rail = div()
        .id((label, 0usize))
        .w(px(80.))
        .h(px(22.))
        .cursor_pointer()
        .child(track)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |v, e: &MouseDownEvent, w, cx| {
                let b = bounds.get();
                let x = f32::from(e.position.x);
                let drag = Drag {
                    spec,
                    first: value,
                    last: value,
                    start_x: x,
                    left: f32::from(b.left()),
                    width: f32::from(b.size.width).max(1.),
                    fine: e.modifiers.shift,
                    changed: false,
                };
                let next = drag.at(x);
                if v.numbers()
                    .entry
                    .as_ref()
                    .is_some_and(|e| e.spec.label != label)
                {
                    accept(v, w, cx);
                }
                v.numbers().entry = None;
                v.numbers().drag = Some(Drag {
                    last: next,
                    changed: next != value,
                    ..drag
                });
                v.numbers().selected = Some((spec, next));
                if next != value {
                    set(v, spec, next, false, w, cx);
                }
                cx.notify();
            }),
        )
        .on_mouse_move(cx.listener(move |v, e: &MouseMoveEvent, w, cx| {
            if let Some(d) = v.numbers().drag.filter(|d| d.spec.label == label) {
                let next = d.at(f32::from(e.position.x));
                if next != d.last {
                    v.numbers().drag = Some(Drag {
                        last: next,
                        changed: true,
                        ..d
                    });
                    set(v, spec, next, false, w, cx);
                }
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |v, e: &MouseUpEvent, w, cx| {
                finish_drag(v, f32::from(e.position.x), label, w, cx)
            }),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(move |v, e: &MouseUpEvent, w, cx| {
                finish_drag(v, f32::from(e.position.x), label, w, cx)
            }),
        );
    let readout = div()
        .id((label, 1usize))
        .min_w(px(38.))
        .px_1()
        .rounded_sm()
        .bg(rgb(0x343b42))
        .text_color(rgb(color))
        .cursor_pointer()
        .child(text)
        .on_click(cx.listener(move |v, _, w, cx| {
            if v.numbers()
                .entry
                .as_ref()
                .is_some_and(|e| e.spec.label != label)
            {
                accept(v, w, cx);
            }
            let state = v.numbers();
            state.selected = Some((spec, value));
            state.entry = Some(Entry {
                spec,
                text: spec.format(value),
                selected: true,
            });
            cx.notify();
        }));
    div()
        .flex()
        .items_center()
        .gap_1()
        .text_sm()
        .child(label)
        .child(rail)
        .child(readout)
        .on_mouse_down_out(cx.listener(move |v, _, w, cx| {
            if v.numbers()
                .entry
                .as_ref()
                .is_some_and(|e| e.spec.label == label)
                && !accept(v, w, cx)
            {
                v.numbers().entry = None;
                cx.notify();
            }
            if v.numbers().selected.is_some_and(|(s, _)| s.label == label) {
                v.numbers().selected = None;
            }
        }))
}
