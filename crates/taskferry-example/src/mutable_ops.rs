//! Exports for `MutableObjectTests`: a `#[dotnet_export(mutable)]` struct with plain fields
//! (no interior mutability) mutated through `&mut self`, sync and async.

use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use futures::{stream, Stream};
use taskferry_core::{AsyncFunc, Callback, RustResult};
use taskferry_macros::dotnet_export;

/// Live `Tally` values (incremented on creation, decremented on drop).
static LIVE_TALLIES: AtomicI64 = AtomicI64::new(0);

/// Values for [`Tally::push_batch`], and what it added.
#[dotnet_export(data)]
pub struct Batch {
    pub values: Vec<i64>,
    pub label: Option<String>,
}

/// A running total. Every exported method takes the object's lock for the whole call.
#[dotnet_export(mutable)]
pub struct Tally {
    values: Vec<i64>,
    total: i64,
}

impl Tally {
    fn with(values: Vec<i64>) -> Self {
        LIVE_TALLIES.fetch_add(1, Ordering::Relaxed);
        Tally {
            total: values.iter().sum(),
            values,
        }
    }

    fn add(&mut self, value: i64) -> i64 {
        self.values.push(value);
        self.total += value;
        self.total
    }
}

impl Drop for Tally {
    fn drop(&mut self) {
        LIVE_TALLIES.fetch_sub(1, Ordering::Relaxed);
    }
}

#[dotnet_export]
impl Tally {
    pub fn new() -> Self {
        Tally::with(Vec::new())
    }

    /// Adds `value`; returns the new total.
    pub fn push(&mut self, value: i64) -> i64 {
        self.add(value)
    }

    pub fn total(&self) -> i64 {
        self.total
    }

    pub fn count(&self) -> u32 {
        self.values.len() as u32
    }

    pub fn values(&self) -> Vec<i64> {
        self.values.clone()
    }

    /// Async `&self` on a mutable object (locked like every other method).
    pub async fn total_later(&self, delay_ms: u64) -> i64 {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        self.total
    }

    /// Reads the total, waits (yields for 0) and writes it back plus `value`: without the
    /// lock concurrent calls would lose updates. Returns the new total.
    pub async fn push_later(&mut self, value: i64, delay_ms: u64) -> i64 {
        let total = self.total;
        if delay_ms == 0 {
            tokio::task::yield_now().await;
        } else {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        }
        self.values.push(value);
        self.total = total + value;
        self.total
    }

    /// Adds every value of `batch` that `map` returns: a data struct both ways and a .NET async
    /// delegate, awaited while holding the lock. Nothing is added if a call of `map` fails.
    pub async fn push_batch(
        &mut self,
        mut batch: Batch,
        map: AsyncFunc<i64, Option<i64>>,
    ) -> RustResult<Batch> {
        let mut mapped = Vec::new();
        for v in batch.values {
            mapped.extend(map.call(v).await?);
        }
        for v in &mapped {
            self.add(*v);
        }
        batch.values = mapped;
        Ok(batch)
    }

    /// Holds the lock for `millis` (cancellable while it waits).
    pub async fn hold(&mut self, millis: u64) {
        tokio::time::sleep(Duration::from_millis(millis)).await;
    }

    /// Calls `cb` with the new total while still holding the lock.
    pub fn push_with(&mut self, value: i64, cb: Callback<i64>) -> i64 {
        let total = self.add(value);
        cb.call(total);
        total
    }

    /// `push_with` from an async method (its first poll runs on the calling thread).
    pub async fn push_with_later(&mut self, value: i64, cb: Callback<i64>) -> i64 {
        tokio::task::yield_now().await;
        let total = self.add(value);
        cb.call(total);
        total
    }

    /// Calls `cb` with the total from a `&self` method.
    pub fn read_with(&self, cb: Callback<i64>) {
        cb.call(self.total);
    }

    /// CPU-bound work on Tokio's blocking pool with exclusive access: squares every value.
    #[taskferry(blocking)]
    pub async fn square_all(&mut self) -> i64 {
        for v in &mut self.values {
            *v *= *v;
        }
        self.total = self.values.iter().sum();
        self.total
    }

    /// Moves the values out into a stream (the lock is held while the stream is created).
    pub fn drain(&mut self) -> impl Stream<Item = RustResult<i64>> + Send + 'static {
        self.total = 0;
        stream::iter(std::mem::take(&mut self.values).into_iter().map(Ok))
    }

    /// A new, independent object with the same values (mutable objects return by value).
    pub fn snapshot(&self) -> Self {
        Tally::with(self.values.clone())
    }
}

#[dotnet_export(class = "MutableFunctions")]
pub fn live_tallies() -> i64 {
    LIVE_TALLIES.load(Ordering::Relaxed)
}
