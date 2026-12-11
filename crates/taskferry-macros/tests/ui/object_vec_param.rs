use std::sync::Arc;

use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Session;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    /// `Vec<Arc<T>>` is a return type only.
    pub fn count(&self, all: Vec<Arc<Session>>) -> usize {
        all.len()
    }
}

fn main() {}
