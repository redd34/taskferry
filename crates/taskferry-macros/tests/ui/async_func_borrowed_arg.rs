use taskferry_core::AsyncFunc;
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    pub async fn each(&self, f: AsyncFunc<&str, ()>) {
        drop(f);
    }
}

fn main() {}
