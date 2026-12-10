use futures::Stream;
use taskferry_core::RustResult;
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Calc;

#[dotnet_export]
impl Calc {
    pub fn words(&self, words: &[&str]) -> impl Stream<Item = RustResult<u32>> {
        futures::stream::iter(vec![Ok(words.len() as u32)])
    }
}

fn main() {}
