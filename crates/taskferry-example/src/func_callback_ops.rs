//! Exports for `FuncCallbackTests`: .NET delegates that return values to Rust (`Func<A, R>`).

use std::time::Duration;

use futures::{stream, Stream, StreamExt};
use taskferry_core::{CallbackError, CallbackErrorKind, Func, RustError, RustResult};
use taskferry_macros::dotnet_export;

use crate::callback_ops::Pixel;
use crate::types_ops::{Point, Shape};

/// The `Display` text of a failed call, then its .NET stack trace if Rust got one.
pub(crate) fn describe_failure<T>(result: Result<T, CallbackError>) -> Vec<String> {
    let Err(e) = result else { return Vec::new() };
    let trace = e.stack_trace().map(str::to_owned);
    std::iter::once(e.to_string()).chain(trace).collect()
}

/// Calls into .NET delegates that return values.
#[dotnet_export]
#[derive(Default)]
pub struct FuncOps;

#[dotnet_export]
impl FuncOps {
    pub fn new() -> Self {
        Self
    }

    /// `f(0) + .. + f(n - 1)`, inline on the calling .NET thread; the first failed call is the error.
    pub fn sum_mapped(&self, n: u32, f: Func<u32, i32>) -> RustResult<i64> {
        (0..n).try_fold(0i64, |sum, i| Ok(sum + i64::from(f.call(i)?)))
    }

    /// How many of `0..n` satisfy `pred`.
    pub fn count_matching(&self, n: u32, pred: Func<u32, bool>) -> RustResult<u32> {
        let mut count = 0;
        for i in 0..n {
            count += u32::from(pred.call(i)?);
        }
        Ok(count)
    }

    /// A record argument and a record result.
    pub fn move_point(&self, p: Point, by: f64, f: Func<(Point, f64), Point>) -> RustResult<Point> {
        Ok(f.call((p, by))?)
    }

    /// An enum argument and an enum result (validated: an undefined value is an error).
    pub fn next_shape(&self, shape: Shape, f: Func<Shape, Shape>) -> RustResult<Shape> {
        Ok(f.call(shape)?)
    }

    /// A record holding an enum, returned from .NET (validated field by field).
    pub fn make_pixel(&self, f: Func<(), Pixel>) -> RustResult<Pixel> {
        Ok(f.invoke()?)
    }

    pub fn transform(&self, s: String, f: Func<String, String>) -> RustResult<String> {
        Ok(f.call(s)?)
    }

    /// Passes a borrowed `&str` (`call_str`) and returns the delegate's string.
    pub fn transform_str(&self, s: &str, f: Func<String, String>) -> RustResult<String> {
        Ok(f.call_str(s)?)
    }

    /// Two arguments and a string result: `"<f(a, b)>"` with Rust's own suffix.
    pub fn format_pair(&self, a: i64, b: bool, f: Func<(i64, bool), String>) -> RustResult<String> {
        Ok(format!("{}|rust", f.call((a, b))?))
    }

    /// What Rust saw: `ok:<value>` or `<kind>:<message>`, so .NET can check the error itself.
    pub fn checked_call(&self, v: u32, f: Func<u32, u32>) -> String {
        match f.call(v) {
            Ok(r) => format!("ok:{r}"),
            Err(e) if e.kind == CallbackErrorKind::Exception => format!("exception:{}", e.message),
            Err(e) => format!("invalid:{}", e.message),
        }
    }

    /// An `Action` whose exception still reaches Rust (`Func<A, ()>`): returns how many calls threw.
    pub fn count_failures(&self, n: u32, f: Func<u32, ()>) -> u32 {
        (0..n).filter(|&i| f.call(i).is_err()).count() as u32
    }

    /// How a call of `f` failed (see `describe_failure`); empty if it did not.
    pub fn describe_failure(&self, f: Func<(), ()>) -> Vec<String> {
        describe_failure(f.invoke())
    }

    /// Calls `f` on a Tokio worker (after a timer), `n` times.
    pub async fn sum_mapped_async(&self, n: u32, f: Func<u32, i32>) -> RustResult<i64> {
        tokio::time::sleep(Duration::from_millis(1)).await;
        let mut sum = 0i64;
        for i in 0..n {
            sum += i64::from(f.call(i)?);
            if i % 16 == 0 {
                tokio::task::yield_now().await;
            }
        }
        Ok(sum)
    }

