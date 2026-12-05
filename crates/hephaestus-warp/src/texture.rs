pub const MIN_SCALE: f64 = 0.001;
pub const MAX_SCALE: f64 = 1000.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    pub shift: [f64; 2],
    pub scale: [f64; 2],
    pub angle: f64,
    pub pivot: [f64; 2],
}

impl Default for Transform {
    fn default() -> Self {
        Self::uniform([0.0; 2], 1.0, 0.0)
    }
}

fn finite(v: &[f64]) -> bool {
    v.iter().all(|x| x.is_finite())
}

impl Transform {
    pub const fn uniform(shift: [f64; 2], scale: f64, angle: f64) -> Self {
        Self {
            shift,
            scale: [scale; 2],
            angle,
            pivot: [0.0; 2],
        }
    }

    fn linear(self, q: [f64; 2]) -> [f64; 2] {
        let (s, c) = self.angle.sin_cos();
        let [x, y] = [q[0] * self.scale[0], q[1] * self.scale[1]];
        [c * x - s * y, s * x + c * y]
    }

    fn check(self) -> Result<(), String> {
        let [sx, sy] = self.scale;
        let [tx, ty] = self.shift;
        let [px, py] = self.pivot;
        if !finite(&[tx, ty, sx, sy, self.angle, px, py]) {
            Err("non-finite transform".into())
        } else if sx == 0.0 || sy == 0.0 {
            Err("singular scale".into())
        } else {
            Ok(())
        }
    }

    pub fn apply(self, q: [f64; 2]) -> [f64; 2] {
        let [x, y] = self.linear(q);
        [self.shift[0] + x, self.shift[1] + y]
    }

    pub fn inverse_delta(self, d: [f64; 2]) -> Result<[f64; 2], String> {
        self.check()?;
        if !finite(&d) {
            return Err("non-finite delta".into());
        }
        let (s, c) = self.angle.sin_cos();
        let r = [
            (c * d[0] + s * d[1]) / self.scale[0],
            (c * d[1] - s * d[0]) / self.scale[1],
        ];
        if finite(&r) {
            Ok(r)
        } else {
            Err("delta not invertible".into())
        }
    }

    pub fn with_pivot(self, location: [f64; 2]) -> Result<Self, String> {
        let d = [location[0] - self.shift[0], location[1] - self.shift[1]];
        Ok(Self {
            pivot: self.inverse_delta(d)?,
            ..self
        })
    }

    pub fn adjusted(self, scale: [f64; 2], angle: f64) -> Result<Self, String> {
        self.check()?;
        if !angle.is_finite() {
            return Err("non-finite angle".into());
        }
        if !scale.iter().all(|s| (MIN_SCALE..=MAX_SCALE).contains(s)) {
            return Err(format!("scale must be within {MIN_SCALE}..={MAX_SCALE}"));
        }
        let next = Self {
            scale,
            angle,
            ..self
        };
        let a = self.linear(self.pivot);
        let b = next.linear(self.pivot);
        let shift = std::array::from_fn(|i| self.shift[i] + (a[i] - b[i]));
        if finite(&shift) {
            Ok(Self { shift, ..next })
        } else {
            Err("shift overflow".into())
        }
    }
}
