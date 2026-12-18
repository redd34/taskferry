use std::sync::Arc;

use taskferry_macros::dotnet_export;

#[dotnet_export]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Point {
    pub x: f64,
}

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    /// Records are passed by value: `&[Point]`, not `Vec<Arc<Point>>`.
    pub fn sum(&self, points: Vec<Arc<Point>>) -> f64 {
        points.iter().map(|p| p.x).sum()
    }
}

fn main() {}
