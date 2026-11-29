use taskferry_macros::dotnet_export;

#[dotnet_export]
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum Color {
    Red = 1,
}

#[dotnet_export]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Pixel {
    pub x: u32,
    pub color: Color,
}

fn main() {}
