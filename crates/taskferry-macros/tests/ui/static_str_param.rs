use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Keeper;

#[dotnet_export]
impl Keeper {
    pub fn keep(&self, text: &'static str) -> usize {
        text.len()
    }
}

fn main() {}
