use taskferry_core::task_bridge::Blocking;
use taskferry_core::RustResult;
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    pub fn add(&self, x: i32) -> Blocking<RustResult<i32>> {
        Ok(x)
    }
}

fn main() {}
