use crate::SharedFrame;
use hephaestus_platform::CommandWindow;
use std::{
    io::Read,
    path::PathBuf,
    process::{Child, Command, Stdio},
};

#[derive(serde::Deserialize)]
pub struct VideoFrame {
    path: PathBuf,
    index: u32,
}

pub struct Frames {
    process: Child,
    remaining: u32,
    pixels: Vec<u8>,
}

impl Drop for Frames {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

impl Frames {
    pub fn read(&mut self) -> Result<&[u8], String> {
        if self.remaining == 0 {
            return Err("No more frames in the selected interval.".into());
        }
        let output = self
            .process
            .stdout
            .as_mut()
            .ok_or("Missing FFmpeg output.")?;
        output.read_exact(&mut self.pixels)
            .map_err(|_| "FFmpeg could not read the requested frame. Check the timecodes and video dimensions.")?;
        self.remaining -= 1;
        if self.remaining == 0 {
            if output.read(&mut [0; 1]).map_err(|e| e.to_string())? != 0
                || !self.process.wait().map_err(|e| e.to_string())?.success()
            {
                return Err("Unexpected data at the end of the video interval.".into());
            }
        }
        Ok(&self.pixels)
    }
}

fn command(name: &str) -> Result<Command, String> {
    let file = hephaestus_platform::root()
        .and_then(|r| hephaestus_platform::find_tool(&r, name))
        .ok_or_else(|| format!("{name} is missing. Repair the offline installation."))?;
    let mut cmd = Command::new(file);
    cmd.hidden()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .args(["-v", "error", "-protocol_whitelist", "file,pipe"]);
    Ok(cmd)
}

impl SharedFrame {
    pub fn video_range(&self, first: u32, count: usize) -> Result<Option<Frames>, String> {
        let Some(video) = &self.video else {
            return Ok(None);
        };
        let len = u64::from(self.width) * u64::from(self.height);
        if !self.mapping.is_empty()
            || self.flipped
            || len == 0
            || len > 128 * 1024 * 1024
            || self.pitch != self.width as usize * 4
            || count == 0
            || !video.path.is_absolute()
            || !video.path.is_file()
        {
            return Err("Expected a local video with valid BGRA dimensions.".into());
        }
        let count = u32::try_from(count).map_err(|_| "Too many frames.")?;
        let end = first.checked_add(count).ok_or("Invalid video range.")?;
        let output = command("ffprobe")?
            .args([
                "-select_streams",
                "V",
                "-show_entries",
                "stream=width,height",
                "-of",
                "csv=p=0",
                "-i",
            ])
            .arg(&video.path)
            .output()
            .map_err(|e| format!("FFprobe: {e}"))?;
        if !output.status.success() {
            #[cfg(windows)]
            if output.status.code() == Some(0xc0000135u32 as i32) {
                return Err("FFprobe could not load its DLLs. Repair the offline package or use a path without semicolons.".into());
            }
            return Err(format!(
                "FFprobe could not open this video ({}). Check the file and its access permissions.",
                output.status
            ));
        }
        let size = format!("{},{}", self.width, self.height);
        let info = String::from_utf8_lossy(&output.stdout);
        let mut streams = info.lines().filter(|s| !s.trim().is_empty());
        if streams
            .next()
            .is_none_or(|s| s.trim_end_matches(',') != size)
            || streams.next().is_some()
        {
            return Err("This Aegisub build needs a single video stream matching the editor dimensions. Use a build with frame access for other sources.".into());
        }
        let mut pixels = Vec::new();
        let bytes = len as usize * 4;
        pixels.try_reserve_exact(bytes).map_err(|e| e.to_string())?;
        pixels.resize(bytes, 0);
        let process = command("ffmpeg")?
            .args([
                "-nostdin",
                "-xerror",
                "-noautorotate",
                "-threads",
                "2",
                "-filter_threads",
                "1",
                "-i",
            ])
            .arg(&video.path)
            .args(["-map", "0:V:0", "-an", "-sn", "-dn", "-vf"])
            .arg(format!("trim=start_frame={first}:end_frame={end}"))
            .args([
                "-frames:v",
                &count.to_string(),
                "-fps_mode",
                "passthrough",
                "-pix_fmt",
                "bgra",
                "-threads",
                "1",
                "-f",
                "rawvideo",
                "pipe:1",
            ])
            .spawn()
            .map_err(|e| format!("FFmpeg: {e}"))?;
        Ok(Some(Frames {
            process,
            remaining: count,
            pixels,
        }))
    }

    pub fn with_bytes<T>(&self, read: impl FnOnce(&[u8]) -> T) -> Result<T, String> {
        if let Some(video) = &self.video
            && let Some(mut frames) = self.video_range(video.index, 1)?
        {
            return Ok(read(frames.read()?));
        }
        self.mapped_bytes(read)
    }
}
