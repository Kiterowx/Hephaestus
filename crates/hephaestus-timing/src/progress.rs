use crate::monitor::{self, Event};
use std::{
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    process::{Command, Stdio},
    sync::mpsc::Sender,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Progress {
    writer: Option<Box<dyn Write>>,
    channel: Option<Sender<Event>>,
    percent: u8,
    label: String,
    window: (u8, u8),
    last_media: Option<Instant>,
}

impl Progress {
    pub fn new(writer: impl Write + 'static) -> Self {
        Self {
            writer: Some(Box::new(writer)),
            ..Self::default()
        }
    }

    pub fn channel(sender: Sender<Event>) -> Self {
        Self {
            channel: Some(sender),
            ..Self::default()
        }
    }

    pub fn enabled(&self) -> bool {
        self.writer.is_some() || self.channel.is_some()
    }

    pub fn update(&mut self, percent: u8, label: &str) {
        if !self.enabled() {
            return;
        }
        let percent = percent.max(self.percent);
        if percent == self.percent && self.label == label {
            return;
        }
        if let Some(out) = &mut self.writer
            && writeln!(out, "{percent}\t{label}")
                .and_then(|_| out.flush())
                .is_err()
        {
            self.writer = None;
        }
        if let Some(channel) = &self.channel
            && channel.send(Event::Progress(percent, label.to_owned())).is_err()
        {
            self.channel = None;
        }
        self.percent = percent;
        self.label = label.to_owned();
    }

    pub fn complete(&mut self) {
        if !self.label.is_empty() {
            self.update(100, "Completed");
        }
    }

    pub fn stage(&mut self, start: u8, end: u8, label: &str) -> Result<(), String> {
        if monitor::cancelled() {
            return Err("Cancelled.".into());
        }
        self.window = (start, end.max(start));
        self.update(start, label);
        Ok(())
    }

    pub fn window(&self) -> (u8, u8) {
        self.window
    }

    fn at(&self, done: f64) -> u8 {
        let (start, end) = self.window;
        (start + (f64::from(end - start) * done.clamp(0., 1.)) as u8)
            .min(end.saturating_sub(1).max(start))
    }

    pub fn fraction(&mut self, done: f64, label: &str) {
        self.update(self.at(done), label);
    }

    pub fn media(&mut self, label: &str, us: u64, duration: Option<u64>) {
        if !self.enabled() {
            return;
        }
        let percent = self.at(duration.filter(|&total| total != 0).map_or(0., |total| {
            us.min(total) as f64 / total as f64
        }));
        if percent == self.percent
            && self.label.starts_with(label)
            && self
                .last_media
                .is_some_and(|t| t.elapsed() < Duration::from_millis(250))
        {
            return;
        }
        self.last_media = Some(Instant::now());
        self.update(percent, &format!("{label} ({} s)", us / 1_000_000));
    }

    pub fn samples(&mut self, label: &str, done: usize, total: usize) {
        if done % 16000 == 0 || done == total {
            self.media(
                label,
                done as u64 * 1_000_000 / 16_000,
                Some(total as u64 * 1_000_000 / 16_000),
            );
        }
    }
}

pub(super) fn ffmpeg_stderr(
    stream: impl Read,
    mut on_time: impl FnMut(u64),
) -> std::io::Result<String> {
    let mut diagnostics = Vec::new();
    for bytes in BufReader::new(stream).split(b'\n') {
        let bytes = bytes?;
        let line = String::from_utf8_lossy(&bytes);
        if let Some((key, value)) = line.trim_end().split_once('=') {
            if key == "out_time_us"
                && let Ok(us) = value.parse()
            {
                on_time(us);
            }
            if key
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
            {
                continue;
            }
        }
        diagnostics.extend_from_slice(&bytes);
        diagnostics.push(b'\n');
        if diagnostics.len() > 16384 {
            diagnostics.drain(..diagnostics.len() - 16384);
        }
    }
    Ok(String::from_utf8_lossy(&diagnostics).trim().to_owned())
}

pub(super) fn run_child(
    cmd: &mut Command,
    name: &str,
    mut line: impl FnMut(&str),
) -> Result<(), String> {
    let mut errors = crate::audio_cache()
        .and_then(tempfile::tempfile_in)
        .map_err(|e| e.to_string())?;
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(errors.try_clone().map_err(|e| e.to_string())?)
        .spawn()
        .map_err(|e| format!("{name}: {e}"))?;
    let _tracking = monitor::track(&child);
    let stream = BufReader::new(child.stdout.take().unwrap());
    let read = stream.split(b'\n').try_for_each(|bytes| {
        line(String::from_utf8_lossy(&bytes?).trim_end());
        Ok::<(), std::io::Error>(())
    });
    if read.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    read.map_err(|e| e.to_string())?;
    if status.success() {
        return Ok(());
    }
    let length = errors.metadata().map_err(|e| e.to_string())?.len();
    errors
        .seek(SeekFrom::Start(length.saturating_sub(16384)))
        .map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    errors.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let message = String::from_utf8_lossy(&bytes);
    if message.trim().is_empty() {
        Err(format!("{name} stopped with {status}."))
    } else {
        Err(format!("{name}: {}", message.trim()))
    }
}
