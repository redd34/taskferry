use taskferry_macros::dotnet_export;

#[dotnet_export]
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum Color {
    Red = 1,
}

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    pub fn count(&self, colors: &[Color]) -> usize {
        colors.len()
    }
}

fn main() {}
