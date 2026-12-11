use taskferry_core::Callback;
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    pub fn borrowed(&self, cb: Callback<&str>) {
        drop(cb);
    }
}

fn main() {}
