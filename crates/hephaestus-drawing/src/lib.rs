pub mod contours;
use image::RgbaImage;
use resvg::{tiny_skia, usvg};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fmt::Write as _,
    fs::{self, File},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

mod boundary;
mod options;
mod palette;
mod preview;
mod raster;
mod ui;

const MAX_BYTES: usize = 100_000_000;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    #[serde(skip)]
    revision: Option<(Arc<std::sync::atomic::AtomicU64>, u64)>,
    source: PathBuf,
    #[serde(default)]
    sequence: Vec<PathBuf>,
    #[serde(default)]
    x: f64,
    #[serde(default)]
    y: f64,
    #[serde(default = "default_precision")]
    color_precision: i32,
    #[serde(default = "default_speckle")]
    filter_speckle: usize,
    #[serde(default = "default_corner")]
    corner: i32,
    #[serde(default = "default_length")]
    simplify: f64,
    #[serde(default)]
    pixel: bool,
    #[serde(default)]
    advanced: bool,
    #[serde(default)]
    options: options::Options,
    active_position: Option<[f64; 2]>,
    style_color: Option<u32>,
    #[serde(default)]
    ffmpeg: Option<PathBuf>,
}

fn default_precision() -> i32 {
    5
}
fn default_corner() -> i32 {
    60
}
fn default_length() -> f64 {
    5.0
}
fn default_speckle() -> usize {
    4
}

#[derive(Serialize)]
struct ResultLines {
    #[serde(skip)]
    pixels: bool,
    #[serde(skip)]
    proxy: Option<Arc<gpui::RenderImage>>,
    #[serde(skip)]
    offset: [u32; 2],
    width: u32,
    height: u32,
    lines: Vec<String>,
    nodes: usize,
    bytes: usize,
}

struct Source {
    image: RgbaImage,
    tree: Option<usvg::Tree>,
    opaque_raster: bool,
}

fn dimensions(w: u32, h: u32, max_pixels: u64) -> Result<(), String> {
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > max_pixels {
        return Err("The image exceeds the drawing canvas limit.".into());
    }
    Ok(())
}

impl Source {
    fn open(request: &Request) -> Result<Self, String> {
        request.options.validate()?;
        if !request.x.is_finite()
            || !request.y.is_finite()
            || !(1..=8).contains(&request.color_precision)
            || !(0..=180).contains(&request.corner)
            || !(1.0..=30.0).contains(&request.simplify)
            || request.filter_speckle > 128
        {
            return Err("Invalid position, color precision or speckle threshold.".into());
        }
        if request
            .source
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
        {
            let mut options = usvg::Options::default();
            options.fontdb_mut().load_system_fonts();
            let data = fs::read(&request.source).map_err(|e| e.to_string())?;
            let tree = usvg::Tree::from_data(&data, &options).map_err(|e| e.to_string())?;
            let size = tree.size().to_int_size();
            dimensions(size.width(), size.height(), request.options.max_pixels)?;
            let mut canvas = tiny_skia::Pixmap::new(size.width(), size.height())
                .ok_or("Could not allocate SVG canvas.")?;
            resvg::render(
                &tree,
                tiny_skia::Transform::identity(),
                &mut canvas.as_mut(),
            );
            let image = RgbaImage::from_fn(size.width(), size.height(), |x, y| {
                let p = canvas.pixels()[(y * size.width() + x) as usize].demultiply();
                image::Rgba([p.red(), p.green(), p.blue(), p.alpha()])
            });
            Ok(Self {
                image,
                tree: Some(tree),
                opaque_raster: false,
            })
        } else {
            let image = raster::open(&request.source, request.options.max_pixels)?;
            let opaque_raster = image.pixels().all(|p| p[3] == 255);
            Ok(Self {
                image,
                tree: None,
                opaque_raster,
            })
        }
    }

    fn trace(&self, request: &Request) -> Result<ResultLines, String> {
        dimensions(
            self.image.width(),
            self.image.height(),
            request.options.max_pixels,
        )?;
        if request.advanced {
            options::trace(self, request, &request.options)
        } else {
            self.trace_image(request, &self.image)
        }
    }

    fn output_size(&self, request: &Request) -> (u32, u32) {
        let scaled = |v: u32| {
            (v as f64 * request.options.size_percent / 100.)
                .round()
                .max(1.) as u32
        };
        if request.advanced {
            (scaled(self.image.width()), scaled(self.image.height()))
        } else {
            self.image.dimensions()
        }
    }

