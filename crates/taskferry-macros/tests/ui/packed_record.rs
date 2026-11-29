use taskferry_macros::dotnet_export;

#[dotnet_export]
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct Point {
    pub x: u8,
    pub y: u32,
}

fn main() {}
