use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Keeper;

#[dotnet_export]
impl Keeper {
    pub async fn keep(&self, data: &'static [u8]) -> usize {
        data.len()
    }
}

fn main() {}
