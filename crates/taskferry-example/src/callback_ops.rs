//! Exports for `CallbackTests` and `StringAndEnumSurfaceTests`: .NET delegates called from
//! Rust, string-array parameters, enums inside records and enum slices.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use futures::{stream, Stream, StreamExt};
use taskferry_core::{Callback, RustError, RustResult};
use taskferry_macros::dotnet_export;

use crate::types_ops::{Point, Shape};

/// A record holding an enum (validated when it comes from .NET).
#[dotnet_export]
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pixel {
    pub at: Point,
    pub shape: Shape,
    pub weight: u16,
}

/// Callbacks into .NET.
#[dotnet_export]
#[derive(Default)]
pub struct CallbackOps {
    stored: Mutex<Option<Callback<u32>>>,
    /// Calls of `call_thrice_async` that returned (whatever the delegate did).
    returned: AtomicU32,
}

#[dotnet_export]
impl CallbackOps {
    pub fn new() -> Self {
        Self::default()
    }

    /// Calls `cb` with `0..n`, inline on the calling .NET thread.
    pub fn count_to(&self, n: u32, cb: Callback<u32>) {
        (0..n).for_each(|i| cb.call(i));
    }

    /// Calls `cb` with every value in `0..total` from `workers` threads of Tokio's blocking
    /// pool and returns once every call has returned. The workers meet at a barrier first,
    /// so they are provably concurrent on `workers` distinct threads (Tokio's async workers
    /// could legitimately run short tasks one after another on a single thread).
    pub async fn fan_out_async(
        &self,
        cb: Callback<u32>,
        total: u32,
        workers: u32,
    ) -> RustResult<u32> {
        if workers == 0 || total.checked_rem(workers) != Some(0) {
            return Err(RustError::new("total must be a multiple of workers"));
        }
        let per = total / workers;
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(workers as usize));
        let tasks: Vec<_> = (0..workers)
            .map(|w| {
                let cb = cb.clone();
                let barrier = barrier.clone();
                tokio::task::spawn_blocking(move || {
                    barrier.wait();
                    for i in 0..per {
                        cb.call(w * per + i);
                    }
                })
            })
            .collect();
        for task in tasks {
            task.await?;
        }
        Ok(total)
    }

    /// Keeps `cb` until `clear` (or until the object is freed).
    pub fn store(&self, cb: Callback<u32>) {
        *self.stored.lock().unwrap() = Some(cb);
    }

    /// Calls the stored callback, if any, from a Tokio worker after `millis`.
    pub fn fire_later(&self, value: u32, millis: u64) -> bool {
        let Some(cb) = self.stored.lock().unwrap().clone() else {
            return false;
        };
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(millis)).await;
            cb.call(value);
        });
        true
    }

    pub fn clear(&self) {
        // Dropped outside the lock: the release runs .NET code.
        let cb = self.stored.lock().unwrap().take();
        drop(cb);
    }

    /// Passes a borrowed UTF-8 string.
    pub fn greet(&self, name: &str, cb: Callback<String>) {
        cb.call_str(&format!("Hello, {name}!"));
    }

    /// A record holding an enum, an enum and a bool.
    pub fn describe(&self, p: Pixel, cb: Callback<(Pixel, Shape, bool)>) {
        cb.call((p, p.shape, p.weight > 0));
    }

    pub fn pair(&self, cb: Callback<(i64, String)>) {
        cb.call((-7, "seven".to_owned()));
    }

    /// Two delegates in one call: a null second one must not strand the first.
    pub async fn both_async(&self, first: Callback<u32>, second: Callback<()>) {
        first.call(1);
        second.invoke();
    }

    pub fn tick(&self, times: u32, cb: Callback<()>) {
        (0..times).for_each(|_| cb.invoke());
    }

    /// Calls `cb(0)`, `cb(1)`, `cb(2)` on a Tokio worker; returns how many calls returned.
    pub async fn call_thrice_async(&self, cb: Callback<i32>) -> u32 {
        tokio::time::sleep(Duration::from_millis(1)).await;
        for i in 0..3 {
            cb.call(i);
            self.returned.fetch_add(1, Ordering::SeqCst);
        }
        self.returned.swap(0, Ordering::SeqCst)
    }

    /// Reports each item to `progress` before yielding it; the stream owns the callback.
    pub fn with_progress(
        &self,
        n: u32,
        progress: Callback<u32>,
    ) -> impl Stream<Item = RustResult<u32>> {
        stream::iter(0..n).then(move |i| {
            let progress = progress.clone();
            async move {
                tokio::task::yield_now().await;
                progress.call(i);
                Ok(i)
            }
        })
    }

    /// Calls `cb`, if there is one, with `0..n` and returns the number of calls; `n == 0` is an error.
    pub fn maybe_count_to(&self, n: u32, cb: Option<Callback<u32>>) -> RustResult<u32> {
        if n == 0 {
            return Err(RustError::new("nothing to count"));
        }
        let Some(cb) = cb else { return Ok(0) };
        (0..n).for_each(|i| cb.call(i));
        Ok(n)
    }

    /// An optional delegate next to a required one; returns whether there was a first one.
    pub async fn maybe_first_async(
        &self,
        first: Option<Callback<u32>>,
        second: Callback<()>,
    ) -> bool {
        tokio::task::yield_now().await;
        if let Some(first) = &first {
            first.call(1);
        }
        second.invoke();
        first.is_some()
    }

    /// `with_progress` with an optional `progress`.
    pub fn maybe_progress(
        &self,
        n: u32,
        progress: Option<Callback<u32>>,
    ) -> impl Stream<Item = RustResult<u32>> {
        stream::iter(0..n)
            .inspect(move |&i| {
                if let Some(progress) = &progress {
                    progress.call(i);
                }
            })
            .map(Ok)
    }

    /// Returns an error before using the callback (it must still be released).
    pub fn fail_with(&self, _cb: Callback<u32>, message: String) -> RustResult<u32> {
        Err(RustError::new(message))
    }
}

