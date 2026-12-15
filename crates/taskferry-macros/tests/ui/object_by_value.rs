use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Session;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    /// Exported objects are passed as `&T` / `Arc<T>`, not by value.
    pub fn take(&self, s: Session) -> u32 {
        drop(s);
        0
    }
}

fn main() {}
