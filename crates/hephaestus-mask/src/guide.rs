use hephaestus_ass::Shape;
use image::{GrayImage, Luma};
use regex::Regex;
use std::sync::LazyLock;
use tiny_skia::{FillRule, Mask, PathBuilder, Transform};

type Paths = Vec<Vec<[f64; 2]>>;
static BLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{([^{}]*)\}").unwrap());
static DRAW: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\\(pbo|p|an)\s*([-+]?(?:\d+(?:\.\d*)?|\.\d+))").unwrap());
static POS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\\pos\s*\(([^)]*)\)").unwrap());
static CLIP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\\(i?clip)\s*\(([^)]*)\)").unwrap());
static DYNAMIC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\\(?:(?:move|org|t)\s*\(|r)").unwrap());
static GEOMETRY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\\(fscx|fscy|frz|frx|fry|fr|fax|fay)([^\\}]*)").unwrap());

#[derive(Default, serde::Deserialize)]
#[serde(default)]
pub struct DrawingStyle {
    pub scale_x: Option<f64>,
    pub scale_y: Option<f64>,
    pub angle: Option<f64>,
    pub align: Option<i32>,
}

pub fn raster(paths: &[Vec<[f64; 2]>], w: u32, h: u32) -> Result<GrayImage, String> {
    fill(paths, w, h, FillRule::EvenOdd, false)
}

fn fill(
    paths: &[Vec<[f64; 2]>],
    w: u32,
    h: u32,
    rule: FillRule,
    antialias: bool,
) -> Result<GrayImage, String> {
    let mut mask = Mask::new(w, h).ok_or("Invalid mask dimensions.")?;
    let mut builder = PathBuilder::new();
    for path in paths.iter().filter(|p| p.len() >= 3) {
        for (i, &[x, y]) in path.iter().enumerate() {
            if i == 0 {
                builder.move_to(x as f32, y as f32);
            } else {
                builder.line_to(x as f32, y as f32);
            }
        }
        builder.close();
    }
    if let Some(p) = builder.finish() {
        mask.fill_path(&p, rule, antialias, Transform::identity());
        if antialias {
            for v in mask.data_mut() {
                *v = if *v == 0 { 0 } else { 255 };
            }
        }
    }
    GrayImage::from_raw(w, h, mask.data().to_owned()).ok_or("Invalid mask dimensions.".into())
}

pub fn paths(text: &str, level: u32) -> Result<Paths, String> {
    if !(1..=30).contains(&level) {
        return Err("Invalid ASS drawing level.".into());
    }
    let shape = Shape {
        path: text.to_owned(),
        factor: 2f64.powi(level as i32 - 1),
        inverse: false,
    };
    shape.contours()
}

pub(super) fn guide_pixels(paths: Paths, w: u32, h: u32) -> Result<GrayImage, String> {
    fill(&paths, w, h, FillRule::Winding, true)
}

fn numbers(args: &str) -> Result<Vec<f64>, String> {
    args.split(',')
        .map(|s| {
            s.trim()
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
                .ok_or_else(|| "Invalid ASS coordinates.".into())
        })
        .collect()
}

pub fn from_line(text: &str, w: u32, h: u32) -> Result<GrayImage, String> {
    from_style(text, w, h, &DrawingStyle::default())
}

