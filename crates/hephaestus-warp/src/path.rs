use crate::{Point, mesh::Surface};
pub use hephaestus_ass::Shape;
use std::fmt::Write;

pub fn packed(contours: &[Vec<Point>], surface: &Surface<'_>) -> Result<String, String> {
    let paths = contours
        .iter()
        .map(|path| surface.contour(path))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(encode(&paths, 8.))
}

pub fn encode(contours: &[Vec<Point>], factor: f64) -> String {
    let mut path = String::new();
    for contour in contours {
        if contour.len() < 3 {
            continue;
        }
        for (i, [x, y]) in contour.iter().enumerate() {
            match i {
                0 => path.push_str(" m"),
                1 => path.push_str(" l"),
                _ => (),
            }
            write!(
                path,
                " {} {}",
                (x * factor).round() as i64,
                (y * factor).round() as i64
            )
            .unwrap();
        }
    }
    path.trim_start().to_owned()
}
