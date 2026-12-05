use crate::SharedFrame;
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use std::sync::Arc;

impl SharedFrame {
    pub fn render_image(&self) -> Result<Arc<RenderImage>, String> {
        let row = self.width as usize * 4;
        let mut bgra = self.with_bytes(|pixels| {
            let mut bgra = Vec::with_capacity(row * self.height as usize);
            for y in 0..self.height as usize {
                let source_y = if self.flipped {
                    self.height as usize - 1 - y
                } else {
                    y
                };
                let start = source_y * self.pitch;
                bgra.extend_from_slice(&pixels[start..start + row]);
            }
            bgra
        })?;
        for pixel in bgra.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
        image_from_bgra(self.width, self.height, bgra)
    }
}

pub fn image_from_bgra(width: u32, height: u32, bgra: Vec<u8>) -> Result<Arc<RenderImage>, String> {
    let image = RgbaImage::from_raw(width, height, bgra).ok_or("Invalid BGRA image.")?;
    Ok(Arc::new(RenderImage::new([Frame::new(image)])))
}
