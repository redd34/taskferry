use std::sync::Arc;

use futures::Stream;
use taskferry_core::RustResult;
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Session;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    /// A stream outlives the call: take `Vec<Arc<T>>`.
    pub fn items(&self, all: &[Arc<Session>]) -> impl Stream<Item = RustResult<u32>> {
        let _ = all;
        futures::stream::empty()
    }
}

fn main() {}
