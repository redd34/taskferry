use std::pin::Pin;

use futures::stream::BoxStream;
use futures::Stream;
use taskferry_core::RustResult;
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub fn pinned() -> Pin<Box<dyn Stream<Item = RustResult<u32>> + Send>> {
    Box::pin(futures::stream::empty())
}

#[dotnet_export]
pub fn boxed() -> BoxStream<'static, RustResult<u32>> {
    Box::pin(futures::stream::empty())
}

fn main() {}
