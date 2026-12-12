mod contour;
pub use contour::{contour, contour_with_error};
pub mod guide;
mod inpaint;
pub mod lasso;
mod models;
mod palette;
pub mod surface;
pub mod telea;
pub use inpaint::restore;
pub use models::{Models, Settings};
pub use palette::profile_patch;

use hephaestus_frame::SharedFrame;
use image::{GrayImage, Rgb, RgbImage, RgbaImage};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    ffi::{OsStr, OsString},
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
};

pub const CANCELLED: &str = "Cancelled.";

#[derive(Default)]
pub struct Progress {
    cancelled: AtomicBool,
    done: AtomicU64,
    total: AtomicU64,
    part: AtomicUsize,
    parts: AtomicUsize,
    stage: Mutex<(&'static str, bool)>,
}

impl Progress {
    pub fn reset(&self) {
        self.cancelled.store(false, Relaxed);
        self.part.store(0, Relaxed);
        self.parts.store(0, Relaxed);
        let _ = self.stage("", 0, false);
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Relaxed);
    }

    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }

    pub fn check(&self) -> Result<(), String> {
        if self.cancelled() {
            Err(CANCELLED.into())
        } else {
            Ok(())
        }
    }

    pub fn stage(&self, label: &'static str, total: u64, native: bool) -> Result<(), String> {
        let mut stage = self.stage.lock().unwrap_or_else(|e| e.into_inner());
        *stage = (label, native);
        self.done.store(0, Relaxed);
        self.total.store(total, Relaxed);
        self.check()
    }

    pub fn step(&self, done: u64) -> Result<(), String> {
        self.done.store(done, Relaxed);
        self.check()
    }

    pub fn part(&self, index: usize, count: usize) {
        self.parts.store(count, Relaxed);
        self.part.store(index, Relaxed);
    }

    pub fn status(&self) -> (&'static str, bool, Option<f32>, Option<(usize, usize)>) {
        let stage = self.stage.lock().unwrap_or_else(|e| e.into_inner());
        let (label, native) = *stage;
        let total = self.total.load(Relaxed);
        let inner = (total > 0).then(|| self.done.load(Relaxed).min(total) as f32 / total as f32);
        let (part, parts) = (self.part.load(Relaxed), self.parts.load(Relaxed));
        if parts == 0 {
            return (label, native, inner, None);
        }
        (label, native, inner, Some(((part + 1).min(parts), parts)))
    }
}

pub(crate) fn coord(pos: u32, out: u32, input: u32) -> (usize, usize, f32) {
    let x = (((pos as f64 + 0.5) * input as f64 / out as f64) - 0.5)
        .clamp(0., input.saturating_sub(1) as f64);
    let i = x.floor() as usize;
    (i, (i + 1).min(input as usize - 1), (x - i as f64) as f32)
}

pub(crate) fn resize(image: &RgbImage, w: u32, h: u32) -> RgbImage {
    let (iw, ih) = image.dimensions();
    if iw == w && ih == h {
        return image.clone();
    }
    if iw > w || ih > h {
        return RgbImage::from_fn(w, h, |x, y| {
            let x0 = x as f64 * iw as f64 / w as f64;
            let x1 = (x + 1) as f64 * iw as f64 / w as f64;
            let y0 = y as f64 * ih as f64 / h as f64;
            let y1 = (y + 1) as f64 * ih as f64 / h as f64;
            let mut rgb = [0.; 3];
            let area = (x1 - x0) * (y1 - y0);
            for sy in (y0.floor() as u32)..(y1.ceil() as u32).min(ih) {
                for sx in (x0.floor() as u32)..(x1.ceil() as u32).min(iw) {
                    let weight = ((x1.min((sx + 1) as f64) - x0.max(sx as f64))
                        * (y1.min((sy + 1) as f64) - y0.max(sy as f64)))
                        / area;
                    let p = image.get_pixel(sx, sy);
                    for ch in 0..3 {
                        rgb[ch] += p[ch] as f64 * weight;
                    }
                }
            }
            Rgb(rgb.map(|v| v.round_ties_even().clamp(0., 255.) as u8))
        });
    }
    RgbImage::from_fn(w, h, |x, y| {
        let xx = (((x as f64 + 0.5) * iw as f64 / w as f64) - 0.5) as f32;
        let yy = (((y as f64 + 0.5) * ih as f64 / h as f64) - 0.5) as f32;
        let x0 = xx.floor() as i32;
        let y0 = yy.floor() as i32;
        let a = x0.clamp(0, iw as i32 - 1) as usize;
        let b = (x0 + 1).clamp(0, iw as i32 - 1) as usize;
        let c = y0.clamp(0, ih as i32 - 1) as usize;
        let d = (y0 + 1).clamp(0, ih as i32 - 1) as usize;
        let fx = if a == b { 0. } else { xx - x0 as f32 };
        let fy = yy - y0 as f32;
        Rgb(std::array::from_fn(|k| {
            let horizontal = (fx * 2048.).round_ties_even() as i32;
            let vertical = (fy * 2048.).round_ties_even() as i32;
            let row = |r: usize| {
                (i32::from(image.get_pixel(a as u32, r as u32)[k]) * (2048 - horizontal)
                    + i32::from(image.get_pixel(b as u32, r as u32)[k]) * horizontal)
                    >> 4
            };
            ((((row(c) * (2048 - vertical)) >> 16) + ((row(d) * vertical) >> 16) + 2) >> 2) as u8
        }))
    })
}

