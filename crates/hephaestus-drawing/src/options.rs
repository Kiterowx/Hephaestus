use super::{
    Request, ResultLines, Source,
    contours::{pixel_contours, simplify_path},
};
use image::{GrayImage, Luma, RgbaImage};
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, fmt::Write};

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Options {
    pub merge_edges: bool,
    pub size_percent: f64,
    pub rgba_error: u8,
    pub reduction: String,
    pub mode: String,
    pub color: String,
    pub trace_profile: String,
    pub threshold: f64,
    pub p_scale: u8,
    pub simplify: f64,
    pub min_area: f64,
    pub denoise: u32,
    pub blur: f64,
    pub max_chars: usize,
    pub line_warning: usize,
    pub max_pixels: u64,
    pub svg_precision: u8,
    pub svg_arc_degrees: f64,
    pub position: String,
    pub x: f64,
    pub y: f64,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            merge_edges: true,
            size_percent: 100.,
            rgba_error: 0,
            reduction: "medium".into(),
            mode: "auto".into(),
            color: "style".into(),
            trace_profile: "balanced".into(),
            threshold: 50.,
            p_scale: 4,
            simplify: 1.,
            min_area: 2.,
            denoise: 0,
            blur: 0.,
            max_chars: 1_000_000,
            line_warning: 256,
            max_pixels: 40_000_000,
            svg_precision: 3,
            svg_arc_degrees: 30.,
            position: "0,0".into(),
            x: 0.,
            y: 0.,
        }
    }
}
impl Options {
    pub fn validate(&self) -> Result<(), String> {
        if ![
            "auto",
            "alpha",
            "color",
            "luma",
            "dark-matte",
            "white-matte",
        ]
        .contains(&self.mode.as_str())
            || !["source", "style"].contains(&self.color.as_str())
            || !["balanced", "quality", "compact"].contains(&self.trace_profile.as_str())
            || !["light", "medium", "strong"].contains(&self.reduction.as_str())
            || !["0,0", "Active pos", "Manual"].contains(&self.position.as_str())
            || !(0.01..=100.).contains(&self.size_percent)
            || self.rgba_error > 7
            || !(1..=6).contains(&self.p_scale)
            || !(0.0..=100.).contains(&self.threshold)
            || !(0.0..=100.).contains(&self.blur)
            || !(0.0..=1000.).contains(&self.simplify)
            || !(0.0..=1e9).contains(&self.min_area)
            || self.denoise > 50
            || !(1..=250_000_000).contains(&self.max_pixels)
            || !(1..=100_000_000).contains(&self.max_chars)
            || !(1..=500_000).contains(&self.line_warning)
            || self.svg_precision > 5
            || !(1.0..=90.).contains(&self.svg_arc_degrees)
            || self.x.abs() > 1e7
            || self.y.abs() > 1e7
        {
            return Err("Invalid Drawing options.".into());
        }
        Ok(())
    }
}

fn median<'a>(
    image: &'a RgbaImage,
    r: u32,
    request: &Request,
) -> Result<Cow<'a, RgbaImage>, String> {
    if r == 0 {
        return Ok(Cow::Borrowed(image));
    }
    let (w, h) = image.dimensions();
    let mut out = image.clone();
    let r = r as i32;
    let middle = (2 * r + 1).pow(2) / 2;
    for y in 0..h {
        request.check()?;
        let mut counts = [[0i32; 256]; 3];
        let column = |counts: &mut [[i32; 256]; 3], x: i32, delta: i32| {
            let x = x.clamp(0, w as i32 - 1) as u32;
            for dy in -r..=r {
                let pixel = image[(x, (y as i32 + dy).clamp(0, h as i32 - 1) as u32)];
                for ch in 0..3 {
                    counts[ch][pixel[ch] as usize] += delta;
                }
            }
        };
        for dx in -r..=r {
            column(&mut counts, dx, 1);
        }
        for x in 0..w {
            for ch in 0..3 {
                let mut acc = 0;
                out[(x, y)][ch] = counts[ch]
                    .iter()
                    .position(|n| {
                        acc += n;
                        acc > middle
                    })
                    .unwrap() as u8;
            }
            column(&mut counts, x as i32 - r, -1);
            column(&mut counts, x as i32 + r + 1, 1);
        }
    }
    Ok(Cow::Owned(out))
}

fn luma([r, g, b, _]: [u8; 4]) -> f32 {
    0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b)
}

fn mode<'a>(image: &RgbaImage, options: &'a Options, threshold: f32) -> &'a str {
    if options.mode != "auto" {
        return &options.mode;
    }
    if options.color == "source" || options.trace_profile == "compact" {
        return "color";
    }
    let (mut dark, mut bright) = (0u64, 0u64);
    for p in image.pixels() {
        if p[3] < 255 {
            return "alpha";
        }
        let lum = luma(p.0);
        dark += u64::from(lum <= threshold.min(64.));
        bright += u64::from(lum >= threshold.max(191.));
    }
    if dark > 0
        && bright > 0
        && (dark + bright) * 10 >= 9 * u64::from(image.width()) * u64::from(image.height())
    {
        if bright <= dark {
            "white-matte"
        } else {
            "dark-matte"
        }
    } else {
        "color"
    }
}

