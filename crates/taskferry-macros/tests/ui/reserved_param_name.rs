use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    pub fn add(&self, __out: i32) -> i32 {
        __out
    }
}

fn main() {}
