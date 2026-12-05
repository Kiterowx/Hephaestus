use super::tracker::{self, Image};
use std::{
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

fn media_command(name: &str) -> Command {
    let path = std::env::current_exe()
        .ok()
        .and_then(|p| {
            Some(
                p.parent()?
                    .parent()?
                    .join("tools/bin")
                    .join(format!("{name}.exe")),
            )
        })
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from(name));
    let mut command = Command::new(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command
}

pub(super) struct Video {
    source: PathBuf,
    pub size: [u32; 2],
    starts: Vec<f64>,
    cache: Vec<u8>,
    first: usize,
    frame_size: usize,
}

impl Video {
    pub fn open(path: &Path, first: u32, count: usize) -> Result<Self, String> {
        let mut child = media_command("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_frames",
                "-show_entries",
                "frame=best_effort_timestamp_time,width,height",
                "-of",
                "compact=p=0:nk=0",
            ])
            .arg(path)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("FFprobe: {e}"))?;
        let mut previous = None;
        let mut starts = Vec::with_capacity(count);
        let mut size = None;
        let scan = (|| {
            let mut index = 0;
            for line in BufReader::new(child.stdout.take().unwrap()).lines() {
                let line = line.map_err(|e| e.to_string())?;
                let mut pts = None;
                let (mut width, mut height) = (None, None);
                for field in line.split('|') {
                    if let Some(v) = field.strip_prefix("best_effort_timestamp_time=") {
                        pts = v.parse::<f64>().ok();
                    } else if let Some(v) = field.strip_prefix("width=") {
                        width = v.parse::<u32>().ok();
                    } else if let Some(v) = field.strip_prefix("height=") {
                        height = v.parse::<u32>().ok();
                    }
                }
                let (Some(w), Some(h)) = (width, height) else {
                    continue;
                };
                let pts = pts
                    .filter(|p| p.is_finite())
                    .ok_or("A frame timestamp is missing.")?;
                if index >= first {
                    if previous.is_some_and(|p| p >= pts) {
                        return Err("The video has duplicate or out-of-order timestamps.".into());
                    }
                    if size.replace([w, h]).is_some_and(|s| s != [w, h]) {
                        return Err(
                            "The video dimensions changed during tracking.".into(),
                        );
                    }
                    starts.push(previous.map_or(pts, |p| 0.5 * (p + pts)));
                    if starts.len() == count {
                        break;
                    }
                }
                previous = Some(pts);
                index += 1;
            }
            if starts.len() != count {
                return Err("The interval exceeds the video duration.".into());
            }
            Ok::<_, String>(())
        })();
        let _ = child.kill();
        let _ = child.wait();
        scan?;
        let size = size.unwrap();
        let frame_size = size[0] as usize * size[1] as usize;
        if size.into_iter().min().unwrap() < 20 || frame_size > 128 * 1024 * 1024 {
            return Err("These video dimensions do not support tracking.".into());
        }
        Ok(Self {
            source: path.to_path_buf(),
            size,
            starts,
            cache: Vec::new(),
            first: 0,
            frame_size,
        })
    }

    fn decode(
        &self,
        first: usize,
        count: usize,
        format: &str,
        channels: usize,
    ) -> Result<Vec<u8>, String> {
        let out = media_command("ffmpeg")
            .args(["-nostdin", "-v", "error", "-seek_timestamp", "1", "-ss"])
            .arg(format!("{:.9}", self.starts[first]))
            .args(["-noautorotate", "-i"])
            .arg(&self.source)
            .args(["-map", "0:v:0", "-an", "-sn", "-dn", "-frames:v"])
            .arg(count.to_string())
            .args([
                "-fps_mode",
                "passthrough",
                "-pix_fmt",
                format,
                "-f",
                "rawvideo",
                "pipe:1",
            ])
            .output()
            .map_err(|e| format!("FFmpeg: {e}"))?;
        if !out.status.success() || out.stdout.len() != count * self.frame_size * channels {
            return Err(format!(
                "FFmpeg could not read the frames: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(out.stdout)
    }

    pub fn image(&self, index: usize) -> Result<std::sync::Arc<gpui::RenderImage>, String> {
        let bgra = self.decode(index, 1, "bgra", 4)?;
        hephaestus_frame::image_from_bgra(self.size[0], self.size[1], bgra)
    }

    pub fn levels(&mut self, index: usize) -> Result<Vec<Image>, String> {
        let length = self.cache.len() / self.frame_size;
        if !(self.first..self.first + length).contains(&index) {
            let block = (24 * 1024 * 1024 / self.frame_size).clamp(1, 24);
            let first = index / block * block;
            let count = block.min(self.starts.len() - first);
            let data = self.decode(first, count, "gray", 1)?;
            self.first = first;
            self.cache = data;
        }
        let start = (index - self.first) * self.frame_size;
        Ok(tracker::gray_pyramid(
            self.size[0] as usize,
            self.size[1] as usize,
            self.cache[start..start + self.frame_size].to_vec(),
        ))
    }
}
