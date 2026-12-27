use super::{Request, Scene, audible};
use gpui::{
    App, Application, Bounds, Context, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels,
    RenderImage, Window, WindowBounds, WindowOptions, canvas, div, fill, point, prelude::*, px,
    rgb, size,
};
use image::{Frame, Rgba, RgbaImage};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

struct Editor {
    request: Request,
    scenes: Vec<Scene>,
    index: usize,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    texture: Arc<RenderImage>,
    drag: Option<bool>,
    outcome: Rc<RefCell<Value>>,
    player: Player,
    error: String,
}

fn texture(s: &Scene) -> Arc<RenderImage> {
    let img = RgbaImage::from_fn(s.columns as u32, 96, |x, y| {
        let p = s.spectrogram[y as usize * s.columns + x as usize];
        Rgba([26 + p / 5, 14 + p / 2, 12 + p.saturating_sub(35), 255])
    });
    Arc::new(RenderImage::new(vec![Frame::new(img)]))
}

fn button(text: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(text)
        .rounded_md()
        .px_3()
        .py_1()
        .bg(rgb(0x343b42))
        .hover(|e| e.bg(rgb(0x4a535b)))
        .cursor_pointer()
        .child(text)
}

impl Editor {
    fn page(&mut self, index: usize, cx: &mut Context<Self>) {
        self.player.stop();
        self.index = index;
        self.texture = texture(&self.scenes[index]);
        self.drag = None;
        cx.notify();
    }
    fn time(&self, x: Pixels) -> i64 {
        let s = &self.scenes[self.index];
        let bounds = self.bounds.get();
        let at = f32::from(x - bounds.origin.x) / f32::from(bounds.size.width).max(1.);
        s.start + ((s.end - s.start) as f64 * f64::from(at.clamp(0., 1.))).round() as i64
    }
    fn play(&mut self, vocals: bool) -> Result<(), String> {
        self.player.stop();
        let s = &self.scenes[self.index];
        let file = if vocals {
            self.request
                .vocals
                .as_ref()
                .ok_or("No vocal stem is selected.")?
        } else {
            &self.request.audio
        };
        let samples = audible(
            &self.request.ffmpeg,
            file,
            s.proposed.start_ms,
            s.proposed.end_ms,
            if vocals { 0 } else { self.request.stream },
        )?;
        self.player.start(samples)
    }
}

