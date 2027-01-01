//! On edition 2024 a returned `impl Stream` captures the `&self` lifetime unless it says otherwise.
//! Exported streams must not borrow `self`; methods that are not exported may.

// The macro must not add captures the user could not see.
#![deny(impl_trait_redundant_captures)]
// Some signatures below leave a trait's lifetime parameter out on purpose; Rust 1.85 does not know the lint.
#![allow(unknown_lints, mismatched_lifetime_syntaxes)]

use std::sync::Arc;

use futures::{Stream, StreamExt, stream};
use taskferry_core::{AsyncFunc, RustResult};
use taskferry_macros::dotnet_export;

/// A bound that names a lifetime but does not borrow from it.
pub trait Tagged<'a>: 'static {}
impl<T: 'static> Tagged<'_> for T {}

pub trait Loose<'a> {}
impl<T> Loose<'_> for T {}

pub mod own {
    pub trait Stream<'a>: futures::Stream + Send + 'static {}
    impl<T: futures::Stream + Send + 'static> Stream<'_> for T {}
}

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

    pub fn higher_ranked(&self) -> impl Stream<Item = RustResult<u32>> + for<'a> Loose<'a> {
        stream::iter(self.items.clone()).map(Ok)
    }

    /// The caller's own trait, which happens to be called `Stream`.
    pub fn own_trait(&self) -> impl own::Stream<Item = RustResult<u32>> {
        stream::iter(self.items.clone()).map(Ok)
    }

    pub fn from_helper(&self) -> impl Stream<Item = RustResult<u32>> {
        self.owning_helper()
    }

    /// As docs/TROUBLESHOOTING.md says to write it.
    fn owning_helper(&self) -> impl Stream<Item = RustResult<u32>> + 'static {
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

/// Copied to .NET with every stream item that holds one.
#[dotnet_export(data)]
#[derive(Clone)]
pub struct Batch {
    items: Vec<u32>,
    urgent: Option<Vec<bool>>,
}

/// Streams of an object behind a lock, which is held only while the stream is created.
#[dotnet_export(mutable)]
pub struct Queue {
    items: Vec<u32>,
}

#[dotnet_export]
impl Queue {
    pub fn peek(&self) -> impl Stream<Item = RustResult<u32>> {
        stream::iter(self.items.clone()).map(Ok)
    }

    pub fn drain(&mut self) -> impl Stream<Item = RustResult<u32>> + Send {
        stream::iter(std::mem::take(&mut self.items)).map(Ok)
    }

    pub async fn push_checked(
        &mut self,
        batches: &[Batch],
        check: AsyncFunc<u32, bool>,
    ) -> RustResult<Option<Batch>> {
        for item in batches.iter().flat_map(|b| &b.items) {
            if check.call(*item).await? {
                self.items.push(*item);
            }
        }
        Ok(batches.last().cloned())
    }

    pub fn batches(
        &mut self,
        first: Batch,
        urgent: AsyncFunc<u32, Option<Vec<bool>>>,
    ) -> impl Stream<Item = RustResult<Batch>> {
        let items = std::mem::take(&mut self.items);
        let rest = stream::iter(items).then(move |item| {
            let urgent = urgent.call(item);
            async move {
                let (items, urgent) = (vec![item], urgent.await?);
                Ok(Batch { items, urgent })
            }
        });
        stream::iter([Ok(first)]).chain(rest)
    }
}

fn main() {
    let source = Source { items: vec![1, 2] };
    drop(source.private_borrow());
    drop(source.skipped_borrow());
}
