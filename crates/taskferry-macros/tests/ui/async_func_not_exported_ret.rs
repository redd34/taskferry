use taskferry_core::AsyncFunc;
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
    pub async fn each(&self, f: AsyncFunc<u32, Plain>) {
        drop(f);
    }
}

fn main() {}