    fn trace_image(&self, request: &Request, image: &RgbaImage) -> Result<ResultLines, String> {
        let (width, height) = self.output_size(request);
        let mut result = ResultLines {
            pixels: false,
            proxy: None,
            offset: [0; 2],
            width,
            height,
            lines: Vec::new(),
            nodes: 0,
            bytes: 0,
        };
        let compact = request.advanced
            && self.tree.is_none()
            && request.options.trace_profile == "compact";
        if !request.pixel {
            if let Some(tree) = &self.tree {
                if vector(tree.root(), request, &mut result)? {
                    return Ok(result);
                }
                result.lines.clear();
                result.nodes = 0;
                result.bytes = 0;
            } else if self.opaque_raster && !compact {
                let img = vtracer::ColorImage {
                    pixels: image.as_raw().clone(),
                    width: width as usize,
                    height: height as usize,
                };
                let config = vtracer::Config {
                    filter_speckle: request.filter_speckle,
                    color_precision: request.color_precision,
                    layer_difference: if request.advanced
                        && request.options.trace_profile == "quality"
                    {
                        16
                    } else {
                        24
                    },
                    corner_threshold: request.corner,
                    length_threshold: request.simplify,
                    max_iterations: if request.advanced
                        && request.options.trace_profile == "quality"
                    {
                        10
                    } else {
                        8
                    },
                    path_precision: Some(3),
                    ..Default::default()
                };
                let svg = vtracer::convert(img, config)?.to_string();
                let tree = usvg::Tree::from_str(&svg, &usvg::Options::default())
                    .map_err(|e| e.to_string())?;
                if !vector(tree.root(), request, &mut result)? {
                    return Err("Unsupported VTracer geometry.".into());
                }
                return Ok(result);
            }
        }
        let resized;
        let image = if image.dimensions() != (width, height) {
            resized = palette::resize(image, width, height);
            &resized
        } else {
            image
        };
        let direct = request.advanced
            && request.options.blur == 0.
            && (request.options.mode == "color" || request.options.color == "source" || compact);
        let precision = if direct { request.options.p_scale } else { 4 };
        let mut out = pixel_lines(
            image,
            request.x,
            request.y,
            precision,
            !request.advanced || request.options.merge_edges || compact,
            &mut |_| request.check(),
        )?;
        if request.revision.is_some() && preview::large(&out) {
            out.proxy = Some(preview::raster(image));
        }
        Ok(out)
    }
}

pub fn pixels_to_ass(image: RgbaImage, x: f64, y: f64) -> Result<Vec<String>, String> {
    pixels_to_ass_with(image, x, y, &mut |_| Ok(()))
}

pub fn pixels_to_ass_with(
    image: RgbaImage,
    x: f64,
    y: f64,
    row: &mut dyn FnMut(u32) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    dimensions(image.width(), image.height(), 40_000_000)?;
    Ok(pixel_lines(&image, x, y, 4, false, row)?.lines)
}

fn pixel_lines(
    image: &RgbaImage,
    x: f64,
    y: f64,
    scale: u8,
    compact: bool,
    row: &mut dyn FnMut(u32) -> Result<(), String>,
) -> Result<ResultLines, String> {
    dimensions(image.width(), image.height(), 250_000_000)?;
    if !x.is_finite() || !y.is_finite() {
        return Err("Invalid drawing position.".into());
    }
    let mut result = ResultLines {
        pixels: true,
        proxy: None,
        offset: [0; 2],
        width: image.width(),
        height: image.height(),
        lines: Vec::new(),
        nodes: 0,
        bytes: 0,
    };
    let mut colors: BTreeMap<[u8; 4], Vec<[u32; 4]>> = BTreeMap::new();
    let mut count = 0;
    let mut open = BTreeMap::new();
    for y in 0..=image.height() {
        row(y)?;
        let mut next = BTreeMap::new();
        let mut x = 0;
        while y < image.height() && x < image.width() {
            let color = image[(x, y)].0;
            let start = x;
            x += 1;
            while x < image.width() && image[(x, y)].0 == color {
                x += 1;
            }
            if color[3] == 0 {
                continue;
            }
            let run = (color, start, x);
            if next.len() >= 1_000_000 {
                return Err(
                    "Too many color changes in one row. Reduce image size or colors.".into(),
                );
            }
            next.insert(run, open.remove(&run).unwrap_or(y));
        }
        for ((color, start, x), top) in open {
            colors.entry(color).or_default().push([start, top, x, y]);
            count += 1;
            if count > 5_000_000 || colors.len() > 500_000 {
                return Err(
                    "Drawing exceeds the ASS output limit. Reduce image size or colors.".into(),
                );
            }
        }
        open = next;
    }
    let factor = 1u64 << (scale - 1);
    for (color, rects) in colors {
        let mut shape = String::new();
        for chunk in rects.chunks(65536) {
            if compact {
                row(image.height())?;
            }
            let rings = if compact {
                boundary::compact(chunk)
            } else {
                None
            };
            let mut append = |ring: &[[u32; 2]]| {
                for (i, &[x, y]) in ring.iter().enumerate() {
                    let op = match i {
                        0 => "m ",
                        1 => "l ",
                        _ => "",
                    };
                    write!(
                        shape,
                        "{op}{} {} ",
                        u64::from(x) * factor,
                        u64::from(y) * factor
                    )
                    .unwrap();
                }
                result.nodes += ring.len();
            };
            if let Some(rings) = rings {
                for ring in rings {
                    append(&ring);
                }
            } else {
                for &[l, t, r, b] in chunk {
                    append(&[[l, t], [r, t], [r, b], [l, b]]);
                }
            }
            if shape.len() + result.bytes > MAX_BYTES {
                return Err("Drawing exceeds the ASS output limit.".into());
            }
        }
        result.emit(x, y, color, &shape, scale)?;
    }
    Ok(result)
}

