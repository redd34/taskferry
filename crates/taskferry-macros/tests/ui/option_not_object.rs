use taskferry_macros::dotnet_export;

pub struct Plain;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    /// `Option<&T>` / `Option<Arc<T>>` need a #[dotnet_export] struct.
    pub fn has(&self, p: Option<&Plain>) -> bool {
        p.is_some()
    }
}

fn main() {}
