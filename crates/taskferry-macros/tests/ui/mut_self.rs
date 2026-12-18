use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Counter;

#[dotnet_export]
impl Counter {
    /// `&mut self` needs `#[dotnet_export(mutable)]` on the struct.
    pub fn bump(&mut self) {}

    pub async fn bump_later(&mut self) {}
}

fn main() {}
