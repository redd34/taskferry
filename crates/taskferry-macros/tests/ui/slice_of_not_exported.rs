use taskferry_macros::dotnet_export;

#[derive(Clone, Copy)]
pub struct Plain {
    pub x: u32,
}

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    pub fn count(&self, items: &[Plain]) -> usize {
        items.len()
    }
}

fn main() {}