const TRANSFER_LIMIT: usize = 7_900_000;

pub struct PatchPreview {
    pub layer: Option<hephaestus_ass::Overlay>,
    lines: Option<Vec<String>>,
    bytes: usize,
}

pub struct Region {
    pub order: usize,
    pub mask: GrayImage,
    pub guide: Option<GrayImage>,
    pub prompts: Vec<[i32; 3]>,
    pub bounds: Option<[i32; 4]>,
    pub repaired: Option<RgbImage>,
    pub patch: Option<RgbaImage>,
    pub rendered: Option<PatchPreview>,
    pub ink: Option<GrayImage>,
    pub ink_edited: bool,
    engine: &'static str,
    bands: Vec<[u8; 3]>,
}

impl Region {
    pub fn invalidate_patch(&mut self) {
        self.repaired = None;
        self.patch = None;
        self.rendered = None;
    }
}

pub struct Editor {
    pub frame: RgbImage,
    pub regions: Vec<Region>,
    pub models: Models,
    pub profile: String,
    pub immediate: bool,
    pub sensitivity: u8,
    pub simplify: f64,
    pub contour_error: f64,
    pub progress: Arc<Progress>,
}

impl Editor {
    pub fn refine(&mut self, i: usize) -> Result<(), String> {
        let p = &self.progress;
        let region = &self.regions[i];
        if !region.prompts.is_empty() || region.bounds.is_some() {
            p.stage("Loading segmentation model", 0, true)?;
            self.models.check(true)?;
        }
        p.stage("Segmenting", 0, true)?;
        let mut mask = self.models.segment(
            &self.frame,
            &region.prompts,
            region.bounds,
            region.guide.as_ref(),
        )?;
        p.check()?;
        if let Some(g) = &region.guide {
            for (p, &v) in mask.iter_mut().zip(g.iter()) {
                if v == 0 {
                    *p = 0;
                }
            }
        }
        let region = &mut self.regions[i];
        region.mask = mask;
        region.ink = None;
        region.ink_edited = false;
        region.invalidate_patch();
        Ok(())
    }

