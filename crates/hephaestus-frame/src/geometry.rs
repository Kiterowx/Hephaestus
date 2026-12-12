pub type Point = [f64; 2];
pub type Quad = [Point; 4];
type Matrix = [[f64; 3]; 3];

fn cross(a: Point, b: Point, c: Point) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

fn unit_to_quad(q: Quad) -> Result<Matrix, String> {
    let turns = [0, 1, 2, 3].map(|i| cross(q[i], q[(i + 1) % 4], q[(i + 2) % 4]));
    if !q.iter().flatten().all(|v| v.is_finite() && v.abs() <= 1e8)
        || !(turns.iter().all(|v| *v > 1e-8) || turns.iter().all(|v| *v < -1e-8))
    {
        return Err("The four corners must form a convex quadrilateral.".into());
    }
    let [[x0, y0], [x1, y1], [x2, y2], [x3, y3]] = q;
    let (dx1, dx2, dx3) = (x1 - x2, x3 - x2, x0 - x1 + x2 - x3);
    let (dy1, dy2, dy3) = (y1 - y2, y3 - y2, y0 - y1 + y2 - y3);
    let det = dx1 * dy2 - dx2 * dy1;
    let g = (dx3 * dy2 - dx2 * dy3) / det;
    let h = (dx1 * dy3 - dx3 * dy1) / det;
    Ok([
        [x1 - x0 + g * x1, x3 - x0 + h * x3, x0],
        [y1 - y0 + g * y1, y3 - y0 + h * y3, y0],
        [g, h, 1.0],
    ])
}

pub fn align_vanishing(q: Quad, vertical: bool, point: Point) -> Result<Quad, String> {
    let (start, end) = if vertical {
        ([0, 1], [3, 2])
    } else {
        ([0, 3], [1, 2])
    };
    let a = q[end[0]];
    let b = q[end[1]];
    let mut result = q;
    for i in 0..2 {
        let from = q[start[i]];
        let r = cross(a, b, from);
        let v = cross(a, b, point);
        if (r - v).abs() < 1e-9 {
            return Err("The vanishing lines are parallel to the edge.".into());
        }
        let t = r / (r - v);
        result[end[i]] = std::array::from_fn(|axis| from[axis] + t * (point[axis] - from[axis]));
    }
    unit_to_quad(result)?;
    Ok(result)
}

pub struct Projection(Matrix);

impl Projection {
    pub fn matrix(&self) -> Matrix {
        self.0
    }
    pub fn new(source: Quad, target: Quad) -> Result<Self, String> {
        let [[a, b, c], [d, e, f], [g, h, i]] = unit_to_quad(source)?;
        let inverse = [
            [e * i - f * h, c * h - b * i, b * f - c * e],
            [f * g - d * i, a * i - c * g, c * d - a * f],
            [d * h - e * g, b * g - a * h, a * e - b * d],
        ];
        let dest = unit_to_quad(target)?;
        let result = std::array::from_fn(|row| {
            std::array::from_fn(|col| (0..3).map(|k| dest[row][k] * inverse[k][col]).sum())
        });
        Ok(Self(result))
    }

    pub fn point(&self, [x, y]: Point) -> Result<Point, String> {
        let [a, b, c] = self.0.map(|r| r[0] * x + r[1] * y + r[2]);
        let p = [a / c, b / c];
        if !p.iter().all(|v| v.is_finite() && v.abs() <= 1e8) {
            return Err("The projection reaches the camera plane.".into());
        }
        Ok(p)
    }

    pub fn quad(&self, q: Quad) -> Result<Quad, String> {
        let q = [
            self.point(q[0])?,
            self.point(q[1])?,
            self.point(q[2])?,
            self.point(q[3])?,
        ];
        unit_to_quad(q)?;
        Ok(q)
    }
}
