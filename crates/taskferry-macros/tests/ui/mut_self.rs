use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Counter;

#[dotnet_export]
impl Counter {
    pub fn bump(&mut self) {}
}

fn main() {}
