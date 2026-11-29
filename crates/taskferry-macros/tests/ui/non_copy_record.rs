use taskferry_macros::dotnet_export;

#[dotnet_export]
#[repr(C)]
#[derive(Clone)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

fn main() {}
