use taskferry_macros::dotnet_export;

#[dotnet_export]
#[repr(u8)]
pub enum Shape {
    Circle(f64),
}

fn main() {}
