use super::{Request, ResultLines, Source};
use base64::{Engine, engine::general_purpose::STANDARD};
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use std::{
    io::Write as _,
    process::{Command, Stdio},
    sync::Arc,
};

fn image(mut img: RgbaImage) -> Arc<RenderImage> {
    for p in img.pixels_mut() {
        p.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![Frame::new(img)]))
}

fn preview_size(w: u32, h: u32) -> (u32, u32) {
    let factor = (512.0 / f64::from(w)).min(350.0 / f64::from(h)).min(1.0);
    (
        (f64::from(w) * factor).round().max(1.) as u32,
        (f64::from(h) * factor).round().max(1.) as u32,
    )
}

pub(super) fn original(source: &Source) -> Arc<RenderImage> {
    raster(&source.image)
}

pub(super) fn large(result: &ResultLines) -> bool {
    let (w, h) = preview_size(result.width, result.height);
    result.nodes > 120_000
        || result.bytes > 3_000_000
        || result.lines.len() as u64 * u64::from(w) * u64::from(h) > 48_000_000
}

pub(super) fn raster(source: &RgbaImage) -> Arc<RenderImage> {
    let (w, h) = preview_size(source.width(), source.height());
    let mut view = super::palette::resize(source, w, h);
    for p in view.pixels_mut() {
        let alpha = u32::from(p[3]);
        for c in &mut p.0[..3] {
            *c = ((u32::from(*c) * alpha + 127) / 255) as u8;
        }
        p[3] = 255;
    }
    image(view)
}

pub(super) fn rendered(
    request: &Request,
    result: &ResultLines,
) -> Result<Arc<RenderImage>, String> {
    if large(result) {
        return result
            .proxy
            .clone()
            .ok_or_else(|| "Too complex to preview. Reduce size.".into());
    }
    let (w, h) = (result.width, result.height);
    let (pw, ph) = preview_size(w, h);
    let (x, y) = request.position();
    let [dx, dy] = result.offset;
    let position = format!(r"\pos({},{})", x + f64::from(dx), y + f64::from(dy));
    let preview_position = match request.style_color {
        Some(color) => format!(r"\pos({dx},{dy})\1c&H{:06X}&", color & 0xffffff),
        None => format!(r"\pos({dx},{dy})"),
    };
    let ass = hephaestus_ass::drawing_script(
        w,
        h,
        result
            .lines
            .iter()
            .map(|line| line.replacen(&position, &preview_position, 1)),
    );
    if let Ok(mut renderer) = hephaestus_ass::Renderer::installed(pw, ph) {
        let mut view = RgbaImage::from_pixel(pw, ph, image::Rgba([0, 0, 0, 255]));
        if let Some(layer) = renderer.render(&ass, 0)? {
            for (i, pixel) in layer.bgra.chunks_exact(4).enumerate() {
                let x = layer.x + i as u32 % layer.width;
                let y = layer.y + i as u32 / layer.width;
                let blend = |c: u8| ((u32::from(c) * u32::from(pixel[3]) + 127) / 255) as u8;
                view.put_pixel(
                    x,
                    y,
                    image::Rgba([blend(pixel[2]), blend(pixel[1]), blend(pixel[0]), 255]),
                );
            }
        }
        return Ok(image(view));
    }
    let filter = format!(
        r"subtitles=filename='data\:application/x-ass;base64,{}',scale={pw}:{ph}",
        STANDARD.encode(ass)
    );
    let executable = request
        .ffmpeg
        .as_deref()
        .unwrap_or_else(|| std::path::Path::new("ffmpeg"));
    let mut command = Command::new(executable);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            &format!("color=c=black:s={pw}x{ph}:r=1,format=bgra"),
            "-/filter:v",
            "pipe:0",
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ASS preview: {e}"))?;
    let input = child.stdin.take().unwrap().write_all(filter.as_bytes());
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    input.map_err(|e| e.to_string())?;
    let data = RgbaImage::from_raw(pw, ph, output.stdout).ok_or("Incomplete libass preview.")?;
    Ok(image(data))
}
