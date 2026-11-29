use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    #[taskferry(fast)]
    pub fn add(&self, x: i32) -> i32 {
        x
    }
}

fn main() {}
