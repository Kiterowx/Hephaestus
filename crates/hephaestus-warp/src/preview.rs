use super::{Quad, Request, mesh::Grid};
use gpui::RenderImage;
use hephaestus_ass::Renderer;
use serde::Deserialize;
use std::{rc::Rc, sync::Arc};

#[derive(Deserialize)]
pub struct Source {
    pub header: String,
    pub ms: i64,
}

#[derive(Deserialize)]
pub struct Event {
    pub fields: String,
    pub original: String,
    pub before: String,
    pub after: String,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Geometry,
    Original,
    Result,
}

#[derive(Clone)]
pub struct LayerImage {
    pub rect: [f64; 4],
    pub image: Arc<RenderImage>,
}

pub struct Preview {
    pub mode: Mode,
    request: Rc<Request>,
    renderer: Option<Result<Renderer, String>>,
    stamp: Option<(
        Quad,
        Grid,
        Vec<crate::clip::Clip>,
        Option<crate::solid::Scene>,
        Mode,
    )>,
    image: Option<LayerImage>,
    pub error: Option<String>,
}

impl Preview {
    pub fn new(request: Rc<Request>) -> Self {
        Self {
            mode: Mode::Geometry,
            request,
            renderer: None,
            stamp: None,
            image: None,
            error: None,
        }
    }
    pub fn available(&self) -> bool {
        self.request.preview.is_some()
    }
    pub fn update(
        &mut self,
        target: Quad,
        mesh: &Grid,
        clips: &[crate::clip::Clip],
        solid: Option<&crate::solid::Scene>,
    ) -> Option<LayerImage> {
        if self.mode == Mode::Geometry {
            if self.error.take().is_some() { self.stamp = None; }
            return None;
        }
        if self.stamp.as_ref().is_some_and(|(q, g, c, s, mode)| {
            *mode == self.mode
                && (self.mode == Mode::Original
                    || (*q == target && g == mesh && c == clips && s.as_ref() == solid))
        }) {
            return self.image.clone();
        }
        self.stamp = Some((
            target,
            mesh.clone(),
            clips.to_vec(),
            solid.cloned(),
            self.mode,
        ));
        match self.render(target, mesh, clips, solid) {
            Ok(image) => {
                self.image = image;
                self.error = None;
            }
            Err(error) => {
                self.image = None;
                self.error = Some(error);
            }
        }
        self.image.clone()
    }
    fn render(
        &mut self,
        target: Quad,
        grid: &Grid,
        clips: &[crate::clip::Clip],
        solid: Option<&crate::solid::Scene>,
    ) -> Result<Option<LayerImage>, String> {
        let req = &self.request;
        let source = req.preview.as_ref().ok_or("No ASS preview source.")?;
        let mut script = source.header.clone();
        let plans = if self.mode == Mode::Result {
            super::pieces(req, target, grid, clips, solid)?
        } else {
            Vec::new()
        };
        for (i, layer) in req.layers.iter().enumerate() {
            let event = layer.event.as_ref().ok_or("Missing ASS event.")?;
            if self.mode == Mode::Original {
                script.push_str(&event.fields);
                script.push_str(&event.original);
                script.push('\n');
                continue;
            }
            for piece in &plans[i] {
                if piece["hidden"] == true {
                    continue;
                }
                script.push_str(&event.fields);
                let clip = match piece["clip"].as_str() {
                    Some("") => r"\clip(0,0,0,0)".to_owned(),
                    Some(p) => format!(
                        "\\{}(4,{p})",
                        if piece["inverse"] == true {
                            "iclip"
                        } else {
                            "clip"
                        }
                    ),
                    None => String::new(),
                };
                if let Some(tags) = piece["tags"].as_str() {
                    let glyph = piece["glyph"]
                        .as_u64()
                        .and_then(|i| layer.glyphs.get(i as usize - 1));
                    script.push_str(glyph.map_or(&event.before, |g| &g.paint));
                    script.push('{');
                    script.push_str(tags);
                    script.push_str(&clip);
                    if glyph.is_some() {
                        script.push_str(r"\fsp0");
                    }
                    script.push('}');
                    script.push_str(glyph.map_or(&event.after, |g| &g.text));
                } else {
                    let i = piece["glyph"].as_u64().ok_or("Missing glyph index.")? as usize;
                    let paint = &layer.glyphs.get(i - 1).ok_or("Invalid glyph index.")?.paint;
                    script.push_str(paint);
                    script
                        .push_str(r"{\an7\pos(0,0)\frz0\frx0\fry0\fax0\fay0\fscx100\fscy100\fsp0");
                    script.push_str(&clip);
                    script.push_str(r"\p4}");
                    script.push_str(piece["path"].as_str().ok_or("Missing ASS contours.")?);
                }
                script.push('\n');
            }
        }
        let [w, h] = req
            .frame
            .as_ref()
            .map(|f| [f.width, f.height])
            .unwrap_or_else(|| req.resolution.map(|v| v.round().max(1.) as u32));
        let renderer = self
            .renderer
            .get_or_insert_with(|| Renderer::installed(w, h))
            .as_mut()
            .map_err(|s| s.to_string())?;
        renderer
            .render(&script, source.ms)?
            .map(|overlay| {
                let rect = [
                    f64::from(overlay.x) / f64::from(w),
                    f64::from(overlay.y) / f64::from(h),
                    f64::from(overlay.width) / f64::from(w),
                    f64::from(overlay.height) / f64::from(h),
                ];
                Ok(LayerImage {
                    rect,
                    image: overlay.into_image()?,
                })
            })
            .transpose()
    }
}
