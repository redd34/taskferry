use taskferry_macros::dotnet_export;

pub struct Plain {
    pub x: u32,
}

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    pub fn take(&self, p: Plain) -> u32 {
        p.x
    }
}

fn main() {}