    /// Calls `f` with every value in `0..total` from `workers` blocking-pool threads at once
    /// (they meet at a barrier first) and returns the sum of the results.
    pub async fn fan_out_async(
        &self,
        f: Func<u32, u32>,
        total: u32,
        workers: u32,
    ) -> RustResult<u64> {
        if workers == 0 || total.checked_rem(workers) != Some(0) {
            return Err(RustError::new("total must be a multiple of workers"));
        }
        let per = total / workers;
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(workers as usize));
        let tasks: Vec<_> = (0..workers)
            .map(|w| {
                let f = f.clone();
                let barrier = barrier.clone();
                tokio::task::spawn_blocking(move || {
                    barrier.wait();
                    (0..per).try_fold(0u64, |sum, i| {
                        Ok::<_, RustError>(sum + u64::from(f.call(w * per + i)?))
                    })
                })
            })
            .collect();
        let mut sum = 0;
        for task in tasks {
            sum += task.await??;
        }
        Ok(sum)
    }

    /// The `Some` values of `f(0) .. f(n - 1)` (`Func<uint, uint?>`).
    pub fn filter_map(&self, n: u32, f: Func<u32, Option<u32>>) -> RustResult<Vec<u32>> {
        (0..n)
            .filter_map(|i| f.call(i).transpose())
            .collect::<Result<_, _>>()
            .map_err(Into::into)
    }

    /// Echoes an `Option<bool>` (`bool?`).
    pub fn maybe_flag(&self, f: Func<(), Option<bool>>) -> RustResult<Option<bool>> {
        Ok(f.invoke()?)
    }

    /// Echoes an `Option<String>` (`string?`).
    pub fn maybe_name(&self, v: u32, f: Func<u32, Option<String>>) -> RustResult<Option<String>> {
        Ok(f.call(v)?)
    }

    /// Echoes an `Option<Shape>` (validated when `Some`).
    pub fn maybe_shape(
        &self,
        s: Shape,
        f: Func<Shape, Option<Shape>>,
    ) -> RustResult<Option<Shape>> {
        Ok(f.call(s)?)
    }

    /// Echoes an `Option` of a record holding an enum.
    pub fn maybe_pixel(&self, f: Func<(), Option<Pixel>>) -> RustResult<Option<Pixel>> {
        Ok(f.invoke()?)
    }

    /// Echoes `f(n)` (`ReadOnlyMemory<uint>`), copied into a Rust `Vec`.
    pub fn values(&self, n: u32, f: Func<u32, Vec<u32>>) -> RustResult<Vec<u32>> {
        Ok(f.call(n)?)
    }

    /// Echoes `f()` (`ReadOnlyMemory<bool>`; every byte validated as 0 / 1).
    pub fn flags(&self, f: Func<(), Vec<bool>>) -> RustResult<Vec<bool>> {
        Ok(f.invoke()?)
    }

    /// Echoes records holding enums (every element validated).
    pub fn pixels(&self, f: Func<(), Vec<Pixel>>) -> RustResult<Vec<Pixel>> {
        Ok(f.invoke()?)
    }

    /// Echoes enums (every element validated).
    pub fn shapes(&self, f: Func<(), Vec<Shape>>) -> RustResult<Vec<Shape>> {
        Ok(f.invoke()?)
    }

    /// Echoes an `Option<Vec<f64>>` (`ReadOnlyMemory<double>?`).
    pub fn maybe_doubles(&self, f: Func<(), Option<Vec<f64>>>) -> RustResult<Option<Vec<f64>>> {
        Ok(f.invoke()?)
    }

    /// Echoes `f(n)` (`string[]`).
    pub fn words(&self, n: u32, f: Func<u32, Vec<String>>) -> RustResult<Vec<String>> {
        Ok(f.call(n)?)
    }

    /// Sums the lengths of `f(0) .. f(n - 1)`, called on a Tokio worker.
    pub async fn total_len_async(&self, n: u32, f: Func<u32, Vec<u32>>) -> RustResult<u64> {
        tokio::time::sleep(Duration::from_millis(1)).await;
        let mut total = 0;
        for i in 0..n {
            total += f.call(i)?.len() as u64;
        }
        Ok(total)
    }

    /// `f(v)`, or `None` without a delegate (`Func<uint, uint>?`).
    pub fn maybe_map(&self, v: u32, f: Option<Func<u32, u32>>) -> RustResult<Option<u32>> {
        Ok(f.map(|f| f.call(v)).transpose()?)
    }

    /// Maps `0..n` through `f` on Tokio as a stream; the stream owns the delegate.
    pub fn mapped(&self, n: u32, f: Func<u32, u32>) -> impl Stream<Item = RustResult<u32>> {
        stream::iter(0..n).then(move |i| {
            let f = f.clone();
            async move {
                tokio::task::yield_now().await;
                Ok(f.call(i)?)
            }
        })
    }
}

/// A `Func` parameter on a free function: `f(f(v))`.
#[dotnet_export]
pub fn apply_twice(v: u32, f: Func<u32, u32>) -> RustResult<u32> {
    Ok(f.call(f.call(v)?)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{align_of, offset_of, size_of};
    use taskferry_core::callback::FfiTuple2;
    use taskferry_core::{CallbackArg, FfiOption};

    /// Must match `FuncCallbackTests.LayoutParity` (the generated C# argument structs, `FfiOption<Pixel>`).
    #[test]
    fn func_layouts() {
        type Moved = <(Point, f64) as CallbackArg>::Ffi;
        assert_eq!(size_of::<Moved>(), 24);
        assert_eq!(offset_of!(FfiTuple2<Point, f64>, 1), 16);
        type Pair = <(i64, bool) as CallbackArg>::Ffi;
        assert_eq!(
            size_of::<Pair>(),
            9usize.next_multiple_of(align_of::<f64>())
        );
        // `Func<(), Option<Pixel>>` writes an `FfiOption<Pixel>`: the tag, then the record at f64 alignment.
        let a = align_of::<f64>();
        assert_eq!(offset_of!(FfiOption<Pixel>, value), a);
        assert_eq!(size_of::<FfiOption<Pixel>>(), a + size_of::<Pixel>());
    }
}
