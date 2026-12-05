use crate::{Point, Projection, Quad};
use euclid::{
    Angle,
    default::{Rotation3D, Vector3D},
};
use serde::{Deserialize, Serialize};

type Rotation = Rotation3D<f64>;

#[derive(Clone, PartialEq, Deserialize, Serialize)]
pub struct Pose {
    pub plane: Quad,
    pub rotation: [f64; 4],
    pub translation: [f64; 3],
    pub focal: f64,
}

impl Pose {
    pub fn new(plane: Quad, resolution: Point) -> Self {
        Self {
            plane,
            translation: [0.; 3],
            rotation: [0., 0., 0., 1.],
            focal: resolution[0].max(resolution[1]),
        }
    }
    fn orientation(&self) -> Rotation {
        let [i, j, k, r] = self.rotation;
        Rotation::quaternion(i, j, k, r)
    }
    fn center(&self) -> Point {
        std::array::from_fn(|axis| self.plane.iter().map(|p| p[axis]).sum::<f64>() * 0.25)
    }
    fn axis(&self, axis: usize, local: bool) -> Vector3D<f64> {
        let basis = Vector3D::from(std::array::from_fn(|i| if i == axis { 1. } else { 0. }));
        if local {
            self.orientation().transform_vector3d(basis)
        } else {
            basis
        }
    }
    fn project(&self, v: Vector3D<f64>) -> Result<Point, String> {
        let pivot = self.center();
        let p = v + Vector3D::from(self.translation);
        let depth = self.focal + p.z;
        if depth <= self.focal * 0.001 {
            return Err("The plane crosses the camera.".into());
        }
        Ok([
            pivot[0] + p.x * self.focal / depth,
            pivot[1] + p.y * self.focal / depth,
        ])
    }
    pub fn quad(&self) -> Result<Quad, String> {
        let rotation = self.orientation();
        if !self.focal.is_finite()
            || !(1.0..=1e7).contains(&self.focal)
            || (rotation.norm() - 1.).abs() > 1e-6
        {
            return Err("Invalid camera pose.".into());
        }
        let [x, y] = self.center();
        let mut q = self.plane;
        for p in &mut q {
            *p =
                self.project(rotation.transform_vector3d(Vector3D::new(p[0] - x, p[1] - y, 0.)))?;
        }
        Projection::new(self.plane, q)?;
        Ok(q)
    }
    pub fn handles(&self, local: bool, length: f64) -> Result<[Point; 4], String> {
        let origin = self.project(Vector3D::zero())?;
        let mut handles = [origin; 4];
        for i in 0..3 {
            let p = self.project(self.axis(i, local) * length)?;
            let (dx, dy) = (p[0] - origin[0], p[1] - origin[1]);
            let norm = dx.hypot(dy);
            let dir = if norm < length * 0.15 {
                [-0.60, -0.80]
            } else {
                [dx / norm, dy / norm]
            };
            handles[i + 1] = [origin[0] + dir[0] * length, origin[1] + dir[1] * length];
        }
        Ok(handles)
    }
    pub fn translate(&mut self, axis: usize, local: bool, distance: f64) {
        let pos = Vector3D::from(self.translation) + self.axis(axis, local) * distance;
        self.translation = pos.to_array();
    }
    pub fn rotate(&mut self, axis: usize, local: bool, radians: f64) {
        let turn = Rotation::around_axis(self.axis(axis, local), Angle::radians(radians));
        let rot = self.orientation().then(&turn).normalize();
        self.rotation = [rot.i, rot.j, rot.k, rot.r];
    }
}
