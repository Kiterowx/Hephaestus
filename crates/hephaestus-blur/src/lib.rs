use serde::Deserialize;
use serde_json::json;
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;

mod sample;
mod track;
mod view;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Continuous,
    Discrete,
}

#[derive(Deserialize)]
struct Curve {
    #[serde(default)]
    variance: Vec<f64>,
    samples: Option<sample::Samples>,
    editor: Option<view::Input>,
    times_ms: Vec<i64>,
    boundaries_ms: Option<Vec<i64>>,
    #[serde(skip)]
    minimum: f64,
    duration_ms: i64,
    max_blur: f64,
    gamma: f64,
    step: f64,
    smooth: usize,
    min_run: usize,
    transition_ms: i64,
    mode: Mode,
}

fn format_value(value: f64) -> String {
    let text = format!("{value:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn continuous(values: &[f64], times: &[i64], output: &mut String) {
    let last = values.len() - 1;
    let mut keep = vec![false; values.len()];
    keep[0] = true;
    keep[last] = true;
    let mut intervals = vec![(0, last)];
    while let Some((left, right)) = intervals.pop() {
        let elapsed = times[right] - times[left];
        let mut error = 0.04;
        let mut split = None;
        for index in left + 1..right {
            let fraction = if elapsed == 0 {
                0.0
            } else {
                (times[index] - times[left]) as f64 / elapsed as f64
            };
            let expected = values[left] + (values[right] - values[left]) * fraction;
            let difference = (values[index] - expected).abs();
            if difference > error {
                error = difference;
                split = Some(index);
            }
        }
        if let Some(index) = split {
            keep[index] = true;
            intervals.extend([(left, index), (index, right)]);
        }
    }
    let mut previous = 0;
    for index in 1..values.len() {
        if !keep[index] {
            continue;
        }
        if (values[index] - values[previous]).abs() >= 0.0001 {
            let start = times[previous];
            let end = times[index].max(start + 1);
            output.push_str(&format!(
                "\\t({start},{end},\\blur{})",
                format_value(values[index])
            ));
        }
        previous = index;
    }
}

fn discrete(values: &mut [f64], times: &[i64], min_run: usize, transition: i64) -> String {
    let mut first = 0;
    while first < values.len() {
        let value = values[first];
        let mut end = first + 1;
        while end < values.len() && values[end] == value {
            end += 1;
        }
        if end - first < min_run
            && first > 0
            && end < values.len()
            && values[first - 1] == values[end]
        {
            let level = values[end];
            values[first..end].fill(level);
        }
        first = end;
    }
    let mut output = format!("\\blur{}", format_value(values[0]));
    for index in 1..values.len() {
        if values[index] != values[index - 1] {
            let start = (times[index] - transition / 2).max(0);
            let end = start + transition.max(1);
            output.push_str(&format!(
                "\\t({start},{end},\\blur{})",
                format_value(values[index])
            ));
        }
    }
    output
}

impl Curve {
    fn curve(&self) -> Result<(String, Vec<f64>), String> {
        let n = self.variance.len();
        if n == 0
            || self.times_ms.len() != n
            || self.boundaries_ms.as_ref().is_some_and(|times| {
                times.len() != n
                    || times.windows(2).any(|p| p[0] > p[1])
                    || times.iter().any(|&t| i32::try_from(t).is_err())
            })
            || self.smooth == 0
            || self.min_run == 0
            || !(1..=i32::MAX as i64).contains(&self.duration_ms)
            || !(0..=i32::MAX as i64).contains(&self.transition_ms)
            || self
                .times_ms
                .iter()
                .any(|&time| i32::try_from(time).is_err())
            || self.times_ms.windows(2).any(|pair| pair[0] > pair[1])
            || self
                .variance
                .iter()
                .any(|&v| !(0.0..=255.0_f64.powi(2) * 16.0).contains(&v))
            || self.max_blur < 0.0
            || self.gamma <= 0.0
            || self.step < 0.0
        {
            return Err("Invalid blur samples, times or settings.".into());
        }
        let left = (self.smooth - 1) / 2;
        let right = self.smooth - 1 - left;
        let mut prefix = Vec::with_capacity(n + 1);
        prefix.push(0.0);
        for &value in &self.variance {
            prefix.push(prefix.last().unwrap() + value);
        }
        let mut values: Vec<f64> = (0..n)
            .map(|index| {
                let start = index.saturating_sub(left);
                let end = (index + 1).saturating_add(right).min(n);
                (prefix[end] - prefix[start]) / (end - start) as f64
            })
            .collect();
        let mut ordered = values.clone();
        ordered.sort_unstable_by(f64::total_cmp);
        let point = (n - 1) as f64 * 0.95;
        let reference = ordered[point.floor() as usize] * (1.0 - point.fract())
            + ordered[point.ceil() as usize] * point.fract();
        let reference = if reference > 0.0 {
            reference
        } else {
            ordered[n - 1]
        };
        if reference <= 0.0 {
            return Err("All sampled frames have zero variance.".into());
        }
        let step = self.step;
        for value in &mut values {
            let depth = self.max_blur
                - (self.max_blur - self.minimum.min(self.max_blur))
                    * (*value / reference).clamp(0.0, 1.0).powf(self.gamma);
            *value = if step > 0.0 {
                ((depth / step + 0.5).floor() * step).clamp(0.0, self.max_blur)
            } else {
                depth
            };
        }
        let tags = match self.mode {
            Mode::Continuous => {
                let times: Vec<_> = self
                    .times_ms
                    .iter()
                    .map(|&t| t.clamp(0, self.duration_ms))
                    .collect();
                let mut output = format!("\\blur{}", format_value(values[0]));
                continuous(&values, &times, &mut output);
                output
            }
            Mode::Discrete => discrete(
                &mut values,
                self.boundaries_ms.as_deref().unwrap_or(&self.times_ms),
                if step == 0. { 1 } else { self.min_run },
                self.transition_ms,
            ),
        };
        Ok((tags, values))
    }
}

fn read_message<T: serde::de::DeserializeOwned>(reader: impl Read) -> Result<T, String> {
    let mut bytes = Vec::new();
    let limit = 16 * 1024 * 1024;
    BufReader::new(reader)
        .take(limit + 1)
        .read_until(b'\n', &mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err("Blur input exceeds 16 MiB.".into());
    }
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

fn response(pipe: &mut File) -> Result<Vec<u8>, String> {
    let mut curve: Curve = read_message(&*pipe)?;
    if let Some(editor) = curve.editor.take() {
        return view::edit(pipe.try_clone().map_err(|e| e.to_string())?, curve, editor)
            .map(|v| v.to_string().into_bytes());
    }
    if let Some(samples) = curve.samples.take() {
        let measured = samples.measure(pipe, curve.times_ms.len(), || false)?;
        curve.variance = measured.scores;
        curve.minimum = measured.minimum;
    }
    Ok(json!({ "transform": curve.curve()?.0 })
        .to_string()
        .into_bytes())
}

pub fn run(args: &[OsString]) -> Result<(), String> {
    match args {
        [flag, pipe] if flag == "--session" => {
            let name = pipe
                .to_str()
                .and_then(|name| name.strip_prefix(r"\\.\pipe\hephaestus-"));
            if !name.is_some_and(|token| {
                token.len() == 32 && token.bytes().all(|b| b.is_ascii_hexdigit())
            }) {
                return Err("Invalid blur session name.".into());
            }
            let mut stream = OpenOptions::new()
                .read(true)
                .write(true)
                .open(pipe)
                .map_err(|e| e.to_string())?;
            match response(&mut stream) {
                Ok(payload) => stream.write_all(&payload).map_err(|e| e.to_string()),
                Err(reason) => {
                    let _ = stream.write_all(reason.as_bytes());
                    Err(reason)
                }
            }
        }
        [input_flag, input, output_flag, output]
            if input_flag == "--request" && output_flag == "--output" =>
        {
            let input = Path::new(input);
            let output = hephaestus_frame::Output::reserve(Path::new(output))?;
            let curve: Curve =
                serde_json::from_reader(File::open(input).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            output.write(
                json!({ "transform": curve.curve()?.0 })
                    .to_string()
                    .as_bytes(),
            )
        }
        _ => Err("Usage: hephaestus blur --request INPUT --output OUTPUT".into()),
    }
}
