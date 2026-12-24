//! Exports for `AsyncCallbackTests`: .NET async delegates that Rust awaits (`AsyncFunc<A, R>`).

use std::time::Duration;

use futures::{stream, Stream, StreamExt};
use taskferry_core::{AsyncFunc, CallbackErrorKind, RustResult};
use taskferry_macros::dotnet_export;

use crate::callback_ops::Pixel;
use crate::func_callback_ops::describe_failure;
use crate::types_ops::{Point, Shape};

/// Awaits .NET async delegates.
#[dotnet_export]
#[derive(Default)]
pub struct AsyncCallbackOps;

#[dotnet_export]
impl AsyncCallbackOps {
    pub fn new() -> Self {
        Self
    }

    /// `f(v)`, started on a Tokio worker (after a timer).
    pub async fn map_async(&self, v: u32, f: AsyncFunc<u32, i32>) -> RustResult<i32> {
        tokio::time::sleep(Duration::from_millis(1)).await;
        Ok(f.call(v).await?)
    }

    /// `f(v)`, started inline on the calling .NET thread (no await before the call).
    pub async fn map_inline(&self, v: u32, f: AsyncFunc<u32, i32>) -> RustResult<i32> {
        Ok(f.call(v).await?)
    }

    /// `f(0) + .. + f(n - 1)`, one call after the other.
    pub async fn sum_async(&self, n: u32, f: AsyncFunc<u32, i64>) -> RustResult<i64> {
        let mut sum = 0;
        for i in 0..n {
            sum += f.call(i).await?;
        }
        Ok(sum)
    }

    /// `f(0) .. f(n - 1)` all started at once, then awaited together; returns their sum.
    pub async fn sum_concurrently(&self, n: u32, f: AsyncFunc<u32, i64>) -> RustResult<i64> {
        let calls: Vec<_> = (0..n).map(|i| f.call(i)).collect();
        let mut sum = 0;
        for result in futures::future::join_all(calls).await {
            sum += result?;
        }
        Ok(sum)
    }

    /// Awaits `f(0) .. f(n - 1)` (`Func<uint, CancellationToken, ValueTask>`); returns `n`.
    pub async fn run_async(&self, n: u32, f: AsyncFunc<u32, ()>) -> RustResult<u32> {
        for i in 0..n {
            f.call(i).await?;
        }
        Ok(n)
    }

    pub async fn check_async(&self, v: u32, f: AsyncFunc<u32, bool>) -> RustResult<bool> {
        Ok(f.call(v).await?)
    }

    /// Passes a borrowed `&str` (`call_str`; only borrowed while the delegate is started).
    pub async fn transform_async(
        &self,
        s: String,
        f: AsyncFunc<String, String>,
    ) -> RustResult<String> {
        Ok(f.call_str(&s).await?)
    }

    pub async fn move_point_async(
        &self,
        p: Point,
        by: f64,
        f: AsyncFunc<(Point, f64), Point>,
    ) -> RustResult<Point> {
        Ok(f.call((p, by)).await?)
    }

    /// An enum result (validated: an undefined value is an error).
    pub async fn next_shape_async(
        &self,
        s: Shape,
        f: AsyncFunc<Shape, Shape>,
    ) -> RustResult<Shape> {
        Ok(f.call(s).await?)
    }

    /// A record holding an enum.
    pub async fn make_pixel_async(&self, f: AsyncFunc<(), Pixel>) -> RustResult<Pixel> {
        Ok(f.invoke().await?)
    }

    pub async fn maybe_async(
        &self,
        v: u32,
        f: AsyncFunc<u32, Option<u32>>,
    ) -> RustResult<Option<u32>> {
        Ok(f.call(v).await?)
    }

    pub async fn maybe_name_async(
        &self,
        v: u32,
        f: AsyncFunc<u32, Option<String>>,
    ) -> RustResult<Option<String>> {
        Ok(f.call(v).await?)
    }

    pub async fn values_async(&self, n: u32, f: AsyncFunc<u32, Vec<u32>>) -> RustResult<Vec<u32>> {
        Ok(f.call(n).await?)
    }

    pub async fn words_async(
        &self,
        n: u32,
        f: AsyncFunc<u32, Vec<String>>,
    ) -> RustResult<Vec<String>> {
        Ok(f.call(n).await?)
    }

    /// What Rust saw: `ok:<value>`, or `<kind>:<message>` (`exception`, `cancelled`, `invalid`).
    pub async fn checked_async(&self, v: u32, f: AsyncFunc<u32, u32>) -> String {
        match f.call(v).await {
            Ok(r) => format!("ok:{r}"),
            Err(e) => {
                let kind = match e.kind {
                    CallbackErrorKind::Exception => "exception",
                    CallbackErrorKind::Cancelled => "cancelled",
                    _ => "invalid",
                };
                format!("{kind}:{}", e.message)
            }
        }
    }

    /// How a call of `f` failed (see `describe_failure`); empty if it did not.
    pub async fn describe_failure_async(&self, f: AsyncFunc<(), ()>) -> Vec<String> {
        describe_failure(f.invoke().await)
    }

    /// `f(v)`, or `None` without a delegate.
    pub async fn maybe_map_async(
        &self,
        v: u32,
        f: Option<AsyncFunc<u32, u32>>,
    ) -> RustResult<Option<u32>> {
        tokio::task::yield_now().await;
        match f {
            Some(f) => Ok(Some(f.call(v).await?)),
            None => Ok(None),
        }
    }

    /// Maps `0..n` through `f` as a stream, one awaited call per item; the stream owns the delegate.
    pub fn mapped(&self, n: u32, f: AsyncFunc<u32, u32>) -> impl Stream<Item = RustResult<u32>> {
        stream::iter(0..n).then(move |i| {
            let call = f.call(i);
            async move { Ok(call.await?) }
        })
    }

    /// A synchronous method: starts `f(v)` and leaves it to a Tokio task (fire and forget).
    pub fn start_detached(&self, v: u32, f: AsyncFunc<u32, ()>) {
        let call = f.call(v);
        taskferry_core::runtime::runtime().spawn(async move {
            let _ = call.await;
        });
    }
}

/// An `AsyncFunc` parameter on a free function: `f(f(v))`.
#[dotnet_export]
pub async fn apply_twice_async(v: u32, f: AsyncFunc<u32, u32>) -> RustResult<u32> {
    let once = f.call(v).await?;
    Ok(f.call(once).await?)
}