pub fn from_style(text: &str, w: u32, h: u32, style: &DrawingStyle) -> Result<GrayImage, String> {
    let blocks: Vec<_> = BLOCK.find_iter(text).collect();
    let tags = blocks
        .iter()
        .map(|b| b.as_str())
        .collect::<Vec<_>>()
        .join("");
    let clips: Vec<_> = CLIP.captures_iter(&tags).collect();
    if clips.len() > 1 {
        return Err("Use one guide clip per line.".into());
    }
    if let Some(c) = clips.first() {
        let prefix = &tags[..c.get(0).unwrap().start()];
        if prefix
            .rsplit('{')
            .next()
            .unwrap_or("")
            .bytes()
            .fold(0i32, |n, b| n + i32::from(b == b'(') - i32::from(b == b')'))
            > 0
        {
            return Err("Bake the animated clip before using it as a guide.".into());
        }
        let arg = c[2].trim();
        let mut mask = if let Ok(v) = numbers(arg)
            && v.len() == 4
        {
            let [x0, y0, x1, y1] = [v[0], v[1], v[2], v[3]].map(|f| f.round_ties_even() as i64);
            let mut out = GrayImage::new(w, h);
            for y in y0.min(y1).clamp(0, h as i64)..y0.max(y1).clamp(0, h as i64) {
                for x in x0.min(x1).clamp(0, w as i64)..x0.max(x1).clamp(0, w as i64) {
                    out.put_pixel(x as u32, y as u32, Luma([255]));
                }
            }
            out
        } else {
            let (level, drawing) = arg
                .split_once(',')
                .and_then(|(a, b)| Some((a.trim().parse().ok()?, b)))
                .unwrap_or((1, arg));
            guide_pixels(paths(drawing, level)?, w, h)?
        };
        if c[1].eq_ignore_ascii_case("iclip") {
            image::imageops::invert(&mut mask);
        }
        if mask.as_raw().iter().all(|&p| p == 0) {
            return Err("The clip contains no visible guide area.".into());
        }
        return Ok(mask);
    }
    if !DRAW
        .captures_iter(&tags)
        .any(|c| c[1].eq_ignore_ascii_case("p") && c[2].parse::<u32>().is_ok_and(|p| p != 0))
    {
        return Ok(GrayImage::new(w, h));
    }
    if DYNAMIC.is_match(&tags) {
        return Err("Bake movement, rotation and scale before using a drawing guide.".into());
    }
    let positions: Vec<_> = POS.captures_iter(&tags).collect();
    let aligned = DRAW
        .captures_iter(&tags)
        .filter(|c| c[1].eq_ignore_ascii_case("an"))
        .next()
        .and_then(|c| c[2].parse::<i32>().ok())
        .or(style.align)
        == Some(7);
    if positions.len() != 1 || !aligned {
        return Err(r"A drawing guide requires one \pos and \an7.".into());
    }
    let pos = numbers(&positions[0][1])?;
    if pos.len() != 2 {
        return Err("Invalid drawing position.".into());
    }
    let (mut start, mut level, mut baseline) = (0usize, 0u32, 0f64);
    let mut all = Vec::new();
    let defaults = [
        style.scale_x.unwrap_or(100.),
        style.scale_y.unwrap_or(100.),
        style.angle.unwrap_or(0.),
        0.,
        0.,
        0.,
        0.,
    ];
    let mut geometry = defaults;
    let mut segment =
        |s: &str, level: u32, baseline: f64, geometry: [f64; 7]| -> Result<(), String> {
            if level > 0 && !s.trim().is_empty() {
                if geometry != [100., 100., 0., 0., 0., 0., 0.] {
                    return Err(
                        "Bake rotation, shear and scale before using a drawing guide.".into(),
                    );
                }
                for mut p in paths(s, level)? {
                    for xy in &mut p {
                        xy[0] += pos[0];
                        xy[1] += pos[1] + baseline;
                    }
                    all.push(p);
                }
            }
            Ok(())
        };
    for b in blocks {
        segment(&text[start..b.start()], level, baseline, geometry)?;
        for c in GEOMETRY.captures_iter(b.as_str()) {
            let index = match c[1].to_ascii_lowercase().as_str() {
                "fscx" => 0,
                "fscy" => 1,
                "frz" | "fr" => 2,
                "frx" => 3,
                "fry" => 4,
                "fax" => 5,
                _ => 6,
            };
            let value = c[2].trim();
            geometry[index] = if value.is_empty() {
                defaults[index]
            } else {
                value.parse().map_err(|_| "Invalid drawing transform.")?
            };
        }
        for c in DRAW.captures_iter(b.as_str()) {
            match c[1].to_ascii_lowercase().as_str() {
                "p" => level = c[2].parse().map_err(|_| "Invalid drawing level.")?,
                "pbo" => baseline = c[2].parse().map_err(|_| "Invalid drawing baseline.")?,
                _ => {}
            }
        }
        start = b.end();
    }
    segment(&text[start..], level, baseline, geometry)?;
    let mask = guide_pixels(all, w, h)?;
    if mask.as_raw().iter().all(|&p| p == 0) {
        return Err("The drawing contains no visible guide area.".into());
    }
    Ok(mask)
}
