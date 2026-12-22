//! On edition 2024 a returned `impl Stream` captures the `&self` lifetime unless it says otherwise.
//! Exported streams must not borrow `self`; methods that are not exported may.

// The macro must not add `use<>` where there is no lifetime to exclude.
#![deny(impl_trait_redundant_captures)]

use std::sync::Arc;

use futures::{Stream, StreamExt, stream};
use taskferry_core::RustResult;
use taskferry_macros::dotnet_export;

/// A bound that names a lifetime but does not borrow from it.
pub trait Tagged<'a>: 'static {}
impl<T: 'static> Tagged<'_> for T {}

#[dotnet_export]
pub fn free(n: u32) -> impl Stream<Item = RustResult<u32>> {
    stream::iter(0..n).map(Ok)
}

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

    pub fn shared(self: Arc<Self>) -> impl Stream<Item = RustResult<u32>> {
        stream::iter(self.items.clone()).map(Ok)
    }

    pub fn tagged(&self) -> impl Stream<Item = RustResult<u32>> + Send + Tagged<'_> {
        stream::iter(self.items.clone()).map(Ok)
    }

    pub fn tagged_elided(&self) -> impl Stream<Item = RustResult<u32>> + Send + Tagged {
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