/// String arrays and enums in records / slices.
#[dotnet_export]
#[derive(Default)]
pub struct SurfaceOps;

#[dotnet_export]
impl SurfaceOps {
    pub fn new() -> Self {
        Self
    }

    pub fn join(&self, parts: &[&str], sep: &str) -> String {
        parts.join(sep)
    }

    pub fn total_len(&self, words: Vec<String>) -> usize {
        words.iter().map(String::len).sum()
    }

    pub async fn join_async(&self, parts: &[&str]) -> String {
        tokio::task::yield_now().await;
        parts.concat()
    }

    pub async fn upper_all_async(&self, words: Vec<String>) -> Vec<String> {
        tokio::task::yield_now().await;
        words.iter().map(|w| w.to_uppercase()).collect()
    }

    /// Streams `words` back (an owned string-array parameter on a stream).
    pub fn echo_words(&self, words: Vec<String>) -> impl Stream<Item = RustResult<String>> {
        stream::iter(words.into_iter().map(Ok))
    }

    /// Total number of sides; an out-of-range value anywhere is an error.
    pub fn sides(&self, shapes: &[Shape]) -> u32 {
        shapes
            .iter()
            .map(|s| match s {
                Shape::Circle => 0,
                Shape::Square => 4,
                Shape::Triangle => 3,
            })
            .sum()
    }

    pub fn reversed_shapes(&self, shapes: Vec<Shape>) -> Vec<Shape> {
        shapes.into_iter().rev().collect()
    }

    pub async fn shapes_async(&self, shapes: &[Shape]) -> Vec<Shape> {
        tokio::task::yield_now().await;
        shapes.to_vec()
    }

    pub fn heaviest(&self, pixels: &[Pixel]) -> RustResult<Pixel> {
        pixels
            .iter()
            .copied()
            .max_by_key(|p| p.weight)
            .ok_or_else(|| RustError::new("no pixels"))
    }

    pub fn reshape(&self, p: Pixel, shape: Shape) -> Pixel {
        Pixel { shape, ..p }
    }