    pub fn repair(&mut self, i: usize) -> Result<(), String> {
        if self.regions[i].repaired.is_some() {
            return Ok(());
        }
        let p = &self.progress;
        let r = &self.regions[i];
        if r.mask.iter().all(|&v| v == 0) {
            return Err("Select an area to inpaint.".into());
        }
        let (mut repaired, patch, ink, bands, engine) = if self.profile == "direct" {
            let repaired = inpaint::restore_with(&mut self.models, &self.frame, &r.mask, p)?;
            p.stage("Grouping patch colors", 0, false)?;
            let patch = palette::patch(&repaired, &r.mask);
            (repaired, patch, None, Vec::new(), "LaMa")
        } else {
            let target = if r.ink_edited {
                r.ink
                    .as_ref()
                    .filter(|ink| ink.iter().any(|&v| v != 0))
                    .ok_or("Mark ink to remove or detect it again.")?
            } else {
                &r.mask
            };
            let fit = surface::analyze_with(
                &self.frame,
                &r.mask,
                self.profile == "autogrask-classic",
                f64::from(self.sensitivity),
                p,
            )?;
            if self.profile == "autogrask"
                || self.profile == "autogrask-classic"
                || (self.profile == "auto" && fit.texture <= 14.)
            {
                let engine = if self.profile == "autogrask-classic" {
                    "autogrask-classic"
                } else {
                    "autogrask"
                };
                p.stage("Building gradient bands", 0, false)?;
                let (image, bands) = surface::gradient(&fit, target);
                let fresh = r.ink.is_none().then_some(fit.ink);
                (fit.fill, image, fresh, bands, engine)
            } else {
                let fresh = r.ink.is_none().then_some(fit.ink);
                let ink = fresh.as_ref().or(r.ink.as_ref()).unwrap();
                let (w, h) = ink.dimensions();
                let inpaint = GrayImage::from_fn(w, h, |x, y| {
                    let present = r.mask[(x, y)][0] != 0
                        && (-2i32..=2).any(|dy| {
                            let k = if dy.abs() == 2 { 0 } else { 2 };
                            (-k..=k).any(|dx| {
                                let (i, j) = (x as i64 + i64::from(dx), y as i64 + i64::from(dy));
                                i >= 0
                                    && j >= 0
                                    && i < i64::from(w)
                                    && j < i64::from(h)
                                    && ink[(i as u32, j as u32)][0] != 0
                            })
                        });
                    image::Luma([255 * u8::from(present)])
                });
                let (repaired, engine) =
                    match inpaint::restore_with(&mut self.models, &self.frame, &inpaint, p) {
                        Ok(image) => (image, "LaMa"),
                        Err(e) if p.cancelled() => return Err(e),
                        Err(_) => (telea::restore_with(&self.frame, &inpaint, p)?, "Telea"),
                    };
                p.stage("Grouping patch colors", 0, false)?;
                let patch = profile_patch(&repaired, target);
                (repaired, patch, fresh, Vec::new(), engine)
            }
        };
        p.check()?;
        if self.profile != "direct"
            && r.ink_edited
            && let Some(ink) = &r.ink
        {
            for ((pixel, original), &a) in repaired
                .pixels_mut()
                .zip(self.frame.pixels())
                .zip(ink.iter())
            {
                for c in 0..3 {
                    pixel[c] = ((u32::from(pixel[c]) * u32::from(a)
                        + u32::from(original[c]) * u32::from(255 - a)
                        + 127)
                        / 255) as u8;
                }
            }
        }
        let r = &mut self.regions[i];
        r.rendered = None;
        r.bands = bands;
        r.patch = Some(patch);
        if ink.is_some() {
            r.ink = ink;
        }
        r.repaired = Some(repaired);
        r.engine = engine;
        Ok(())
    }

    pub fn detect_ink(&mut self, i: usize) -> Result<(), String> {
        let ink = surface::analyze_with(
            &self.frame,
            &self.regions[i].mask,
            self.profile == "autogrask-classic",
            f64::from(self.sensitivity),
            &self.progress,
        )?
        .ink;
        self.progress.check()?;
        let r = &mut self.regions[i];
        r.ink = Some(ink);
        r.ink_edited = false;
        r.invalidate_patch();
        Ok(())
    }
    pub fn guide_mode(&mut self, i: usize, inside: bool) -> Result<(), String> {
        let g = self.regions[i]
            .guide
            .as_ref()
            .ok_or("This region has no ASS guide.")?;
        let mask = if inside {
            surface::inside_with(&self.frame, g, &self.progress)?
        } else {
            g.clone()
        };
        self.progress.check()?;
        let r = &mut self.regions[i];
        r.mask = mask;
        r.ink = None;
        r.ink_edited = false;
        r.invalidate_patch();
        Ok(())
    }

    fn lines(
        &mut self,
        i: usize,
        paint: impl Fn(RgbaImage) -> Result<Vec<String>, String>,
    ) -> Result<Vec<String>, String> {
        self.repair(i)?;
        let image = self.regions[i].patch.as_ref().unwrap();
        if self.profile == "direct" {
            paint(image.clone())
        } else {
            surface::patch_lines_with(image, self.simplify, &self.regions[i].bands, &self.progress)
        }
    }

