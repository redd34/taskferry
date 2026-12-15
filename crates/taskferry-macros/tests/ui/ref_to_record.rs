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
    /// Records are passed by value; only exported objects can be borrowed.
    pub fn take(&self, p: &Point) -> f64 {
        p.x
    }
}

fn main() {}
