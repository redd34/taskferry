use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Session;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    /// Object arrays take `Arc<T>` elements: the shim takes a reference to each.
    pub fn count(&self, all: &[&Session]) -> usize {
        all.len()
    }
}

fn main() {}