    pub fn render_patch(
        &mut self,
        i: usize,
        paint: impl Fn(RgbaImage) -> Result<Vec<String>, String>,
    ) -> Result<(), String> {
        let lines = self.lines(i, paint)?;
        let (w, h) = self.frame.dimensions();
        self.progress
            .stage("Rendering preview with libass", 0, true)?;
        let ass = hephaestus_ass::drawing_script(w, h, &lines);
        let rendered = hephaestus_ass::Renderer::installed(w, h)?.render(&ass, 0)?;
        self.progress.check()?;
        let used: usize = self
            .regions
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != i)
            .filter_map(|(_, region)| region.rendered.as_ref().map(|preview| preview.bytes))
            .sum();
        let bytes = lines.iter().map(String::capacity).sum::<usize>()
            + lines.capacity() * size_of::<String>();
        let fits = used + bytes <= TRANSFER_LIMIT;
        self.regions[i].rendered = Some(PatchPreview {
            layer: rendered,
            lines: fits.then_some(lines),
            bytes: if fits { bytes } else { 0 },
        });
        Ok(())
    }

    pub fn finish(
        &mut self,
        mode: &str,
        paint: impl Fn(RgbaImage) -> Result<Vec<String>, String>,
    ) -> Result<Value, String> {
        let progress = Arc::clone(&self.progress);
        let count = self.regions.len();
        let mut groups = Vec::new();
        for i in 0..count {
            progress.part(i, count);
            progress.stage("Tracing outline", 0, false)?;
            let tolerance = if mode == "fill" {
                0.
            } else {
                self.contour_error
            };
            let path = contour_with_error(&self.regions[i].mask, tolerance)
                .map_err(|e| format!("Region {}: {e}", self.regions[i].order))?;
            let mut group = json!({"order":self.regions[i].order,"path":path});
            if mode == "fill" {
                group["lines"] = match self.regions[i]
                    .rendered
                    .as_ref()
                    .and_then(|p| p.lines.as_ref())
                {
                    Some(lines) => json!(lines),
                    None => json!(self.lines(i, &paint)?),
                };
                group["stats"] = json!({"engine":self.regions[i].engine});
            }
            groups.push(group);
        }
        progress.part(count, count);
        progress.stage("Packing output", 0, false)?;
        let reply = json!({"version":1,"status":"ok","output_mode":mode,"regions":groups});
        if reply.to_string().len() > TRANSFER_LIMIT {
            return Err("The combined mask output exceeds the ASS transfer limit.".into());
        }
        progress.check()?;
        Ok(reply)
    }
}

#[derive(Deserialize)]
struct GuiRegion {
    order: usize,
    text: String,
    style: Option<guide::DrawingStyle>,
}

#[derive(Deserialize)]
struct GuiRequest {
    settings: Settings,
    frame: SharedFrame,
    playres: [u32; 2],
    regions: Vec<GuiRegion>,
    #[serde(default)]
    profile: Option<String>,
    #[serde(default)]
    inside: bool,
    #[serde(default)]
    immediate: bool,
}

fn dimensions(w: u32, h: u32) -> Result<(), String> {
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 40_000_000 {
        return Err("Invalid mask canvas dimensions.".into());
    }
    Ok(())
}

