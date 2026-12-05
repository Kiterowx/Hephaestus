mod edges;
mod selection;

pub use edges::LiveWire;
use image::{GrayImage, RgbImage};

type Point = [i32; 2];
const MAX_POINTS: usize = 500_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditMode {
    Add,
    Subtract,
    Correct,
}

#[derive(Clone, Copy, PartialEq)]
struct Target {
    point: Point,
    straight: bool,
    width: u32,
}

pub struct Lasso {
    mode: EditMode,
    anchors: Vec<Point>,
    stops: Vec<(usize, Target)>,
    path: Vec<Point>,
    hover: Vec<Point>,
    target: Option<Target>,
    ring: Vec<Point>,
    long_arc: bool,
}

impl Lasso {
    pub fn new(mode: EditMode) -> Self {
        Self {
            mode,
            anchors: Vec::new(),
            stops: Vec::new(),
            path: Vec::new(),
            hover: Vec::new(),
            target: None,
            ring: Vec::new(),
            long_arc: false,
        }
    }

    pub fn anchors(&self) -> &[Point] {
        &self.anchors
    }
    pub fn path(&self) -> &[Point] {
        &self.path
    }
    pub fn preview(&self) -> &[Point] {
        &self.hover
    }
    pub fn ring(&self) -> &[Point] {
        &self.ring
    }
    pub fn set_long_arc(&mut self, long: bool) {
        self.long_arc = long;
    }

    pub fn clear_preview(&mut self) {
        self.hover.clear();
        self.target = None;
    }

    pub fn undo_anchor(&mut self) {
        self.anchors.pop();
        self.stops.pop();
        self.path.truncate(self.stops.last().map_or(0, |s| s.0));
        self.clear_preview();
        if self.anchors.is_empty() {
            self.ring.clear();
        }
    }

    pub fn hover(
        &mut self,
        wire: &mut LiveWire,
        frame: &RgbImage,
        point: Point,
        straight: bool,
        width: u32,
    ) {
        let target = Target {
            point,
            straight,
            width: width.clamp(2, 64),
        };
        if self.target == Some(target) {
            return;
        }
        self.hover.clear();
        self.target = Some(target);
        let Some(&start) = self.anchors.last() else {
            return;
        };
        if !on_frame(point, frame) || !within_reach(start, point) {
            return;
        }
        let end = if straight {
            point
        } else {
            wire.snap(frame, point, target.width)
        };
        self.hover = wire.segment(frame, start, end, straight, target.width);
    }

    pub fn anchor(
        &mut self,
        wire: &mut LiveWire,
        frame: &RgbImage,
        mask: &GrayImage,
        point: Point,
        straight: bool,
        width: u32,
    ) -> Result<(), String> {
        if !on_frame(point, frame) || frame.dimensions() != mask.dimensions() {
            return Err("Select a point inside the video frame.".into());
        }
        let target = Target {
            point,
            straight,
            width: width.clamp(2, 64),
        };
        let end = if self.anchors.is_empty() {
            let end = if self.mode == EditMode::Correct {
                let (p, dir) = selection::nearest(mask, point, target.width)?;
                self.ring = selection::ring(mask, p, dir)?;
                p
            } else if straight {
                point
            } else {
                wire.snap(frame, point, target.width)
            };
            self.path.push(end);
            end
        } else {
            self.hover(wire, frame, point, straight, width);
            let end = *self
                .hover
                .last()
                .ok_or("Place an intermediate anchor closer to the previous point.")?;
            if self.anchors.last() == Some(&end) {
                return Ok(());
            }
            if self.path.len() + self.hover.len() > MAX_POINTS {
                return Err("The path is too long.".into());
            }
            self.path.extend_from_slice(&self.hover[1..]);
            end
        };
        self.anchors.push(end);
        self.stops.push((self.path.len(), target));
        self.clear_preview();
        Ok(())
    }

    pub fn finish(
        &self,
        wire: &mut LiveWire,
        frame: &RgbImage,
        mask: &GrayImage,
        straight: bool,
        width: u32,
    ) -> Result<GrayImage, String> {
        if frame.dimensions() != mask.dimensions() || self.anchors.len() < 2 {
            return Err("Place at least two anchors on the boundary.".into());
        }
        let start = self.anchors[0];
        let last = *self.anchors.last().unwrap();
        if self.mode == EditMode::Correct {
            let target = self.stops.last().unwrap().1;
            let (end, dir) = selection::nearest(mask, target.point, target.width)?;
            let step = [[1, 0], [0, 1], [-1, 0], [0, -1]][dir];
            let next = [end[0] + step[0], end[1] + step[1]];
            let index = self
                .ring
                .iter()
                .zip(self.ring.iter().cycle().skip(1))
                .position(|(&a, &b)| a == end && b == next)
                .ok_or("The last anchor belongs to a different boundary.")?;
            if end == last {
                return selection::correct(mask, &self.ring, index, &self.path, self.long_arc);
            }
            let previous = self.anchors.len() - 2;
            let mut corrected = self.path[..self.stops[previous].0].to_vec();
            let tail = wire.segment(
                frame,
                self.anchors[previous],
                end,
                target.straight,
                target.width,
            );
            corrected.extend_from_slice(&tail[1..]);
            return selection::correct(mask, &self.ring, index, &corrected, self.long_arc);
        }
        if self.anchors.len() < 3 {
            return Err("Place at least three anchors to close the selection.".into());
        }
        if !within_reach(last, start) {
            return Err("Add an anchor nearer the start before closing the selection.".into());
        }
        let mut polygon = self.path.clone();
        if last == start {
            polygon.pop();
        } else {
            let closing = wire.segment(frame, last, start, straight, width);
            polygon.extend_from_slice(&closing[1..closing.len() - 1]);
        }
        selection::paint(mask, &polygon, self.mode)
    }
}

fn on_frame(p: Point, frame: &RgbImage) -> bool {
    frame.width() != 0
        && frame.height() != 0
        && (0..=frame.width() as i32).contains(&p[0])
        && (0..=frame.height() as i32).contains(&p[1])
}

fn within_reach(a: Point, b: Point) -> bool {
    (a[0] - b[0])
        .unsigned_abs()
        .max((a[1] - b[1]).unsigned_abs())
        <= 16_384
}
