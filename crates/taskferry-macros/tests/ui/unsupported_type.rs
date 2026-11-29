use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    pub fn add(&self, x: Option<i32>) -> i32 {
        x.unwrap_or(0)
    }
}

fn main() {}
