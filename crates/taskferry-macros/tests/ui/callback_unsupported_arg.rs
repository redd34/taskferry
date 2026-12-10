use taskferry_core::Callback;
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    pub fn bytes(&self, cb: Callback<(u32, Vec<u8>)>) {
        drop(cb);
    }
}

fn main() {}
