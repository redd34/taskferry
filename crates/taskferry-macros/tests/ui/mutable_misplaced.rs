use taskferry_macros::dotnet_export;

#[dotnet_export(mutable)]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Point {
    x: f64,
}

#[dotnet_export(data, mutable)]
pub struct Settings {
    name: String,
}

#[dotnet_export(mutable)]
#[repr(u8)]
pub enum Mode {
    A,
}

#[dotnet_export]
pub struct Engine;

#[dotnet_export(mutable)]
impl Engine {
    pub fn run(&mut self) {}
}

#[dotnet_export(mutable)]
pub fn reset() {}

fn main() {}
