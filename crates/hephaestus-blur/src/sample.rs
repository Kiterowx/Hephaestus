use hephaestus_frame::SharedFrame;
use serde::Deserialize;
use std::fs::File;
use std::io::Write;

pub(super) const OFFSETS: [[i32; 2]; 9] = [
    [0, 0],
    [1, 0],
    [-1, 0],
    [0, 1],
    [0, -1],
    [1, 1],
    [-1, 1],
    [1, -1],
    [-1, -1],
];

#[derive(Clone, Deserialize)]
pub struct Samples {
    pub first: u32,
    pub reference: u32,
    pub points: Vec<[f64; 2]>,
    pub radius: i32,
}

#[derive(Default, Clone, Copy)]
struct Patch {
    contrast: f64,
    gradient: f64,
    curvature: f64,
}

fn patch(frame: &SharedFrame, pixels: &[u8], center: [f64; 2], radius: i32, index: usize) -> Patch {
    let spread = (f64::from(radius) * 1.15).max(2.0);
    let [x, y] = std::array::from_fn(|axis| {
        (center[axis] + spread * f64::from(OFFSETS[index][axis]) + 0.5).floor()
    });
    let luminance = |dx: i32, dy: i32| {
        let x = (x + f64::from(dx)).clamp(0.0, f64::from(frame.width - 1)) as usize;
        let y = (y + f64::from(dy)).clamp(0.0, f64::from(frame.height - 1)) as usize;
        let row = if frame.flipped {
            frame.height as usize - 1 - y
        } else {
            y
        };
        let offset = row * frame.pitch + x * 4;
        0.299 * f64::from(pixels[offset + 2])
            + 0.587 * f64::from(pixels[offset + 1])
            + 0.114 * f64::from(pixels[offset])
    };
    let mut count = 0.;
    let mut sum = 0.;
    let mut result = Patch::default();
    let stride = (radius as usize).div_ceil(128);
    for dy in (1 - radius..radius).step_by(stride) {
        for dx in (1 - radius..radius).step_by(stride) {
            let c = luminance(dx, dy);
            let l = luminance(dx - 1, dy);
            let r = luminance(dx + 1, dy);
            let u = luminance(dx, dy - 1);
            let d = luminance(dx, dy + 1);
            sum += c;
            count += 1.;
            result.contrast += c * c;
            result.gradient += (l - r).powi(2) + (u - d).powi(2);
            result.curvature += (l + r - 2. * c).powi(2) + (u + d - 2. * c).powi(2);
        }
    }
    result.contrast = (result.contrast - sum * sum / count).max(0.);
    result
}

pub struct Measurement {
    pub scores: Vec<f64>,
    pub minimum: f64,
    pub patches: Vec<usize>,
}

pub fn frame(pipe: &mut File, index: u32) -> Result<SharedFrame, String> {
    writeln!(pipe, "@frame {index}").map_err(|e| e.to_string())?;
    super::read_message(pipe)
}

impl Samples {
    pub fn measure(
        &self,
        pipe: &mut File,
        count: usize,
        cancelled: impl Fn() -> bool,
    ) -> Result<Measurement, String> {
        let offset = self
            .reference
            .checked_sub(self.first)
            .ok_or("Invalid reference frame.")? as usize;
        if self.points.len() != count
            || offset >= count
            || self.radius < 2
            || self
                .first
                .checked_add(u32::try_from(count).map_err(|_| "Too many frames.")?)
                .is_none()
        {
            return Err("Invalid sampling interval or patch radius.".into());
        }
        if cancelled() {
            return Err("Measurement cancelled.".into());
        }
        let reference = frame(pipe, self.reference)?;
        if self.radius as u32 > reference.width.max(reference.height).max(2) {
            return Err("The patch radius exceeds the frame dimensions.".into());
        }
        let patches = reference.with_bytes(|pixels| {
            let mut ranking = OFFSETS.map(|_| (0, 0.0));
            for (index, item) in ranking.iter_mut().enumerate() {
                let stats = patch(&reference, pixels, self.points[offset], self.radius, index);
                *item = (index, stats.contrast);
            }
            ranking.sort_by(|a, b| b.1.total_cmp(&a.1));
            let threshold = ranking[0].1 * 0.15;
            ranking
                .iter()
                .take(5)
                .filter(|p| p.1 >= threshold)
                .map(|p| p.0)
                .collect::<Vec<_>>()
        })?;
        let mut scores = Vec::with_capacity(count);
        let mut widths = Vec::with_capacity(count);
        let mut stream = reference.video_range(self.first, count)?;
        let mapped = stream.is_none();
        for position in 0..count {
            let i = if mapped && position == 0 {
                offset
            } else if mapped && position <= offset {
                position - 1
            } else {
                position
            };
            if cancelled() {
                return Err("Measurement cancelled.".into());
            }
            let image = if !mapped || i == offset {
                &reference
            } else {
                &frame(pipe, self.first + i as u32)?
            };
            if image.width != reference.width || image.height != reference.height {
                return Err("Video dimensions changed while sampling.".into());
            }
            let sample = |pixels: &[u8]| {
                let mut total = Patch::default();
                for &index in &patches {
                    let p = patch(image, pixels, self.points[i], self.radius, index);
                    total.gradient += p.gradient;
                    total.contrast += p.contrast;
                    total.curvature += p.curvature;
                }
                total
            };
            let stats = if let Some(frames) = &mut stream {
                sample(frames.read()?)
            } else {
                image.with_bytes(sample)?
            };
            scores.push(if stats.contrast > 1. {
                stats.gradient / stats.contrast
            } else {
                0.
            });
            if stats.curvature > 1. {
                widths.push(
                    (stats.gradient / (8. * stats.curvature) - 0.25)
                        .max(0.)
                        .sqrt(),
                );
            }
        }
        if mapped {
            scores[..=offset].rotate_left(1);
        }
        widths.sort_unstable_by(f64::total_cmp);
        let minimum = widths.get(widths.len() / 20).copied().unwrap_or(0.);
        Ok(Measurement {
            scores,
            minimum,
            patches,
        })
    }
}
