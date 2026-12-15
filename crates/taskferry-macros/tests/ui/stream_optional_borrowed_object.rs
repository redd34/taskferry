use futures::Stream;
use taskferry_core::RustResult;
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Session;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    pub fn items(&self, s: Option<&Session>) -> impl Stream<Item = RustResult<u32>> {
        let _ = s;
        futures::stream::empty()
    }
}

fn main() {}
