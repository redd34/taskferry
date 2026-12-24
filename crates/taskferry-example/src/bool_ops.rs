//! Exports for `BoolElementTests`: `&[bool]` / `Vec<bool>` parameters, returns and stream items.

use futures::{stream, Stream};
use taskferry_core::{RustError, RustResult};
use taskferry_macros::dotnet_export;

/// `bool` slice / `Vec` operations used by `BoolElementTests`.
#[dotnet_export]
#[derive(Default)]
pub struct BoolOps;

#[dotnet_export]
impl BoolOps {
    pub fn new() -> Self {
        Self
    }

    pub fn count_true(&self, flags: &[bool]) -> u32 {
        flags.iter().filter(|&&f| f).count() as u32
    }

    pub fn negate(&self, flags: Vec<bool>) -> Vec<bool> {
        flags.into_iter().map(|f| !f).collect()
    }

    /// `true, false, true, ..` of length `n`; an error above 1000.
    pub fn pattern(&self, n: u32) -> RustResult<Vec<bool>> {
        if n > 1000 {
            return Err(RustError::new(format!("{n} flags is too many")));
        }
        Ok((0..n).map(|i| i % 2 == 0).collect())
    }

    pub fn maybe_negate(&self, flags: Option<Vec<bool>>) -> Option<Vec<bool>> {
        flags.map(|f| self.negate(f))
    }

    /// Borrows the pinned .NET memory across an await.
    pub async fn count_true_async(&self, flags: &[bool]) -> u32 {
        tokio::task::yield_now().await;
        self.count_true(flags)
    }

    /// Runs on the blocking pool: the input is copied (and validated) before the call returns.
    #[taskferry(blocking)]
    pub async fn count_true_blocking(&self, flags: &[bool]) -> u32 {
        self.count_true(flags)
    }

    pub async fn negate_async(&self, flags: Vec<bool>) -> RustResult<Vec<bool>> {
        tokio::task::yield_now().await;
        Ok(self.negate(flags))
    }

    /// `flags` in chunks of `size`.
    pub fn chunks(&self, flags: Vec<bool>, size: u32) -> impl Stream<Item = RustResult<Vec<bool>>> {
        let size = size.max(1) as usize;
        let chunks: Vec<_> = flags.chunks(size).map(|c| Ok(c.to_vec())).collect();
        stream::iter(chunks)
    }
}
