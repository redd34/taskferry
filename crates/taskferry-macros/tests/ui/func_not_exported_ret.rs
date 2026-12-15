use taskferry_core::Func;
use taskferry_macros::dotnet_export;

/// Not a #[dotnet_export] record.
#[derive(Clone, Copy)]
pub struct Plain {
    pub x: u32,
}

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    pub fn each(&self, f: Func<u32, Plain>) {
        drop(f);
    }
}

fn main() {}
