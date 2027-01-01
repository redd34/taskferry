use taskferry_core::AsyncFunc;
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    pub fn make(&self) -> AsyncFunc<u32, u32> {
        unimplemented!()
    }
}

fn main() {}
