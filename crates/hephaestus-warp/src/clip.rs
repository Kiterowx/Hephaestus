use crate::{
    Point,
    mesh::Surface,
    path::{Shape, encode},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub shape: Option<Shape>,
    pub linked: bool,
}

impl Clip {
    pub fn initial(shape: Option<Shape>) -> Self {
        Self {
            shape,
            linked: false,
        }
    }
    pub fn visible(&self, surface: &Surface<'_>) -> Result<Vec<Vec<Point>>, String> {
        let Some(shape) = &self.shape else {
            return Ok(Vec::new());
        };
        let paths = shape.contours()?;
        if self.linked {
            paths.iter().map(|p| surface.contour(p)).collect()
        } else {
            Ok(paths)
        }
    }
    pub fn set_paths(&mut self, paths: &[Vec<Point>]) {
        let inverse = self.shape.as_ref().is_some_and(|s| s.inverse);
        self.shape = Some(Shape {
            path: encode(paths, 1024.),
            factor: 1024.,
            inverse,
        });
    }
    pub fn toggle_link(&mut self, surface: &Surface<'_>) -> Result<(), String> {
        if self.shape.is_some() {
            let mut paths = self.visible(surface)?;
            if !self.linked {
                for p in paths.iter_mut().flatten() {
                    *p = surface.original(*p)?;
                }
            }
            self.set_paths(&paths);
        }
        self.linked = !self.linked;
        Ok(())
    }
    pub fn handles(&self, surface: &Surface<'_>) -> Result<Vec<Point>, String> {
        let Some(shape) = &self.shape else {
            return Ok(Vec::new());
        };
        let coords: Vec<f64> = hephaestus_ass::drawing_tokens(&shape.path)?
            .into_iter()
            .filter_map(|s| s.parse::<f64>().ok())
            .map(|v| v / shape.factor)
            .collect();
        coords
            .chunks_exact(2)
            .map(|p| {
                if self.linked {
                    surface.point([p[0], p[1]])
                } else {
                    Ok([p[0], p[1]])
                }
            })
            .collect()
    }
    pub fn move_point(&mut self, i: usize, p: Point, surface: &Surface<'_>) -> Result<(), String> {
        let Some(shape) = &mut self.shape else {
            return Ok(());
        };
        let p = if self.linked { surface.original(p)? } else { p };
        let mut n = 0;
        let mut words = Vec::new();
        for word in hephaestus_ass::drawing_tokens(&shape.path)? {
            if word.parse::<f64>().is_ok() {
                words.push(if n / 2 == i {
                    format!("{:.5}", p[n % 2] * shape.factor)
                } else {
                    word.to_owned()
                });
                n += 1;
            } else {
                words.push(word.to_owned());
            }
        }
        shape.path = words.join(" ");
        Ok(())
    }
}
