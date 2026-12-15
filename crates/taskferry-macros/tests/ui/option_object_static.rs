use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Session;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    pub fn keep(&self, s: Option<&'static Session>) -> bool {
        s.is_some()
    }
}

fn main() {}