#[derive(Default)]
pub(super) struct Player {
    buffer: Vec<u8>,
    #[cfg(unix)]
    playback: Option<(std::process::Child, tempfile::NamedTempFile)>,
}
impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
    }
}
impl Player {
    fn stop(&mut self) {
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::Media::Audio::PlaySoundW(std::ptr::null(), std::ptr::null_mut(), 0);
        }
        #[cfg(unix)]
        if let Some((mut child, _wav)) = self.playback.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    #[cfg(unix)]
    fn play_wav(&mut self) -> Result<(), String> {
        use std::{
            io::Write,
            process::{Command, Stdio},
        };
        let root = hephaestus_platform::root().ok_or("Cannot locate the installation.")?;
        let player = ["afplay", "pw-play", "paplay", "aplay", "ffplay"]
            .into_iter()
            .find_map(|name| hephaestus_platform::find_tool(&root, name).map(|path| (name, path)))
            .ok_or("Audio preview requires afplay, pw-play, paplay, aplay or ffplay.")?;
        let mut wav = tempfile::Builder::new()
            .suffix(".wav")
            .tempfile_in(crate::audio_cache().map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        wav.write_all(&self.buffer).map_err(|e| e.to_string())?;
        let mut command = Command::new(player.1);
        if player.0 == "ffplay" {
            command.args(["-nodisp", "-autoexit", "-loglevel", "error"]);
        }
        let child = command
            .arg(wav.path())
            .stdin(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        self.playback = Some((child, wav));
        Ok(())
    }

    pub(super) fn start(&mut self, samples: Vec<i16>) -> Result<(), String> {
        self.stop();
        if samples.is_empty() {
            return Err("The selected preview has no audio.".into());
        }
        let n = u32::try_from(samples.len().saturating_mul(2))
            .ok()
            .filter(|n| *n <= u32::MAX - 36)
            .ok_or("Audio selection exceeds the WAVE size limit.")?;
        self.buffer.clear();
        self.buffer.extend(b"RIFF");
        self.buffer.extend((n + 36).to_le_bytes());
        self.buffer.extend(b"WAVEfmt ");
        self.buffer.extend(16u32.to_le_bytes());
        self.buffer.extend(1u16.to_le_bytes());
        self.buffer.extend(1u16.to_le_bytes());
        self.buffer.extend(16000u32.to_le_bytes());
        self.buffer.extend(32000u32.to_le_bytes());
        self.buffer.extend(2u16.to_le_bytes());
        self.buffer.extend(16u16.to_le_bytes());
        self.buffer.extend(b"data");
        self.buffer.extend(n.to_le_bytes());
        for s in samples {
            self.buffer.extend(s.to_le_bytes());
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::Media::Audio::{
                PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT,
            };
            if unsafe {
                PlaySoundW(
                    self.buffer.as_ptr().cast(),
                    std::ptr::null_mut(),
                    SND_ASYNC | SND_MEMORY | SND_NODEFAULT,
                )
            } == 0
            {
                return Err("Audio playback failed.".into());
            }
        }
        #[cfg(unix)]
        self.play_wav()?;
        Ok(())
    }
}

impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = &self.scenes[self.index];
        let bounds = self.bounds.clone();
        let (start, end) = (s.start, s.end);
        let audio_fraction = (s.sample_count as f64 / (16. * (end - start) as f64)).clamp(0., 1.) as f32;
        let keys = s.keys.clone();
        let speech = s.speech.clone();
        let texture = self.texture.clone();
        let peaks = s
            .peaks
            .iter()
            .find(|v| v.len() <= 1000)
            .cloned()
            .unwrap_or_default();
        let (a, b, old_a, old_b) = (
            s.proposed.start_ms,
            s.proposed.end_ms,
            s.line.start_ms,
            s.line.end_ms,
        );
        let picture = canvas(
            move |bounds_now, _, _| bounds.set(bounds_now),
            move |bounds, _, window, _| {
                let w = f32::from(bounds.size.width);
                let h = f32::from(bounds.size.height);
                let x = |ms: i64| w * (ms - start) as f32 / (end - start).max(1) as f32;
                let rect = |x: f32, y: f32, width: f32, height: f32| {
                    Bounds::new(
                        point(bounds.origin.x + px(x), bounds.origin.y + px(y)),
                        size(px(width.max(0.)), px(height.max(0.))),
                    )
                };
                window.paint_quad(fill(bounds, rgb(0x151a20)));
                let audio_width = w * audio_fraction;
                if audio_width > 0. {
                    let _ = window.paint_image(
                        rect(0., h * 0.35, audio_width, h * 0.43),
                        Default::default(),
                        texture,
                        0,
                        false,
                    );
                }
                for (i, peak) in peaks.iter().enumerate() {
                    let top = h * 0.17 * (1. - f32::from(peak[1]) / 32768.);
                    let bottom = h * 0.17 * (1. - f32::from(peak[0]) / 32768.);
                    let width = audio_width / peaks.len() as f32;
                    window.paint_quad(fill(
                        rect(i as f32 * width, top, width.max(1.), (bottom - top).max(1.)),
                        rgb(0x83d0c4),
                    ));
                }
                for (a, b) in speech {
                    let left = x(a.max(start));
                    window.paint_quad(fill(
                        rect(left, h * 0.74, x(b.min(end)) - left, h * 0.035),
                        rgb(0xe78f59),
                    ));
                }
                for k in keys {
                    window.paint_quad(fill(rect(x(k), 0., 1., h), rgb(0xaa814a)));
                }
                window.paint_quad(fill(
                    rect(x(old_a), h * 0.80, x(old_b) - x(old_a), h * 0.07),
                    rgb(0x626f80),
                ));
                window.paint_quad(fill(
                    rect(x(a), h * 0.90, x(b) - x(a), h * 0.07),
                    rgb(0x55ac9c),
                ));
                for t in [a, b] {
                    window.paint_quad(fill(rect(x(t) - 2., h * 0.85, 4., h * 0.15), rgb(0xf5e9cc)));
                }
            },
        )
        .size_full();
        div().size_full().p_5().gap_3().flex().flex_col().bg(rgb(0x1c2025)).text_color(rgb(0xf0eee9))
            .child(div().text_xl().child(format!("Line {} of {}   ·   {:.1} CPS",self.index+1,self.scenes.len(),s.proposed.cps)))
            .child(s.line.text.clone()).child(div().flex_1().min_h_0().child(picture)
                .on_mouse_down(MouseButton::Left,cx.listener(|v,e:&MouseDownEvent,_,cx|{
                    let t=v.time(e.position.x);let s=&v.scenes[v.index];let bounds=v.bounds.get();
                    if e.position.y>=bounds.origin.y+bounds.size.height*0.78{v.drag=Some((s.proposed.start_ms-t).abs()<=(s.proposed.end_ms-t).abs());cx.notify();}
                }))
                .on_mouse_move(cx.listener(|v,e:&MouseMoveEvent,_,cx|{
                    if !e.dragging(){v.drag=None;return;}
                    let Some(left)=v.drag else{return;};let t=v.time(e.position.x);let s=&mut v.scenes[v.index];
                    if left{s.proposed.start_ms=t.min(s.proposed.end_ms-1);}else{s.proposed.end_ms=t.max(s.proposed.start_ms+1);}
                    let chars=s.line.chars.unwrap_or_else(||s.line.text.chars().filter(|c|!c.is_whitespace()).count());
                    s.proposed.cps=chars as f64*1000./(s.proposed.end_ms-s.proposed.start_ms) as f64;cx.notify();
                })))
            .child(format!("Original  {old_a}–{old_b} ms       Proposed  {a}–{b} ms       {}",if s.peaks.is_empty(){"No audio in this interval"}else if self.request.home.is_some(){"Silero VAD"}else{"Energy"}))
            .child(div().flex().gap_2().child(button("Previous").on_click(cx.listener(|v,_,_,cx|v.page(v.index.saturating_sub(1),cx))))
                .child(button("Next").on_click(cx.listener(|v,_,_,cx|v.page((v.index+1).min(v.scenes.len()-1),cx))))
                .child(button("Play original").on_click(cx.listener(|v,_,_,cx|{v.error=v.play(false).err().unwrap_or_default();cx.notify();})))
                .when(self.request.vocals.is_some(),|el|el.child(button("Play vocals").on_click(cx.listener(|v,_,_,cx|{v.error=v.play(true).err().unwrap_or_default();cx.notify();})))))
            .child(self.error.clone())
            .child(div().flex().gap_2().justify_end()
                .child(button("Timing modes").on_click(cx.listener(|v,_,w,_|{*v.outcome.borrow_mut()=json!({"action":"advanced"});w.remove_window();})))
                .child(button("Cancel").on_click(|_,w,_|w.remove_window()))
                .child(button(if self.scenes.len() == 1 { "Apply" } else { "Apply all lines" }).on_click(cx.listener(|v,_,w,_|{*v.outcome.borrow_mut()=json!({"lines":v.scenes.iter().map(|s|&s.proposed).collect::<Vec<_>>()});w.remove_window();}))))
    }
}

pub(super) fn edit(request: Request, scenes: Vec<Scene>) -> Result<Value, String> {
    let out = Rc::new(RefCell::new(Value::Null));
    let saved = out.clone();
    let error = Rc::new(RefCell::new(None));
    let failure = error.clone();
    Application::new().run(move |cx: &mut App| {
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(920.), px(530.)), cx);
        if let Err(e) = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |w, cx| {
                w.set_window_title("Hephaestus · Timing");
                let texture = texture(&scenes[0]);
                cx.new(|_| Editor {
                    request,
                    scenes,
                    index: 0,
                    bounds: Rc::new(Cell::new(Bounds::default())),
                    texture,
                    drag: None,
                    outcome: saved,
                    player: Player::default(),
                    error: String::new(),
                })
            },
        ) {
            *failure.borrow_mut() = Some(e.to_string());
            cx.quit();
        } else {
            hephaestus_frame::activate(cx);
        }
    });
    if let Some(e) = error.take() {
        Err(e)
    } else {
        Ok(out.take())
    }
}
