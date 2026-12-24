use taskferry_core::AsyncFunc;
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    pub async fn tick(&self, f: &AsyncFunc<u32, u32>) {
        let _ = f.call(1).await;
    }
}

fn main() {}
