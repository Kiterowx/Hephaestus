use super::{EditMode, Point};
use image::GrayImage;
use std::collections::HashSet;
use tiny_skia::{FillRule, Mask, PathBuilder, Transform};

const DIR: [Point; 4] = [[1, 0], [0, 1], [-1, 0], [0, -1]];
const SIDES: [(Point, Point); 4] = [
    ([0, 0], [0, -1]),
    ([-1, 0], [0, 0]),
    ([-1, -1], [-1, 0]),
    ([0, -1], [-1, -1]),
];

fn boundary(mask: &GrayImage, [x, y]: Point, direction: usize) -> bool {
    let selected = |[dx, dy]: Point| {
        mask.get_pixel_checked((x + dx) as u32, (y + dy) as u32)
            .is_some_and(|pixel| pixel[0] != 0)
    };
    let (inside, outside) = SIDES[direction];
    selected(inside) && !selected(outside)
}

pub(super) fn nearest(mask: &GrayImage, p: Point, width: u32) -> Result<(Point, usize), String> {
    let radius = width.clamp(2, 64) as i32;
    let mut distance = radius * radius + 1;
    let mut best = None;
    for y in (p[1] - radius).max(0)..=(p[1] + radius).min(mask.height() as i32) {
        for x in (p[0] - radius).max(0)..=(p[0] + radius).min(mask.width() as i32) {
            let d = (x - p[0]).pow(2) + (y - p[1]).pow(2);
            if d < distance
                && let Some(dir) = (0..4).find(|&i| boundary(mask, [x, y], i))
            {
                distance = d;
                best = Some(([x, y], dir));
            }
        }
    }
    best.ok_or_else(|| "Place the first and last anchors on the same mask edge.".into())
}

pub(super) fn ring(mask: &GrayImage, p: Point, dir: usize) -> Result<Vec<Point>, String> {
    let mut ring = Vec::new();
    let (mut vertex, mut heading) = (p, dir);
    loop {
        if ring.len() >= super::MAX_POINTS {
            return Err("This boundary is too long to correct in one edit.".into());
        }
        ring.push(vertex);
        vertex = [vertex[0] + DIR[heading][0], vertex[1] + DIR[heading][1]];
        heading = [(heading + 1) % 4, heading, (heading + 3) % 4]
            .into_iter()
            .find(|&i| boundary(mask, vertex, i))
            .ok_or("The mask edge is open.")?;
        if vertex == p && heading == dir {
            break;
        }
    }
    Ok(ring)
}

fn area(path: &[Point]) -> i64 {
    path.iter()
        .zip(path.iter().cycle().skip(1))
        .map(|(a, b)| i64::from(a[0]) * i64::from(b[1]) - i64::from(a[1]) * i64::from(b[0]))
        .sum()
}

