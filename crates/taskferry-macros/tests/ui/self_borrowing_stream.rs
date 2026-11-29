use futures::{stream, Stream};
use taskferry_core::RustResult;
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Source {
    items: Vec<u32>,
}

#[dotnet_export]
impl Source {
    pub fn items(&self) -> impl Stream<Item = RustResult<u32>> + '_ {
        stream::iter(self.items.iter().map(|x| Ok(*x)))
    }
}

fn main() {}
