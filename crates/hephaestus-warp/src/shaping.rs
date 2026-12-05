use crate::{
    Point,
    path::{Shape, encode},
};
use hephaestus_ass::{Renderer, drawing_script};
use serde::Deserialize;
use visioncortex::{BinaryImage, PathSimplifyMode, clusters::Cluster};

#[derive(Deserialize)]
pub struct Run {
    family: String,
    size: f64,
    weight: u16,
    italic: bool,
    #[serde(default)]
    underline: bool,
    #[serde(default)]
    strikeout: bool,
    #[serde(default)]
    spacing: f64,
    #[serde(default)]
    encoding: i32,
    #[serde(default)]
    kerning: bool,
}

impl Run {
    pub fn shape(
        &self,
        text: &str,
        extent: Point,
        renderer: &mut Option<(u32, u32, Renderer)>,
    ) -> Result<Shape, String> {
        if !self.size.is_finite()
            || self.size <= 0.
            || !self.spacing.is_finite()
            || self.family.contains(['\r', '\n', '{', '}', '\\'])
            || extent
                .iter()
                .any(|v| !v.is_finite() || *v <= 0. || *v > 131072.)
        {
            return Err("Invalid font or text dimensions.".into());
        }
        let pad = self.size.ceil().clamp(16., 4096.) as u32;
        let [w, h] = extent.map(|v| (v.ceil() as u32 + 2 * pad).next_multiple_of(32));
        let scale = (8_388_608. / (f64::from(w) * f64::from(h)))
            .sqrt()
            .floor()
            .clamp(1., 8.) as u32;
        let (rw, rh) = (w * scale, h * scale);
        if !renderer
            .as_ref()
            .is_some_and(|(x, y, _)| (*x, *y) == (rw, rh))
        {
            *renderer = Some((rw, rh, Renderer::installed(rw, rh)?));
        }
        let line = format!(
            "{{\\an7\\pos({pad},{pad})\\q2\\bord0\\shad0\\fn{}\\fs{}\\b{}\\i{}\\u{}\\s{}\\fsp{}\\fe{}}}{text}",
            self.family,
            self.size,
            self.weight,
            self.italic as u8,
            self.underline as u8,
            self.strikeout as u8,
            self.spacing,
            self.encoding
        );
        let mut script = drawing_script(w, h, [line]);
        if self.kerning {
            script = script.replacen("[Script Info]", "[Script Info]\nKerning: yes", 1);
        }
        let overlay = renderer
            .as_mut()
            .unwrap()
            .2
            .render(&script, 0)?
            .ok_or("The text has no visible outlines.")?;
        let mut mask = BinaryImage::new_w_h(overlay.width as usize, overlay.height as usize);
        for (i, pixel) in overlay.bgra.chunks_exact(4).enumerate() {
            if pixel[3] >= 128 {
                mask.set_pixel_index(i, true);
            }
        }
        let to_point = |x: i32, y: i32| {
            [
                (f64::from(overlay.x) + f64::from(x)) / f64::from(scale) - f64::from(pad),
                (f64::from(overlay.y) + f64::from(y)) / f64::from(scale) - f64::from(pad),
            ]
        };
        let mut contours = Vec::new();
        for cluster in mask.to_clusters(false).clusters {
            for contour in
                Cluster::image_to_paths(&cluster.to_binary_image(), PathSimplifyMode::Polygon)
            {
                contours.push(
                    contour
                        .path
                        .into_iter()
                        .map(|p| to_point(cluster.rect.left + p.x, cluster.rect.top + p.y))
                        .collect(),
                );
            }
        }
        let path = encode(&contours, 8.);
        if path.is_empty() {
            return Err("The text has no vector outlines.".into());
        }
        Ok(Shape {
            path,
            factor: 8.,
            inverse: false,
        })
    }
}
