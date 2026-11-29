use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Calc;

#[dotnet_export(namespace = "Acme")]
impl Calc {
    #[taskferry(skip)]
    pub fn one(&self) -> u32 {
        1
    }
}

#[dotnet_export(namespace = "Acme..Bad")]
pub fn two() -> u32 {
    2
}

fn main() {}
