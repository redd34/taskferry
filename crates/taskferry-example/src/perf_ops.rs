//! Minimal-work exports for `HotPathBenchmarks` / `HotPathTests`: they measure the
//! bridge itself, so the Rust bodies do (almost) nothing.

use std::time::Duration;

use futures::{stream, Stream};
use taskferry_core::RustResult;
use taskferry_macros::dotnet_export;

/// Hot-path probes.
#[dotnet_export]
#[derive(Default)]
pub struct PerfOps {}

#[dotnet_export]
impl PerfOps {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn noop(&self) -> u32 {
        1
    }

    /// Completes on its first poll.
    pub async fn noop_async(&self) -> u32 {
        1
    }

    /// Completes on its first poll; unit result.
    pub async fn unit_async(&self) {}

    /// Sleeps `micros`, then returns `value` (for cancellation races).
    pub async fn delayed_echo(&self, value: u32, micros: u64) -> u32 {
        if micros > 0 {
            tokio::time::sleep(Duration::from_micros(micros)).await;
        }
        value
    }

    pub fn str_len(&self, s: &str) -> u64 {
        s.len() as u64
    }

    pub async fn str_len_async(&self, s: &str) -> u64 {
        s.len() as u64
    }

    /// Two borrowed strings plus a slice: exercises the inline pin slots and overflow.
    pub async fn concat_len_async(&self, a: &str, b: &str, c: &[u8], d: &[u8], e: &[u8]) -> u64 {
        (a.len() + b.len() + c.len() + d.len() + e.len()) as u64
    }

    /// Yields `0..count`; every item is ready immediately.
    pub fn range(&self, count: u32) -> impl Stream<Item = RustResult<u32>> {
        stream::iter((0..count).map(Ok))
    }

    /// Yields `0..count`, alternating ready items with ones that need a Tokio yield first.
    pub fn mixed_range(&self, count: u32) -> impl Stream<Item = RustResult<u32>> {
        stream::unfold(0u32, move |i| async move {
            if i >= count {
                return None;
            }
            if i % 2 == 1 {
                tokio::task::yield_now().await;
            }
            Some((Ok(i), i + 1))
        })
    }
}
