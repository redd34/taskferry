//! On edition 2024 a returned `impl Stream` captures the `&self` lifetime unless it says otherwise.
//! Exported streams must not borrow `self`; methods that are not exported may.

use futures::{Stream, StreamExt, stream};
use taskferry_core::RustResult;
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct Source {
    items: Vec<u32>,
}

#[dotnet_export]
impl Source {
    pub fn plain(&self) -> impl Stream<Item = RustResult<u32>> {
        stream::iter(self.items.clone()).map(Ok)
    }

    pub fn with_send(&self) -> impl Stream<Item = RustResult<u32>> + Send {
        stream::iter(self.items.clone()).map(Ok)
    }

    fn private_borrow(&self) -> impl Stream<Item = RustResult<u32>> {
        stream::iter(self.items.iter().map(|x| Ok(*x)))
    }

    #[taskferry(skip)]
    pub fn skipped_borrow(&self) -> impl Stream<Item = RustResult<u32>> {
        stream::iter(self.items.iter().map(|x| Ok(*x)))
    }
}

fn main() {
    let source = Source { items: vec![1, 2] };
    drop(source.private_borrow());
    drop(source.skipped_borrow());
}
