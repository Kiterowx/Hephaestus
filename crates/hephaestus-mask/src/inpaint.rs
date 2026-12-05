use crate::{Models, Progress, resize};
use image::{GrayImage, Luma, Rgb, RgbImage};

fn reflect(v: i32, n: u32) -> u32 {
    if n <= 1 {
        return 0;
    }
    let period = 2 * (n as i32 - 1);
    let x = v.rem_euclid(period);
    x.min(period - x) as u32
}

fn cubic(x: f32) -> f32 {
    let t = x.abs();
    if t <= 1. {
        ((1.25 * t - 2.25) * t) * t + 1.
    } else if t < 2. {
        ((-0.75 * t + 3.75) * t - 6.) * t + 3.
    } else {
        0.
    }
}

fn tile(models: &mut Models, img: &RgbImage, mask: &GrayImage) -> Result<RgbImage, String> {
    let (w, h) = img.dimensions();
    let side = w.max(h);
    let square = RgbImage::from_fn(side, side, |x, y| {
        *img.get_pixel(reflect(x as i32, w), reflect(y as i32, h))
    });
    let scaled = resize(&square, 512, 512);
    let mut bgr = vec![0.; 3 * 512 * 512];
    let mut m = vec![0.; 512 * 512];
    for (x, y, p) in scaled.enumerate_pixels() {
        let i = (y * 512 + x) as usize;
        for ch in 0..3 {
            bgr[(2 - ch) * 512 * 512 + i] = p[ch] as f32 / 255.;
        }
        let sx = x * side / 512;
        let sy = y * side / 512;
        if sx < w && sy < h && mask.get_pixel(sx, sy)[0] != 0 {
            m[i] = 1.;
        }
    }
    let data = models.lama_tile(bgr, m)?;
    Ok(RgbImage::from_fn(w, h, |x, y| {
        let ux = (x as f32 + 0.5) * 512. / side as f32 - 0.5;
        let uy = (y as f32 + 0.5) * 512. / side as f32 - 0.5;
        let mut out = [0.; 3];
        for py in (uy.floor() as i32 - 1)..=(uy.floor() as i32 + 2) {
            for px in (ux.floor() as i32 - 1)..=(ux.floor() as i32 + 2) {
                let coeff = cubic(ux - px as f32) * cubic(uy - py as f32);
                let i = (py.clamp(0, 511) * 512 + px.clamp(0, 511)) as usize;
                for ch in 0..3 {
                    out[ch] += coeff * data[(2 - ch) * 512 * 512 + i] as f32;
                }
            }
        }
        Rgb(out.map(|v| v.round_ties_even().clamp(0., 255.) as u8))
    }))
}

pub fn restore(
    models: &mut Models,
    image: &RgbImage,
    mask: &GrayImage,
) -> Result<RgbImage, String> {
    restore_with(models, image, mask, &Progress::default())
}

