use taskferry_core::RustResult;
use taskferry_macros::dotnet_export;

type Blocking<T> = T;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    pub async fn add(&self, x: i32) -> Blocking<RustResult<i32>> {
        Ok(x)
    }
}

fn main() {}