impl ResultLines {
    fn emit(&mut self, x: f64, y: f64, rgba: [u8; 4], path: &str, scale: u8) -> Result<(), String> {
        let [r, g, b, a] = rgba;
        let text = format!(
            r"{{\an7\pos({},{})\fscx100\fscy100\frz0\bord0\shad0\1c&H{b:02X}{g:02X}{r:02X}&\1a&H{:02X}&\p{scale}}}{}{{\p0}}",
            x,
            y,
            255 - a,
            path.trim_end()
        );
        self.bytes += text.len();
        if self.bytes > MAX_BYTES || self.lines.len() >= 500_000 {
            return Err("Drawing exceeds the ASS output limit.".into());
        }
        self.lines.push(text);
        Ok(())
    }
}

fn draw_cubic(
    shape: &mut String,
    points: [tiny_skia::Point; 4],
    limit: f32,
    depth: u8,
    coord: &impl Fn(tiny_skia::Point) -> String,
) -> usize {
    let [p, a, b, q] = points;
    let direction = |p: tiny_skia::Point, q: tiny_skia::Point| (q.x - p.x, q.y - p.y);
    let turn = |(x, y): (f32, f32), (u, v): (f32, f32)| {
        (x * v - y * u).atan2(x * u + y * v).abs().to_degrees()
    };
    let first = direction(p, a);
    let mid = direction(a, b);
    let last = direction(b, q);
    if depth < 9
        && limit < 180.
        && turn(first, mid).max(turn(mid, last)).max(turn(first, last)) > limit
    {
        let half = |p: tiny_skia::Point, q: tiny_skia::Point| {
            tiny_skia::Point::from_xy((p.x + q.x) * 0.5, (p.y + q.y) * 0.5)
        };
        let ab = half(a, b);
        let pa = half(p, a);
        let bq = half(b, q);
        let left = half(pa, ab);
        let right = half(ab, bq);
        let middle = half(left, right);
        return draw_cubic(shape, [p, pa, left, middle], limit, depth + 1, coord)
            + draw_cubic(shape, [middle, right, bq, q], limit, depth + 1, coord);
    }
    write!(shape, "b {} {} {} ", coord(a), coord(b), coord(q)).unwrap();
    3
}

