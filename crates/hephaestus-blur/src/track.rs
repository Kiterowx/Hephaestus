use hephaestus_frame::geometry::{Point, Projection, Quad};
use serde_json::Value;

pub struct Track(Vec<Quad>);

fn number(text: &str) -> Result<f64, String> {
    text.parse::<f64>()
        .ok()
        .filter(|x| x.is_finite())
        .ok_or_else(|| "Invalid After Effects coordinate.".into())
}

impl Track {
    pub fn parse(
        data: &str,
        times: &[[f64; 2]],
        first: u32,
        dims: [u32; 2],
    ) -> Result<Self, String> {
        let n = times.len();
        let data = data.trim_start_matches('\u{feff}').trim();
        let record = data
            .starts_with('{')
            .then(|| serde_json::from_str::<Value>(data))
            .transpose()
            .map_err(|e| e.to_string())?;
        let (text, start) = if let Some(v) = &record {
            let origin = v["start_frame"]
                .as_u64()
                .ok_or("Missing track start frame.")?;
            let start = u64::from(first)
                .checked_sub(origin)
                .ok_or("The selection starts before the track.")?;
            (
                v["ae"].as_str().ok_or("Missing After Effects data.")?,
                start as usize,
            )
        } else {
            (data, 0)
        };
        let mut size = dims.map(f64::from);
        // Position, scale, rotation and the four corners in clockwise order.
        let mut rows: [Vec<(i64, Point)>; 7] = std::array::from_fn(|_| Vec::new());
        let mut section: Option<usize> = None;
        for line in text.lines() {
            let parts: Vec<_> = line.split_whitespace().collect();
            section = match parts.as_slice() {
                [] | ["Frame", ..] => continue,
                ["Source", axis @ ("Width" | "Height"), value] => {
                    let v = number(value)?;
                    if v <= 0. {
                        return Err("Invalid After Effects source dimensions.".into());
                    }
                    size[usize::from(*axis == "Height")] = v;
                    None
                }
                ["Position"] | ["Transform", "Position"] => Some(0),
                ["Scale"] | ["Transform", "Scale"] => Some(1),
                ["Rotation"] | ["Transform", "Rotation"] => Some(2),
                [.., "Pin", "Upper", "Left"] => Some(3),
                [.., "Pin", "Upper", "Right"] => Some(4),
                [.., "Pin", "Lower", "Right"] => Some(5),
                [.., "Pin", "Lower", "Left"] => Some(6),
                [frame, x, rest @ ..] => {
                    let (Some(k), Ok(i)) = (section, frame.parse::<i64>()) else {
                        section = None;
                        continue;
                    };
                    if rows[k]
                        .last()
                        .is_some_and(|(prev, _)| prev.checked_add(1) != Some(i))
                    {
                        return Err("The track skips or repeats frames.".into());
                    }
                    let y = if k == 2 {
                        0.
                    } else {
                        number(rest.first().ok_or("Missing Y coordinate.")?)?
                    };
                    rows[k].push((i, [number(x)?, y]));
                    continue;
                }
                _ => None,
            };
        }
        let planar = rows[3..].iter().any(|r| !r.is_empty());
        let main = &rows[if planar { 3 } else { 0 }];
        if n == 0 || main.len() < start + n || (record.is_none() && main.len() != n) {
            return Err("The track must cover the selected frame range.".into());
        }
        if let Some(v) = &record {
            let count = main.len() as u64;
            if v["count"].as_u64() != Some(count)
                || !v["reference"].as_u64().is_some_and(|frame| frame < count)
            {
                return Err("Invalid motion track length or reference frame.".into());
            }
            let stamps: Vec<f64> = serde_json::from_value(v["pts_ms"].clone())
                .map_err(|_| "Invalid motion track times.")?;
            if stamps.len() != main.len()
                || stamps.windows(2).any(|p| p[0] >= p[1])
                || !(0..2).any(|clock| {
                    times
                        .iter()
                        .enumerate()
                        .all(|(i, pair)| (stamps[start + i] - pair[clock]).abs() <= 1.)
                })
            {
                return Err("The track's frame times do not match the open video.".into());
            }
        }
        for (i, row) in rows.iter().enumerate() {
            if planar && i < 3 || !planar && i > 0 && row.is_empty() {
                continue;
            }
            if row.len() != main.len() || row[0].0 != main[0].0 {
                return Err("The track channels cover different frame ranges.".into());
            }
        }
        let mut quads = Vec::with_capacity(n);
        for i in start..start + n {
            let quad: Quad = if planar {
                std::array::from_fn(|j| rows[j + 3][i].1)
            } else {
                let [x, y] = rows[0][i].1;
                let [w, h] = rows[1].get(i).map_or([100.; 2], |r| r.1);
                let (s, c) = rows[2].get(i).map_or(0., |r| r.1[0]).to_radians().sin_cos();
                [
                    [x, y],
                    [x + w * c, y + w * s],
                    [x + w * c - h * s, y + w * s + h * c],
                    [x - h * s, y + h * c],
                ]
            };
            quads.push(quad.map(|p| std::array::from_fn(|k| p[k] * f64::from(dims[k]) / size[k])));
        }
        Ok(Self(quads))
    }

    pub fn follow(&self, index: usize, point: Point) -> Result<Vec<Point>, String> {
        self.0
            .iter()
            .map(|&q| Projection::new(self.0[index], q)?.point(point))
            .collect()
    }
}
