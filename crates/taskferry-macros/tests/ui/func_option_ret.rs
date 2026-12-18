use taskferry_core::Func;
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    pub fn each(&self, f: Func<u32, Option<Vec<String>>>) {
        drop(f);
    }
}

fn main() {}