fn vector(
    group: &usvg::Group,
    request: &Request,
    result: &mut ResultLines,
) -> Result<bool, String> {
    if group.opacity().get() != 1.0
        || group.clip_path().is_some()
        || group.mask().is_some()
        || !group.filters().is_empty()
        || group.blend_mode() != usvg::BlendMode::Normal
    {
        return Ok(false);
    }
    for node in group.children() {
        request.check()?;
        match node {
            usvg::Node::Group(child) => {
                if !vector(child, request, result)? {
                    return Ok(false);
                }
            }
            usvg::Node::Path(path) => {
                if !path.is_visible() {
                    continue;
                }
                if path.stroke().is_some() {
                    return Ok(false);
                }
                let Some(fill) = path.fill() else {
                    continue;
                };
                let usvg::Paint::Color(col) = fill.paint() else {
                    return Ok(false);
                };
                if fill.rule() != usvg::FillRule::NonZero {
                    return Ok(false);
                }
                let transform = path.abs_transform();
                let arc_limit = if request.advanced
                    && request
                        .source
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
                {
                    request.options.svg_arc_degrees as f32
                } else {
                    180.
                };
                let svg_scale = if request.advanced
                    && request
                        .source
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
                {
                    request.options.size_percent / 100.
                } else {
                    1.
                };
                let coord = |mut p: tiny_skia::Point| {
                    transform.map_point(&mut p);
                    let decimal = if request.advanced { 1e6 } else { 1000. };
                    let scale =
                        |v: f32| (f64::from(v) * 8. * decimal * svg_scale).round() / decimal;
                    format!("{} {}", scale(p.x), scale(p.y))
                };
                let mut shape = String::new();
                let mut prev = tiny_skia::Point::from_xy(0., 0.);
                let mut origin = prev;
                let mut polyline = false;
                for segment in path.data().segments() {
                    use tiny_skia::PathSegment::*;
                    let line_op = if polyline { "" } else { "l " };
                    polyline = matches!(segment, LineTo(_));
                    match segment {
                        MoveTo(p) => {
                            write!(shape, "m {} ", coord(p)).unwrap();
                            prev = p;
                            origin = p;
                            result.nodes += 1;
                        }
                        LineTo(p) => {
                            write!(shape, "{line_op}{} ", coord(p)).unwrap();
                            prev = p;
                            result.nodes += 1;
                        }
                        QuadTo(q, p) => {
                            let a = tiny_skia::Point::from_xy(
                                (prev.x + 2. * q.x) / 3.,
                                (prev.y + 2. * q.y) / 3.,
                            );
                            let b = tiny_skia::Point::from_xy(
                                (p.x + 2. * q.x) / 3.,
                                (p.y + 2. * q.y) / 3.,
                            );
                            result.nodes +=
                                draw_cubic(&mut shape, [prev, a, b, p], arc_limit, 0, &coord);
                            prev = p;
                        }
                        CubicTo(a, b, p) => {
                            let between =
                                |x: f32, from: f32, to: f32| x >= from.min(to) && x <= from.max(to);
                            let straight = (prev.x == a.x
                                && a.x == b.x
                                && b.x == p.x
                                && between(a.y, prev.y, p.y)
                                && between(b.y, a.y, p.y))
                                || (prev.y == a.y
                                    && a.y == b.y
                                    && b.y == p.y
                                    && between(a.x, prev.x, p.x)
                                    && between(b.x, a.x, p.x));
                            if straight {
                                write!(shape, "{line_op}{} ", coord(p)).unwrap();
                                result.nodes += 1;
                            } else {
                                result.nodes +=
                                    draw_cubic(&mut shape, [prev, a, b, p], arc_limit, 0, &coord);
                            }
                            prev = p;
                        }
                        Close => {
                            if prev != origin {
                                write!(shape, "{line_op}{} ", coord(origin)).unwrap();
                                result.nodes += 1;
                            }
                            prev = origin;
                        }
                    }
                }
                result.emit(
                    request.x,
                    request.y,
                    [
                        col.red,
                        col.green,
                        col.blue,
                        (fill.opacity().get() * 255.).round() as u8,
                    ],
                    &shape,
                    4,
                )?;
            }
            _ => return Ok(false),
        }
    }
    Ok(true)
}