    pub fn pixels(&self, n: u16) -> Vec<Pixel> {
        (0..n)
            .map(|i| Pixel {
                at: Point {
                    x: f64::from(i),
                    y: 0.0,
                },
                shape: if i % 2 == 0 {
                    Shape::Square
                } else {
                    Shape::Triangle
                },
                weight: i,
            })
            .collect()
    }

    pub fn maybe_pixel(&self, p: Option<Pixel>) -> Option<Pixel> {
        p.map(|p| Pixel {
            weight: p.weight + 1,
            ..p
        })
    }
}

/// A callback parameter on a free function.
#[dotnet_export]
pub fn call_back_with(value: u32, cb: Callback<u32>) -> u32 {
    cb.call(value);
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    /// Must match `StringAndEnumSurfaceTests.PixelLayoutParity`.
    #[test]
    fn pixel_layout() {
        // Point (two f64), then u8 + u16; padded to f64 alignment (4 on 32-bit x86 outside Windows).
        let a = std::mem::align_of::<f64>();
        assert_eq!(size_of::<Pixel>(), 20usize.next_multiple_of(a));
        assert_eq!(offset_of!(Pixel, shape), 16);
        assert_eq!(offset_of!(Pixel, weight), 18);
    }

    /// Must match `CallbackTests.LayoutParity` (the generated C# argument structs).
    #[test]
    fn callback_arg_layouts() {
        use taskferry_core::callback::{FfiTuple2, FfiTuple3};
        use taskferry_core::{CallbackArg, FfiReadOnlySlice};
        let a = std::mem::align_of::<f64>();
        let p = size_of::<usize>();
        let pixel = size_of::<Pixel>();
        type Described = <(Pixel, Shape, bool) as CallbackArg>::Ffi;
        assert_eq!(size_of::<Described>(), (pixel + 2).next_multiple_of(a));
        assert_eq!(offset_of!(FfiTuple3<Pixel, Shape, u8>, 1), pixel);
        assert_eq!(offset_of!(FfiTuple3<Pixel, Shape, u8>, 2), pixel + 1);
        // i64 then a borrowed string (2 pointers).
        type Pair = <(i64, String) as CallbackArg>::Ffi;
        assert_eq!(size_of::<Pair>(), 8 + 2 * p);
        assert_eq!(offset_of!(FfiTuple2<i64, FfiReadOnlySlice<u8>>, 1), 8);
    }

    #[test]
    fn pixels_with_invalid_shapes_are_rejected() {
        use taskferry_core::{FfiReadOnlySlice, FfiValue};
        let pixel = Pixel {
            at: Point { x: 0.0, y: 0.0 },
            shape: Shape::Circle,
            weight: 1,
        };
        // Raw storage for two pixels, as .NET memory would be (8-byte aligned).
        let mut raw = [0u64; 6];
        let base = raw.as_mut_ptr().cast::<Pixel>();
        // SAFETY: `raw` is 48 bytes, 8-byte aligned: room for two `Pixel`s. The second one's
        // `shape` byte (offset 16) is then overwritten with a value `Shape` has no variant for;
        // the storage is never read as `Pixel` except through validation.
        unsafe {
            base.write(pixel);
            base.add(1).write(pixel);
            base.add(1).cast::<u8>().add(16).write(2);
        }
        let slice = FfiReadOnlySlice {
            ptr: base.cast_const(),
            len: 2,
        };
        // SAFETY: the slice points to two live, aligned, initialized `Pixel`-sized elements.
        let err = unsafe { slice.borrow_valid(&()) }.unwrap_err();
        assert!(
            err.message.contains("not a valid `Shape`"),
            "{}",
            err.message
        );
        let first = FfiReadOnlySlice {
            ptr: base.cast_const(),
            len: 1,
        };
        // SAFETY: as above, for the first (valid) element only.
        assert_eq!(*unsafe { first.borrow_valid(&()) }.unwrap(), [pixel]);
        // SAFETY: a record passed by value.
        let by_value = unsafe { Pixel::from_ffi(std::mem::MaybeUninit::new(pixel)) };
        assert_eq!(by_value.unwrap(), pixel);
    }
}
