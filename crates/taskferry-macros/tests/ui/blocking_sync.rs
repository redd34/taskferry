use taskferry_core::RustResult;
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    #[taskferry(blocking)]
    pub fn add(&self, x: i32) -> RustResult<i32> {
        Ok(x)
    }
}

fn main() {}