pub(crate) fn restore_with(
    models: &mut Models,
    image: &RgbImage,
    mask: &GrayImage,
    progress: &Progress,
) -> Result<RgbImage, String> {
    if mask.dimensions() != image.dimensions() {
        return Err("Mask and image dimensions differ.".into());
    }
    let (w, h) = image.dimensions();
    let mut xs = w;
    let mut ys = h;
    let mut xe = 0;
    let mut ye = 0;
    for (x, y, p) in mask.enumerate_pixels() {
        if p[0] != 0 {
            xs = xs.min(x);
            ys = ys.min(y);
            xe = xe.max(x + 1);
            ye = ye.max(y + 1);
        }
    }
    if xs == w {
        return Ok(image.clone());
    }
    let pad = (((xe - xs).max(ye - ys) as f32 * 0.35).round_ties_even() as u32).clamp(48, 192);
    let left = xs.saturating_sub(pad);
    let top = ys.saturating_sub(pad);
    let cw = (xe + pad).min(w) - left;
    let ch = (ye + pad).min(h) - top;
    let src = image::imageops::crop_imm(image, left, top, cw, ch).to_image();
    let raw = image::imageops::crop_imm(mask, left, top, cw, ch).to_image();
    let dilated = GrayImage::from_fn(cw, ch, |x, y| {
        for ky in -2i32..=2 {
            let dx = if ky.abs() == 2 { 0 } else { 2 };
            for kx in -dx..=dx {
                let xx = x as i32 + kx;
                let yy = y as i32 + ky;
                if (0..cw as i32).contains(&xx)
                    && (0..ch as i32).contains(&yy)
                    && raw.get_pixel(xx as u32, yy as u32)[0] != 0
                {
                    return Luma([255]);
                }
            }
        }
        Luma([0])
    });
    let long = cw.max(ch);
    let short = cw.min(ch);
    let horizontal = cw >= ch;
    let size = if long > 640 && long as f64 / short as f64 >= 1.65 {
        long.min(short.max(512))
    } else {
        long
    };
    let overlap = (size / 4).clamp(48, 128);
    let step = size.saturating_sub(overlap).max(64);
    let mut starts: Vec<_> = (0..long - size).step_by(step as usize).collect();
    starts.push(long - size);
    let mut accum = vec![[0.; 4]; (cw * ch) as usize];
    progress.stage("Loading inpainting model", 0, true)?;
    models.check(false)?;
    progress.stage("Inpainting tiles", starts.len() as u64, true)?;
    for (index, &start) in starts.iter().enumerate() {
        let (x0, y0, tw, th) = if horizontal {
            (start, 0, size, ch)
        } else {
            (0, start, cw, size)
        };
        let region = image::imageops::crop_imm(&src, x0, y0, tw, th).to_image();
        let m = image::imageops::crop_imm(&dilated, x0, y0, tw, th).to_image();
        let fill = if m.as_raw().iter().any(|p| *p != 0) {
            tile(models, &region, &m)?
        } else {
            region
        };
        let ramp = overlap.min(size / 2);
        for (x, y, p) in fill.enumerate_pixels() {
            let k = if horizontal { x } else { y };
            let mut alpha = 1f32;
            if index > 0 && k < ramp && ramp > 1 {
                alpha = 0.05 + 0.95 * k as f32 / (ramp - 1) as f32;
            }
            if index + 1 < starts.len() && size - 1 - k < ramp && ramp > 1 {
                alpha = alpha.min(0.05 + 0.95 * (size - 1 - k) as f32 / (ramp - 1) as f32);
            }
            let pixel = &mut accum[((y + y0) * cw + x + x0) as usize];
            for ch in 0..3 {
                pixel[ch] += p[ch] as f32 * alpha;
            }
            pixel[3] += alpha;
        }
        progress.step(index as u64 + 1)?;
    }
    progress.stage("Blending inpainted area", u64::from(ch), false)?;
    let mut dest = image.clone();
    let mut weights = [0f32; 5];
    for (i, v) in weights.iter_mut().enumerate() {
        *v = (-((i as f32 - 2.).powi(2)) / (2. * 1.1 * 1.1)).exp();
    }
    let sum = weights.iter().sum::<f32>();
    for v in &mut weights {
        *v /= sum;
    }
    for y in 0..ch {
        progress.step(u64::from(y))?;
        for x in 0..cw {
            let mut a = 1.;
            if raw.get_pixel(x, y)[0] == 0 {
                a = 0.;
                for iy in 0..5 {
                    for ix in 0..5 {
                        let yy = reflect(y as i32 + iy as i32 - 2, ch);
                        let xx = reflect(x as i32 + ix as i32 - 2, cw);
                        if dilated.get_pixel(xx, yy)[0] != 0 {
                            a += weights[ix] * weights[iy];
                        }
                    }
                }
            }
            if a <= 0. {
                continue;
            }
            let values = accum[(y * cw + x) as usize];
            let p = dest.get_pixel_mut(left + x, top + y);
            for ch in 0..3 {
                let color = (values[ch] / values[3]) as u8;
                p[ch] = (p[ch] as f32 * (1. - a) + color as f32 * a)
                    .round_ties_even()
                    .clamp(0., 255.) as u8;
            }
        }
    }
    Ok(dest)
}
