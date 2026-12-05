use hephaestus_frame::SharedFrame;
use serde::Deserialize;
use std::fs::File;
use std::io::Write;

const OFFSETS: [[i32; 2]; 9] = [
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

fn variance(
    frame: &SharedFrame,
    pixels: &[u8],
    center: [f64; 2],
    radius: i32,
    index: usize,
) -> f64 {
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
    let mut count = 0_u64;
    let (mut mean, mut deviation) = (0.0, 0.0);
    for dy in 1 - radius..radius {
        for dx in 1 - radius..radius {
            let value = 4.0 * luminance(dx, dy)
                - luminance(dx, dy - 1)
                - luminance(dx, dy + 1)
                - luminance(dx - 1, dy)
                - luminance(dx + 1, dy);
            count += 1;
            let delta = value - mean;
            mean += delta / count as f64;
            deviation += delta * (value - mean);
        }
    }
    deviation / count as f64
}

fn trimmed_mean(mut scores: [f64; 5]) -> f64 {
    scores.sort_unstable_by(f64::total_cmp);
    (scores[1] + scores[2] + scores[3]) / 3.0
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
    ) -> Result<Vec<f64>, String> {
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
        let (indices, reference_score) = reference.with_bytes(|pixels| {
            let mut ranking = OFFSETS.map(|_| (0, 0.0));
            for (index, score) in ranking.iter_mut().enumerate() {
                *score = (
                    index,
                    variance(&reference, pixels, self.points[offset], self.radius, index),
                );
            }
            ranking.sort_by(|a, b| b.1.total_cmp(&a.1));
            let chosen: [usize; 5] = std::array::from_fn(|i| ranking[i].0);
            (chosen, trimmed_mean(std::array::from_fn(|i| ranking[i].1)))
        })?;
        let mut values = Vec::with_capacity(count);
        for (i, &point) in self.points.iter().enumerate() {
            if cancelled() {
                return Err("Measurement cancelled.".into());
            }
            if i == offset {
                values.push(reference_score);
                continue;
            }
            let image = frame(pipe, self.first + i as u32)?;
            if image.width != reference.width || image.height != reference.height {
                return Err("Video dimensions changed while sampling.".into());
            }
            values.push(image.with_bytes(|pixels| {
                trimmed_mean(
                    indices.map(|index| variance(&image, pixels, point, self.radius, index)),
                )
            })?);
        }
        Ok(values)
    }
}
