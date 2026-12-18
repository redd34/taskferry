use taskferry_core::AsyncFunc;
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    pub async fn each(&self, f: Option<AsyncFunc<u32, u32>>) {
        drop(f);
    }
}

fn main() {}