fn mask_lines(
    image: &RgbaImage,
    mode: &str,
    o: &Options,
    threshold: f32,
    x: f64,
    y: f64,
) -> Result<ResultLines, String> {
    if mode == "alpha" && image.pixels().all(|p| p[3] == 255) {
        return Err("Alpha mode requires a transparent image.".into());
    }
    let (w, h) = image.dimensions();
    let (mut left, mut top) = (w, h);
    let mask = GrayImage::from_fn(w, h, |x, y| {
        let p = image[(x, y)].0;
        let a = f32::from(p[3]) / 255.;
        let inside = match mode {
            "alpha" => f32::from(p[3]) > threshold,
            "white-matte" => luma(p) * a >= threshold,
            _ => luma(p) * a + 255. * (1. - a) <= threshold,
        };
        if inside {
            left = left.min(x);
            top = top.min(y);
        }
        Luma([if inside { 255 } else { 0 }])
    });
    let mut paths = Vec::new();
    for ring in pixel_contours(&mask)? {
        let area = ring
            .iter()
            .zip(ring.iter().cycle().skip(1))
            .map(|(a, b)| a[0] * b[1] - b[0] * a[1])
            .sum::<f64>()
            .abs()
            * 0.5;
        if area < o.min_area {
            continue;
        }
        let poly = simplify_path(&ring, o.simplify);
        paths.push((area, if poly.len() >= 3 { poly } else { ring }));
    }
    paths.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut shape = String::new();
    let mut nodes = 0usize;
    for (_, poly) in paths {
        for (i, p) in poly.iter().chain(poly.first()).enumerate() {
            if i == 0 {
                shape.push_str("m ")
            } else if i == 1 {
                shape.push_str("l ")
            }
            write!(
                shape,
                "{} {} ",
                ((p[0] - f64::from(left)) * 8.).round(),
                ((p[1] - f64::from(top)) * 8.).round()
            )
            .unwrap();
        }
        nodes += poly.len();
    }
    let mut result = ResultLines {
        pixels: false,
        proxy: None,
        offset: [left, top],
        width: w,
        height: h,
        lines: Vec::new(),
        nodes,
        bytes: 0,
    };
    if !shape.is_empty() {
        let line = format!(
            r"{{\an7\pos({},{})\fscx100\fscy100\frz0\bord0\shad0\p4}}{}{{\p0}}",
            x + f64::from(left),
            y + f64::from(top),
            shape.trim_end()
        );
        result.bytes = line.len();
        if result.bytes > super::MAX_BYTES {
            return Err("Drawing exceeds 100 million bytes of ASS output.".into());
        }
        result.lines.push(line);
    }
    Ok(result)
}

pub(super) fn trace(
    source: &Source,
    request: &Request,
    o: &Options,
) -> Result<ResultLines, String> {
    o.validate()?;
    let (x, y) = request.position();
    let mut normal = request.clone();
    normal.x = x;
    normal.y = y;
    let threshold = (o.threshold * 255. / 100.).round_ties_even() as f32;
    let svg = source.tree.is_some();
    let (w, h) = source.output_size(request);
    let resized;
    let input = if !svg && (w, h) != source.image.dimensions() {
        resized = super::palette::resize(&source.image, w, h);
        &resized
    } else {
        &source.image
    };
    request.check()?;
    let mut image = if svg {
        Cow::Borrowed(&source.image)
    } else {
        median(input, o.denoise, request)?
    };
    let mode = if svg {
        "color"
    } else {
        mode(&image, o, threshold)
    };
    let compact = !svg && mode == "color" && o.trace_profile == "compact";
    let mut result = if mode == "color" {
        if compact {
            super::palette::compact(image.to_mut(), &o.reduction, request)?;
        } else if !svg
            && (o.mode == "color" || o.color == "source")
            && o.rgba_error != 0
            && (request.pixel || !source.opaque_raster)
        {
            super::palette::reduce(image.to_mut(), o.rgba_error);
        }
        request.check()?;
        source.trace_image(&normal, &image)?
    } else {
        mask_lines(&image, mode, o, threshold, x, y)?
    };
    let keep_color = mode == "color" && (o.color == "source" || o.mode == "color" || compact);
    if result.pixels && keep_color && o.blur == 0. {
        return Ok(result);
    }
    result.bytes = 0;
    for line in &mut result.lines {
        request.check()?;
        let (tags, drawing) = line.split_once(r"\p4}").ok_or("Invalid drawing scale.")?;
        let geometry = drawing
            .strip_suffix(r"{\p0}")
            .ok_or("Invalid drawing terminator.")?;
        let tags = if keep_color {
            tags.to_owned()
        } else {
            let mut tags = tags.to_owned();
            if let Some(start) = tags.find(r"\1c&H")
                && let Some(end) = tags[start + 4..].find('&')
            {
                tags.replace_range(start..start + end + 5, "");
            }
            tags
        };
        let mut out = tags;
        if o.blur > 0. {
            write!(out, r"\blur{}", o.blur).unwrap();
        }
        write!(out, r"\p{}}}", o.p_scale).unwrap();
        let factor = f64::from(1u32 << (o.p_scale - 1)) / 8.;
        for (i, token) in geometry.split_whitespace().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            if let Ok(v) = token.parse::<f64>() {
                let decimal = 10f64.powi(i32::from(o.svg_precision));
                write!(out, "{}", (v * factor * decimal).round() / decimal).unwrap();
            } else {
                out.push_str(token);
            }
        }
        out.push_str(r"{\p0}");
        result.bytes += out.len();
        if result.bytes > super::MAX_BYTES {
            return Err("Drawing exceeds 100 million bytes of ASS output.".into());
        }
        *line = out;
    }
    Ok(result)
}