impl Request {
    fn check(&self) -> Result<(), String> {
        if self
            .revision
            .as_ref()
            .is_some_and(|(rev, id)| rev.load(std::sync::atomic::Ordering::Relaxed) != *id)
        {
            Err("Preview superseded.".into())
        } else {
            Ok(())
        }
    }
    fn position(&self) -> (f64, f64) {
        if !self.advanced {
            return (self.x, self.y);
        }
        match self.options.position.as_str() {
            "Active pos" => self
                .active_position
                .map(|[x, y]| (x, y))
                .unwrap_or((self.x, self.y)),
            "Manual" => (self.options.x, self.options.y),
            _ => (0., 0.),
        }
    }
    fn converted(
        &self,
        mut previews: BTreeMap<usize, Arc<ResultLines>>,
        interactive: bool,
        current: impl Fn(usize) -> bool,
    ) -> Result<serde_json::Value, String> {
        let mut frames = Vec::new();
        let mut lines = 0;
        let mut bytes = 0;
        let mut response = serde_json::Value::Null;
        let mut request = self.clone();
        request.sequence.clear();
        for (index, path) in std::iter::once(&self.source)
            .chain(&self.sequence)
            .enumerate()
        {
            if !current(index) {
                return Err("Conversion cancelled.".into());
            }
            let result = match previews.remove(&index) {
                Some(result) => result,
                None => {
                    request.source.clone_from(path);
                    Arc::new(Source::open(&request)?.trace(&request)?)
                }
            };
            if interactive && result.lines.iter().any(|s| s.len() > 8_000_000) {
                return Err("One drawing exceeds Aegisub's transfer limit. Reduce Size %.".into());
            }
            if self.sequence.is_empty() {
                response = serde_json::to_value(result.as_ref()).map_err(|e| e.to_string())?;
                break;
            }
            bytes += result.bytes;
            lines += result.lines.len();
            if lines > 500_000 {
                return Err("Sequence exceeds 500,000 ASS lines.".into());
            }
            if bytes > MAX_BYTES {
                return Err("Sequence exceeds 100 million bytes of ASS output.".into());
            }
            let frame = Arc::try_unwrap(result)
                .map(|r| r.lines)
                .unwrap_or_else(|r| r.lines.clone());
            frames.push(serde_json::Value::Array(
                frame.into_iter().map(serde_json::Value::String).collect(),
            ));
        }
        if !current(self.sequence.len() + 1) {
            return Err("Conversion cancelled.".into());
        }
        if !self.sequence.is_empty() {
            response = serde_json::json!({"bytes":bytes});
            response["frames"] = serde_json::Value::Array(frames);
        }
        if self.advanced {
            response["options"] = serde_json::json!(self.options);
        }
        response["settings"] = serde_json::json!({"advanced":self.advanced,"pixel":self.pixel,"color_precision":self.color_precision,"filter_speckle":self.filter_speckle,"corner":self.corner,"simplify":self.simplify});
        Ok(response)
    }
}

pub fn run(args: &[OsString]) -> Result<(), String> {
    let usage = "hephaestus drawing --request INPUT --output OUTPUT\nFields: source, sequence (additional ordered images), x, y, pixel, color_precision, filter_speckle, corner, simplify. Set advanced=true for options.size_percent (0.01–100), trace_profile (balanced|quality|compact), reduction (light|medium|strong, default medium), and pixel options merge_edges (default true), rgba_error (0–7, default 0).";
    match args {
        [help] if help == "--help" => {
            println!("{usage}");
            Ok(())
        }
        [req, path, out, destination] if req == "--request" && out == "--output" => {
            let path = Path::new(path);
            let mut request: Request =
                serde_json::from_reader(File::open(path).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            if let Some(parent) = path.parent() {
                request.source = parent.join(request.source);
                for path in &mut request.sequence {
                    *path = parent.join(&*path);
                }
            }
            let result = request.converted(BTreeMap::new(), false, |_| true)?;
            let destination = Path::new(destination);
            let parent = destination
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
            {
                let mut writer = std::io::BufWriter::new(file.as_file_mut());
                serde_json::to_writer(&mut writer, &result).map_err(|e| e.to_string())?;
                writer.flush().map_err(|e| e.to_string())?;
            }
            file.as_file_mut().sync_all().map_err(|e| e.to_string())?;
            file.persist(destination)
                .map(|_| ())
                .map_err(|e| e.to_string())
        }
        [flag, pipe] if flag == "--session" => {
            let name = pipe
                .to_str()
                .and_then(|s| s.strip_prefix(r"\\.\pipe\hephaestus-"));
            if !name.is_some_and(|v| v.len() == 32 && v.bytes().all(|b| b.is_ascii_hexdigit())) {
                return Err("Invalid drawing session.".into());
            }
            let mut stream = File::options()
                .read(true)
                .write(true)
                .open(pipe)
                .map_err(|e| e.to_string())?;
            let result = (|| {
                let mut buf = Vec::new();
                BufReader::new(&stream)
                    .take(1_048_577)
                    .read_until(b'\n', &mut buf)
                    .map_err(|e| e.to_string())?;
                if buf.len() > 1_048_576 {
                    return Err("Drawing request is too large.".into());
                }
                let request: Request = serde_json::from_slice(&buf).map_err(|e| e.to_string())?;
                ui::edit(request)
            })();
            let text = match &result {
                Ok(value) => value.to_string(),
                Err(reason) => reason.clone(),
            };
            stream
                .write_all(text.as_bytes())
                .map_err(|e| e.to_string())?;
            result.map(|_| ())
        }
        _ => Err(usage.into()),
    }
}