fn validate(path: &[Point]) -> Result<(), String> {
    if path.len() < 3 || area(path) == 0 {
        return Err("The path must enclose an area.".into());
    }
    let mut vertices = HashSet::with_capacity(path.len());
    let mut diagonals = HashSet::new();
    for (&a, &b) in path.iter().zip(path.iter().cycle().skip(1)) {
        if !vertices.insert(a)
            || (a[0] != b[0] && a[1] != b[1] && !diagonals.insert([a[0].min(b[0]), a[1].min(b[1])]))
        {
            return Err("The path crosses itself. Remove an anchor and try again.".into());
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Rect {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

impl Rect {
    fn enclosing<'a>(
        points: impl Iterator<Item = &'a Point>,
        mask: &GrayImage,
    ) -> Result<Self, String> {
        let mut lo = [i32::MAX; 2];
        let mut hi = [0; 2];
        for p in points {
            for i in 0..2 {
                lo[i] = lo[i].min(p[i]);
                hi[i] = hi[i].max(p[i]);
            }
        }
        let x = (lo[0] - 1).max(0) as u32;
        let y = (lo[1] - 1).max(0) as u32;
        let right = (hi[0] + 1) as u32;
        let bottom = (hi[1] + 1) as u32;
        if x >= mask.width() || y >= mask.height() || right <= x || bottom <= y {
            return Err("The selection is outside the frame.".into());
        }
        Ok(Self {
            x,
            y,
            w: right.min(mask.width()) - x,
            h: bottom.min(mask.height()) - y,
        })
    }

    fn fill(self, path: &[Point]) -> Result<Mask, String> {
        let mut shape = PathBuilder::new();
        let at = |p: Point| ((p[0] - self.x as i32) as f32, (p[1] - self.y as i32) as f32);
        let (x, y) = at(path[0]);
        shape.move_to(x, y);
        let mut prior = [0, 0];
        for (&a, &b) in path.iter().zip(path.iter().cycle().skip(1)) {
            let direction = [b[0] - a[0], b[1] - a[1]];
            if direction != prior && a != path[0] {
                let (x, y) = at(a);
                shape.line_to(x, y);
            }
            prior = direction;
        }
        shape.close();
        let mut fill = Mask::new(self.w, self.h).ok_or("The selection is too large.")?;
        fill.fill_path(
            &shape.finish().ok_or("The path must enclose an area.")?,
            FillRule::EvenOdd,
            false,
            Transform::identity(),
        );
        Ok(fill)
    }
}

pub(super) fn paint(
    mask: &GrayImage,
    polygon: &[Point],
    mode: EditMode,
) -> Result<GrayImage, String> {
    validate(polygon)?;
    let rect = Rect::enclosing(polygon.iter(), mask)?;
    let patch = rect.fill(polygon)?;
    let target = if mode == EditMode::Add { 255 } else { 0 };
    let mut out = mask.clone();
    let bytes: &mut [u8] = out.as_mut();
    let mut changed = false;
    for (y, row) in patch.data().chunks_exact(rect.w as usize).enumerate() {
        let start = (rect.y as usize + y) * mask.width() as usize + rect.x as usize;
        for (px, &covered) in bytes[start..start + row.len()].iter_mut().zip(row) {
            if covered != 0 && *px != target {
                *px = target;
                changed = true;
            }
        }
    }
    if !changed {
        return Err("The lasso did not change this region.".into());
    }
    Ok(out)
}

pub(super) fn correct(
    mask: &GrayImage,
    old: &[Point],
    end: usize,
    stroke: &[Point],
    long: bool,
) -> Result<GrayImage, String> {
    if end == 0 || stroke.len() < 2 {
        return Err("Choose two different points on the same edge.".into());
    }
    let back = old.len() - end;
    let forward = (end < back || (end == back && old[0] < old[end])) != long;
    let mut after = Vec::new();
    let rect = if forward {
        after.extend_from_slice(stroke);
        after.extend_from_slice(&old[end + 1..]);
        Rect::enclosing(stroke.iter().chain(&old[..=end]), mask)?
    } else {
        after.extend_from_slice(&old[..end]);
        after.extend(stroke[1..].iter().rev().copied());
        Rect::enclosing(stroke.iter().chain(&old[end..]), mask)?
    };
    validate(&after)?;
    let outer = area(old) > 0;
    if (area(&after) > 0) != outer {
        return Err("This correction turns the boundary inside out.".into());
    }
    let before = rect.fill(old)?;
    let replacement = rect.fill(&after)?;
    let mut changed = false;
    let mut result = mask.clone();
    let bytes: &mut [u8] = result.as_mut();
    let stride = rect.w as usize;
    let selected = |i: usize| (before.data()[i] != 0) == outer;
    for i in 0..before.data().len() {
        if before.data()[i] == replacement.data()[i] {
            continue;
        }
        let (x, y) = (i % stride, i / stride);
        for j in [
            Some(i),
            x.checked_sub(1).map(|_| i - 1),
            (x + 1 < stride).then(|| i + 1),
            y.checked_sub(1).map(|_| i - stride),
            (y + 1 < rect.h as usize).then(|| i + stride),
        ]
        .into_iter()
        .flatten()
        {
            let p = (rect.y as usize + j / stride) * mask.width() as usize
                + rect.x as usize
                + j % stride;
            if (mask.as_raw()[p] != 0) != selected(j) {
                return Err(
                    "The correction touches another boundary. Place the anchors closer together."
                        .into(),
                );
            }
        }
        let p = (rect.y as usize + y) * mask.width() as usize + rect.x as usize + x;
        bytes[p] = if selected(i) { 0 } else { 255 };
        changed = true;
    }
    if !changed {
        return Err("The lasso did not change this edge.".into());
    }
    Ok(result)
}
