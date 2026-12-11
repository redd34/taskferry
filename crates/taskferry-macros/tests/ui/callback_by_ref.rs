use taskferry_core::Callback;
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    pub fn tick(&self, cb: &mut Callback<u32>) {
        cb.call(1);
    }
}

fn main() {}