fn compose(
    request: GuiRequest,
    edit: impl FnOnce(Editor) -> Result<Option<Value>, String>,
) -> Result<Value, String> {
    let [w, h] = request.playres;
    dimensions(w, h)?;
    if request.regions.is_empty()
        || u64::from(w) * u64::from(h) * request.regions.len() as u64 > 128 * 1024 * 1024
    {
        return Err("Too many mask regions for this canvas.".into());
    }
    let f = &request.frame;
    dimensions(f.width, f.height)?;
    let raw = f.with_bytes(|p| {
        RgbImage::from_fn(f.width, f.height, |x, y| {
            let row = if f.flipped { f.height - 1 - y } else { y };
            let i = row as usize * f.pitch + x as usize * 4;
            Rgb([p[i + 2], p[i + 1], p[i]])
        })
    })?;
    let frame = if raw.width() == w && raw.height() == h {
        raw
    } else {
        resize(&raw, w, h)
    };
    let regions = request
        .regions
        .into_iter()
        .map(|r| {
            let mask = match &r.style {
                Some(style) => guide::from_style(&r.text, w, h, style)?,
                None => guide::from_line(&r.text, w, h)?,
            };
            let guide = mask.iter().any(|&v| v != 0).then(|| mask.clone());
            Ok::<_, String>(Region {
                order: r.order,
                mask,
                guide,
                prompts: Vec::new(),
                bounds: None,
                repaired: None,
                patch: None,
                rendered: None,
                ink: None,
                ink_edited: false,
                engine: "",
                bands: Vec::new(),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let profile = request.profile.unwrap_or("direct".into());
    if ![
        "direct",
        "auto",
        "automask",
        "autogrask",
        "autogrask-classic",
    ]
    .contains(&profile.as_str())
    {
        return Err("Unknown surface profile.".into());
    }
    let mut editor = Editor {
        frame,
        models: Models::new(request.settings),
        regions,
        profile,
        immediate: request.immediate,
        sensitivity: 18,
        simplify: 0.8,
        contour_error: 0.,
        progress: Arc::default(),
    };
    if request.inside {
        for i in 0..editor.regions.len() {
            editor.guide_mode(i, true)?;
        }
    }
    if editor.profile != "direct" {
        let missing: Vec<_> = editor
            .regions
            .iter()
            .enumerate()
            .filter(|(_, r)| r.guide.is_none())
            .map(|(i, _)| i)
            .collect();
        if !missing.is_empty() {
            for (i, mask) in missing
                .iter()
                .zip(surface::global(&editor.frame, missing.len())?)
            {
                editor.regions[*i].mask = mask;
            }
        }
    }
    Ok(edit(editor)?.unwrap_or(Value::Null))
}

pub fn session(
    pipe: &OsStr,
    edit: impl FnOnce(Editor) -> Result<Option<Value>, String>,
) -> Result<(), String> {
    if !pipe
        .to_str()
        .and_then(|s| s.strip_prefix(r"\\.\pipe\hephaestus-"))
        .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err("Invalid mask session name.".into());
    }
    let mut file = fs::File::options()
        .read(true)
        .write(true)
        .open(pipe)
        .map_err(|e| e.to_string())?;
    let response = (|| {
        let mut bytes = Vec::new();
        BufReader::new(&file)
            .take(9 * 1024 * 1024)
            .read_until(b'\n', &mut bytes)
            .map_err(|e| e.to_string())?;
        if !bytes.ends_with(b"\n") {
            return Err("Incomplete mask request.".into());
        }
        compose(
            serde_json::from_slice(&bytes).map_err(|e| e.to_string())?,
            edit,
        )
    })();
    match response {
        Ok(v) => file
            .write_all(v.to_string().as_bytes())
            .map_err(|e| e.to_string()),
        Err(e) => {
            let _ = file.write_all(e.as_bytes());
            Err(e)
        }
    }
}

#[derive(Deserialize)]
struct Operation {
    settings: Settings,
    image: PathBuf,
    action: String,
    #[serde(default)]
    points: Vec<[i32; 3]>,
    #[serde(rename = "box")]
    bounds: Option<[i32; 4]>,
    mask: Option<PathBuf>,
    #[serde(default)]
    profile: Option<String>,
    #[serde(default)]
    sensitivity: Option<u8>,
}

pub fn run(args: &[OsString]) -> Result<(), String> {
    let usage = "hephaestus mask --request <json> --output <png>\nActions: segment (points or box), find, inpaint, inside, ink, surface (mask PNG).";
    if args.len() == 1 && args[0] == "--help" {
        println!("{usage}");
        return Ok(());
    }
    let [a, spec, b, dest] = args else {
        return Err(usage.into());
    };
    if a != "--request" || b != "--output" {
        return Err(usage.into());
    }
    let input = Path::new(spec);
    let root = input.parent().unwrap_or(Path::new("."));
    let dest = Path::new(dest);
    if dest.exists() {
        return Err("Choose a new output file.".into());
    }
    let r: Operation = serde_json::from_slice(&fs::read(input).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let path = root.join(&r.image);
    let (w, h) = image::image_dimensions(&path).map_err(|e| e.to_string())?;
    dimensions(w, h)?;
    let image = image::open(path).map_err(|e| e.to_string())?.to_rgb8();
    let mut models = Models::new(r.settings);
    let result = match r.action.as_str() {
        "find" => image::DynamicImage::ImageLuma8(
            surface::global(&image, 1)?
                .into_iter()
                .next()
                .ok_or("No area detected.")?,
        ),
        "segment" => {
            image::DynamicImage::ImageLuma8(models.segment(&image, &r.points, r.bounds, None)?)
        }
        "inpaint" | "inside" | "ink" | "surface" => {
            let path = root.join(r.mask.ok_or("Supply a mask PNG.")?);
            if image::image_dimensions(&path).map_err(|e| e.to_string())? != (w, h) {
                return Err("Mask and image dimensions differ.".into());
            }
            let mask = image::open(path).map_err(|e| e.to_string())?.to_luma8();
            match r.action.as_str() {
                "inpaint" => image::DynamicImage::ImageRgb8(restore(&mut models, &image, &mask)?),
                "inside" => image::DynamicImage::ImageLuma8(surface::inside(&image, &mask)?),
                _ => {
                    let fit = surface::analyze(
                        &image,
                        &mask,
                        r.profile.as_deref() == Some("autogrask-classic"),
                        f64::from(r.sensitivity.unwrap_or(18)),
                    )?;
                    if r.action == "ink" {
                        image::DynamicImage::ImageLuma8(fit.ink)
                    } else {
                        image::DynamicImage::ImageRgb8(fit.fill)
                    }
                }
            }
        }
        _ => return Err(usage.into()),
    };
    let dir = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut pending = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    result
        .write_to(&mut pending, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    pending.persist_noclobber(dest).map_err(|e| e.to_string())?;
    Ok(())
}
