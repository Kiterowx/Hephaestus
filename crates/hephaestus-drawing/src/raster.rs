use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, RgbaImage};
use std::{fs::File, io::BufReader, path::Path};

fn single(mut frames: image::Frames<'_>) -> Result<RgbaImage, String> {
    let first = frames
        .next()
        .ok_or("The image contains no frames.")?
        .map_err(|e| e.to_string())?;
    if frames
        .next()
        .transpose()
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Err("Export one still image per frame before converting an animation.".into());
    }
    Ok(first.into_buffer())
}

pub(super) fn open(path: &Path, max_pixels: u64) -> Result<RgbaImage, String> {
    let read = || {
        image::ImageReader::open(path)
            .map_err(|e| e.to_string())?
            .with_guessed_format()
            .map_err(|e| e.to_string())
    };
    let stream = || {
        File::open(path)
            .map(BufReader::new)
            .map_err(|e| e.to_string())
    };
    let reader = read()?;
    let format = reader.format();
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > max_pixels {
        return Err(format!(
            "Image dimensions {w} × {h} exceed the {max_pixels}-pixel limit."
        ));
    }
    match format {
        Some(ImageFormat::Gif) => {
            return single(
                image::codecs::gif::GifDecoder::new(stream()?)
                    .map_err(|e| e.to_string())?
                    .into_frames(),
            );
        }
        Some(ImageFormat::Png) => {
            let png = image::codecs::png::PngDecoder::new(stream()?).map_err(|e| e.to_string())?;
            if png.is_apng().map_err(|e| e.to_string())? {
                return single(png.apng().map_err(|e| e.to_string())?.into_frames());
            }
        }
        Some(ImageFormat::WebP) => {
            let webp =
                image::codecs::webp::WebPDecoder::new(stream()?).map_err(|e| e.to_string())?;
            if webp.has_animation() {
                return single(webp.into_frames());
            }
        }
        Some(ImageFormat::Tiff)
            if tiff::decoder::Decoder::new(stream()?)
                .map_err(|e| e.to_string())?
                .more_images() =>
        {
            return Err("Export one still image per TIFF page.".into());
        }
        _ => {}
    }
    let orientation = decoder.orientation().map_err(|e| e.to_string())?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    image.apply_orientation(orientation);
    Ok(image.into_rgba8())
}
