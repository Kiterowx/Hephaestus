use super::Point;
use image::RgbImage;

const TILE: usize = 32;

#[derive(Clone, Copy, Default)]
struct Gradient {
    x: u8,
    y: u8,
}

#[derive(Default)]
pub struct LiveWire {
    size: (u32, u32),
    source: usize,
    columns: usize,
    tiles: Vec<Option<Box<[Gradient]>>>,
    parents: Vec<i8>,
}

impl LiveWire {
    fn prepare(&mut self, frame: &RgbImage) {
        let size = frame.dimensions();
        let source = frame.as_ptr() as usize;
        if self.size != size || self.source != source {
            self.size = size;
            self.source = source;
            self.columns = (size.0 as usize + 1).div_ceil(TILE);
            let rows = (size.1 as usize + 1).div_ceil(TILE);
            self.tiles.clear();
            self.tiles.resize_with(self.columns * rows, || None);
        }
    }

    fn gradient(&mut self, frame: &RgbImage, [x, y]: Point) -> Gradient {
        let (x, y) = (x as usize, y as usize);
        let col = x / TILE;
        let row = y / TILE;
        let slot = &mut self.tiles[row * self.columns + col];
        let tile = slot.get_or_insert_with(|| {
            let mut values = vec![Gradient::default(); TILE * TILE];
            let (w, h) = frame.dimensions();
            let x0 = (col * TILE) as u32;
            let y0 = (row * TILE) as u32;
            for y in y0..(y0 + TILE as u32).min(h + 1) {
                let above = y.saturating_sub(1).min(h - 1);
                let below = y.min(h - 1);
                for x in x0..(x0 + TILE as u32).min(w + 1) {
                    let left = x.saturating_sub(1).min(w - 1);
                    let right = x.min(w - 1);
                    let a = frame.get_pixel(left, above).0;
                    let b = frame.get_pixel(right, above).0;
                    let c = frame.get_pixel(left, below).0;
                    let d = frame.get_pixel(right, below).0;
                    let difference =
                        |a: [u8; 3], b: [u8; 3]| (0..3).map(|i| a[i].abs_diff(b[i])).max().unwrap();
                    values[(y - y0) as usize * TILE + (x - x0) as usize] = Gradient {
                        x: difference(a, b).midpoint(difference(c, d)),
                        y: difference(a, c).midpoint(difference(b, d)),
                    };
                }
            }
            values.into_boxed_slice()
        });
        tile[(y % TILE) * TILE + x % TILE]
    }

    pub(super) fn snap(&mut self, frame: &RgbImage, p: Point, radius: u32) -> Point {
        self.prepare(frame);
        let mut best = p;
        let mut score = 18;
        let radius = radius.clamp(2, 12) as i32;
        for y in (p[1] - radius).max(0)..=(p[1] + radius).min(frame.height() as i32) {
            for x in (p[0] - radius).max(0)..=(p[0] + radius).min(frame.width() as i32) {
                let distance = (x - p[0]).pow(2) + (y - p[1]).pow(2);
                if distance > radius * radius {
                    continue;
                }
                let g = self.gradient(frame, [x, y]);
                let value = i32::from(g.x.max(g.y)) - 3 * distance;
                if value > score {
                    best = [x, y];
                    score = value;
                }
            }
        }
        best
    }

    pub(super) fn segment(
        &mut self,
        frame: &RgbImage,
        a: Point,
        b: Point,
        straight: bool,
        width: u32,
    ) -> Vec<Point> {
        let major = usize::from((b[1] - a[1]).abs() > (b[0] - a[0]).abs());
        let minor = 1 - major;
        let length = (b[major] - a[major]).unsigned_abs() as usize;
        if length == 0 {
            return vec![a];
        }
        let sign = (b[major] - a[major]).signum();
        let offset = i64::from(b[minor] - a[minor]);
        let center = |i: usize| {
            a[minor]
                + ((offset * i as i64 + offset.signum() * (length as i64 / 2)) / length as i64)
                    as i32
        };
        let point = |i: usize, cross: i32| {
            let mut p = [0; 2];
            p[major] = a[major] + i as i32 * sign;
            p[minor] = cross;
            p
        };
        if straight || length == 1 {
            return (0..=length).map(|i| point(i, center(i))).collect();
        }
        self.prepare(frame);
        let radius = width.clamp(2, 64).min((length / 2 + 1) as u32) as i32;
        let span = (2 * radius + 1) as usize;
        let limit = if minor == 1 {
            frame.height()
        } else {
            frame.width()
        } as i32;
        let mut prev = vec![u32::MAX / 2; span + 2];
        let mut next = prev.clone();
        prev[radius as usize + 1] = 0;
        self.parents.resize((length + 1) * span, 0);
        let mut before = center(0);
        for i in 1..=length {
            let mid = center(i);
            let base = mid - radius;
            next.fill(u32::MAX / 2);
            let lo = base.max(0).max(b[minor] - (length - i) as i32);
            let hi = (mid + radius)
                .min(limit)
                .min(b[minor] + (length - i) as i32);
            for cross in lo..=hi {
                let p = point(i, cross);
                let g = self.gradient(frame, p);
                let aligned = if major == 0 { g.y } else { g.x };
                let along = u32::from(255 - aligned) + 12;
                let diag = u32::from(255 - g.x.midpoint(g.y)) * 7 / 5 + 17;
                let drift = cross - before + radius + 1;
                let mut best = (u32::MAX / 2, 0i8);
                for delta in [0i8, -1, 1] {
                    if let Some(&cost) = prev.get((drift + i32::from(delta)) as usize) {
                        let cost = cost + if delta == 0 { along } else { diag };
                        if cost < best.0 {
                            best = (cost, delta);
                        }
                    }
                }
                let lane = (cross - base) as usize;
                next[lane + 1] = best.0 + (cross - mid).unsigned_abs() * 2;
                self.parents[i * span + lane] = best.1;
            }
            std::mem::swap(&mut prev, &mut next);
            before = mid;
        }
        let mut path = Vec::with_capacity(length + 1);
        let mut cross = b[minor];
        for i in (1..=length).rev() {
            path.push(point(i, cross));
            let lane = (cross - center(i) + radius) as usize;
            cross += i32::from(self.parents[i * span + lane]);
        }
        path.push(a);
        path.reverse();
        path
    }
}
