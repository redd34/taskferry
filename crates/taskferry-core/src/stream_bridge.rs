//! Pull-based stream cursor backing `IAsyncEnumerable<T>`: .NET asks for one
//! item at a time, so a slow consumer applies backpressure for free.
//!
//! Each pull resolves an `FfiOutcome<T>`: ok = item, `CODE_END_OF_STREAM` = done,
//! `CODE_CANCELLED` = cancelled, anything else = stream error.

use std::ffi::c_void;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use futures::{Stream, StreamExt};
use tokio::sync::Mutex;

use crate::memory::{
    FfiOutcome, IntoFfi, RustError, RustResult, CODE_CANCELLED, CODE_END_OF_STREAM, CODE_PANIC,
};
use crate::panic::{catch, catch_future, guarded_drop};
use crate::runtime::{enter, CancellationToken};
use crate::task_bridge::{spawn_task_with, CompletionCallback, CompletionGuard};

type BoxStream<T> = Pin<Box<dyn Stream<Item = RustResult<T>> + Send>>;

/// Item-type-erased cursor operations, so the exported functions are not generic.
trait Cursor: Send + Sync {
    fn spawn_next(self: Arc<Self>, state: *mut c_void, callback: CompletionCallback);
    fn spawn_next_batch(
        self: Arc<Self>,
        buf: *mut c_void,
        max: usize,
        state: *mut c_void,
        callback: CompletionCallback,
    );
    fn cancel(&self);
}

struct Slot<T> {
    /// `None` once finished, cancelled or freed (the stream is dropped eagerly).
    stream: Option<BoxStream<T>>,
    /// An error a batch pull polled after it already had items; the next pull reports it.
    stash: Option<RustError>,
}

struct TypedCursor<T> {
    slot: Mutex<Slot<T>>,
    token: CancellationToken,
}

/// Raw .NET buffer pointer moved into a pull's task. A method (not a field access) reads it,
/// so closures capture the whole `Send` wrapper.
struct SendPtr<P>(*mut P);
// SAFETY: the pointee is a .NET-owned buffer that .NET does not touch until the pull's
// callback has fired, so only one thread accesses it at a time.
unsafe impl<P> Send for SendPtr<P> {}
impl<P> SendPtr<P> {
    fn get(&self) -> *mut P {
        self.0
    }
}

impl<T> TypedCursor<T> {
    /// Turns a polled item into the pull's result, dropping the stream once it is done.
    fn settle(slot: &mut Slot<T>, item: Option<RustResult<T>>) -> RustResult<T> {
        match item {
            Some(Ok(value)) => Ok(value),
            Some(Err(e)) => {
                // Cancelled or panicked: drop the stream, later pulls end. `take` first, so
                // a panicking `Drop` still leaves the slot empty.
                if e.code == CODE_CANCELLED || e.code == CODE_PANIC {
                    drop(slot.stream.take());
                }
                Err(e)
            }
            None => {
                drop(slot.stream.take());
                Err(RustError::end_of_stream())
            }
        }
    }

    /// One poll with a no-op waker: `None` while the stream is pending. A panic in the stream
    /// unwinds out of here: callers catch it and drop the stream.
    fn poll_uncaught(&self, slot: &mut Slot<T>) -> Option<Option<RustResult<T>>> {
        if let Some(e) = slot.stash.take() {
            return Some(Some(Err(e)));
        }
        match slot.stream.as_mut() {
            // Dropped by `cancel` (not by reaching the end): report cancellation.
            None if self.token.is_cancelled() => Some(Some(Err(RustError::cancelled()))),
            None => Some(None),
            Some(_) if self.token.is_cancelled() => Some(Some(Err(RustError::cancelled()))),
            Some(stream) => {
                let mut cx = Context::from_waker(futures::task::noop_waker_ref());
                match stream.as_mut().poll_next(&mut cx) {
                    Poll::Pending => None,
                    Poll::Ready(item) => Some(item),
                }
            }
        }
    }

    /// [`Self::poll_uncaught`] with the panic caught, so a panicking stream is dropped by
    /// `settle` instead of being polled again by the next pull.
    fn poll_ready(&self, slot: &mut Slot<T>) -> Option<Option<RustResult<T>>> {
        catch(|| self.poll_uncaught(slot)).unwrap_or_else(|e| Some(Some(Err(e))))
    }

    /// Waits for the next item (slow path, inside a Tokio task).
    async fn next_item(&self, slot: &mut Slot<T>) -> Option<RustResult<T>> {
        if let Some(e) = slot.stash.take() {
            return Some(Err(e));
        }
        match slot.stream.as_mut() {
            None if self.token.is_cancelled() => Some(Err(RustError::cancelled())),
            None => None,
            Some(stream) => tokio::select! {
                biased;
                _ = self.token.cancelled() => Some(Err(RustError::cancelled())),
                item = catch_future(stream.next()) => match item {
                    Ok(item) => item,
                    Err(e) => Some(Err(e)),
                },
            },
        }
    }

    /// Fast path: one non-blocking poll on the calling thread. `None` when the cursor is busy
    /// or the stream is pending (the caller then spawns the slow path, which polls again with
    /// a real waker). Must run inside the runtime context.
    fn try_ready(&self) -> Option<RustResult<T>> {
        let mut slot = self.slot.try_lock().ok()?;
        let item = self.poll_ready(&mut slot)?;
        Some(Self::settle(&mut slot, item))
    }
}

impl<T: IntoFfi> TypedCursor<T> {
    /// Moves already-ready items into `buf[count..max]`. Stops at the first pending poll or
    /// non-item; an error is stashed for the next pull (the end is implied by `stream == None`).
    /// Each item written is converted with `into_ffi`, so ownership of any buffer it holds
    /// passes to the pull's receiver, which must free every one of the items reported.
    ///
    /// Never fails and never unwinds: a panic (in the stream's `poll_next` or `Drop`) must not
    /// unwind past the items already written, whose ownership would be lost. One `catch`
    /// covers the whole batch (it costs a few ns, so not one per item); `count` is updated
    /// item by item, so a panic keeps every item written before it, drops the stream and is
    /// reported by the next pull.
    fn fill(&self, slot: &mut Slot<T>, buf: *mut T::Ffi, mut count: usize, max: usize) -> usize {
        let filled = catch(|| {
            while count < max {
                let Some(item) = self.poll_uncaught(slot) else {
                    break;
                };
                match Self::settle(slot, item) {
                    Ok(value) => {
                        // SAFETY: `buf` has room for `max` items and is owned by the pull
                        // (caller contract).
                        unsafe { buf.add(count).write(value.into_ffi()) };
                        count += 1;
                    }
                    Err(e) => {
                        if e.code != CODE_END_OF_STREAM {
                            slot.stash = Some(e);
                        }
                        break;
                    }
                }
            }
        });
        if let Err(e) = filled {
            // Drop the poisoned stream (unless `settle` already took it and its `Drop` was
            // what panicked); a second panic is dropped in favour of the first.
            let _ = catch(|| drop(slot.stream.take()));
            slot.stash = Some(e);
        }
        count
    }

    /// Batch fast path: `None` when busy or nothing is ready yet.
    fn try_ready_batch(&self, buf: *mut T::Ffi, max: usize) -> Option<RustResult<usize>> {
        let mut slot = self.slot.try_lock().ok()?;
        match self.fill(&mut slot, buf, 0, max) {
            0 => match slot.stash.take() {
                Some(e) => Some(Err(e)),
                None if slot.stream.is_none() => Some(Err(RustError::end_of_stream())),
                None => None,
            },
            n => Some(Ok(n)),
        }
    }
}

/// Runs a pull's fast path on the calling thread; `Some` completes `guard` inline.
fn fast<R: IntoFfi>(
    guard: CompletionGuard<R::Ffi>,
    f: impl FnOnce() -> Option<RustResult<R>>,
) -> Option<CompletionGuard<R::Ffi>> {
    let ready = {
        let _context = enter();
        // Catches a panicking `Drop` in `settle` (the poll itself is caught inside).
        catch(f)
    };
    match ready {
        // Ready: resolve inline, on the calling .NET thread. No task, no allocation.
        Ok(Some(result)) => guard.complete(FfiOutcome::from_result(result)),
        Err(e) => guard.complete(FfiOutcome::err(e)),
        Ok(None) => return Some(guard),
    }
    None
}

impl<T: IntoFfi + Send + 'static> Cursor for TypedCursor<T> {
    fn spawn_next(self: Arc<Self>, state: *mut c_void, callback: CompletionCallback) {
        // SAFETY: .NET passes its enumerator's GCHandle and static callback per pull.
        let guard = unsafe { CompletionGuard::<T::Ffi>::new(state, callback) };
        let Some(guard) = fast(guard, || self.try_ready()) else {
            return;
        };
        let work = async move {
            let mut slot = self.slot.lock().await;
            let item = self.next_item(&mut slot).await;
            Self::settle(&mut slot, item)
        };
        // Not polled inline again: the fast path just saw it pending. Cancellation is
        // handled by the cursor's own token above.
        spawn_task_with::<T, _>(guard, None, work, false);
    }

    fn spawn_next_batch(
        self: Arc<Self>,
        buf: *mut c_void,
        max: usize,
        state: *mut c_void,
        callback: CompletionCallback,
    ) {
        // SAFETY: as in `spawn_next`; the outcome is the number of items written.
        let guard = unsafe { CompletionGuard::<usize>::new(state, callback) };
        let buf = SendPtr(buf as *mut T::Ffi);
        let Some(guard) = fast(guard, || self.try_ready_batch(buf.get(), max)) else {
            return;
        };
        let work = async move {
            let cursor = self;
            let count = {
                let mut slot = cursor.slot.lock().await;
                let item = cursor.next_item(&mut slot).await;
                let first = Self::settle(&mut slot, item)?;
                // SAFETY: room for `max >= 1` items (caller contract).
                unsafe { buf.get().write(first.into_ffi()) };
                cursor.fill(&mut slot, buf.get(), 1, max)
            };
            // Items are written, and the receiver frees them only on success, so nothing may
            // fail from here on (no `.await` either: an abort would report aborted). This may
            // be the last reference to the cursor (.NET freed it while this pull was
            // pending), whose stream's `Drop` may panic: contain it instead of letting
            // `catch_async` turn this pull into a panic outcome that leaks the items (B24).
            guarded_drop(move || drop(cursor));
            Ok(count)
        };
        spawn_task_with::<usize, _>(guard, None, work, false);
    }

    fn cancel(&self) {
        self.token.cancel();
        // No pull in flight: drop the stream right now. Otherwise the in-flight
        // pull observes the token and drops it.
        if let Ok(mut slot) = self.slot.try_lock() {
            drop(slot.stream.take());
        }
    }
}

/// Opaque handle given to .NET (thin pointer to a fat `Arc<dyn Cursor>`).
pub struct FfiStreamCursor(Arc<dyn Cursor>);

impl FfiStreamCursor {
    /// Boxes `stream` behind an opaque pointer; release with `taskferry_stream_free`.
    // Returns an untyped pointer on purpose: it is an FFI handle value.
    #[allow(clippy::new_ret_no_self)]
    pub fn new<T, E, S>(stream: S) -> *const c_void
    where
        T: IntoFfi + Send + 'static,
        E: Into<RustError>,
        S: Stream<Item = Result<T, E>> + Send + 'static,
    {
        let stream: BoxStream<T> = Box::pin(stream.map(|r| r.map_err(Into::into)));
        let cursor = TypedCursor {
            slot: Mutex::new(Slot {
                stream: Some(stream),
                stash: None,
            }),
            token: CancellationToken::new(),
        };
        Box::into_raw(Box::new(FfiStreamCursor(Arc::new(cursor)))) as *const c_void
    }
}

/// Pulls the next item; `callback(state, &FfiOutcome<T>)` fires exactly once.
///
/// # Safety
/// `cursor` must be a live pointer from [`FfiStreamCursor::new`].
#[no_mangle]
pub unsafe extern "C" fn taskferry_stream_next(
    cursor: *const FfiStreamCursor,
    state: *mut c_void,
    callback: CompletionCallback,
) {
    // SAFETY: the .NET SafeHandle ref-count keeps the cursor alive during this call;
    // the spawned task holds its own Arc clone afterwards.
    unsafe { &*cursor }.0.clone().spawn_next(state, callback);
}

/// Pulls up to `max` items into `buf` (an array of the item's C-ABI type);
/// `callback(state, &FfiOutcome<usize>)` fires exactly once with the number written (>= 1),
/// or with end-of-stream / an error. Waits only for the first item; the rest are items the
/// stream already has ready (bounded prefetch). An error met after some items is reported
/// by the next pull. Items of any type are batched: the receiver owns every item reported
/// (strings and vectors included) and frees the ones it does not consume.
///
/// # Safety
/// `cursor` must be a live pointer from [`FfiStreamCursor::new`]; `max >= 1`; `buf` must be
/// valid for `max` writes of the item's C-ABI type, suitably aligned, and not be accessed by
/// the caller until the callback has fired.
#[no_mangle]
pub unsafe extern "C" fn taskferry_stream_next_batch(
    cursor: *const FfiStreamCursor,
    buf: *mut c_void,
    max: usize,
    state: *mut c_void,
    callback: CompletionCallback,
) {
    // SAFETY: as in `taskferry_stream_next`; `buf` / `max` are the caller's contract.
    if max == 0 {
        // SAFETY: .NET's state/callback pair; fires once with the error.
        let guard = unsafe { CompletionGuard::<usize>::new(state, callback) };
        return guard.complete(FfiOutcome::err(RustError::new(
            "taskferry_stream_next_batch: max must be >= 1",
        )));
    }
    unsafe { &*cursor }
        .0
        .clone()
        .spawn_next_batch(buf, max, state, callback);
}

/// # Safety
/// `cursor` must be a live pointer from [`FfiStreamCursor::new`].
#[no_mangle]
pub unsafe extern "C" fn taskferry_stream_cancel(cursor: *const FfiStreamCursor) {
    // SAFETY: as in `taskferry_stream_next`.
    let cursor = unsafe { &*cursor };
    guarded_drop(|| cursor.0.cancel());
}

/// Drops the stream immediately (aborting upstream work) and frees the cursor.
///
/// # Safety
/// `cursor` must come from [`FfiStreamCursor::new`] and not be used again.
#[no_mangle]
pub unsafe extern "C" fn taskferry_stream_free(cursor: *const FfiStreamCursor) {
    // SAFETY: SafeHandle.ReleaseHandle runs exactly once, after all other users.
    let cursor = unsafe { Box::from_raw(cursor as *mut FfiStreamCursor) };
    guarded_drop(move || {
        cursor.0.cancel();
        drop(cursor);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{FfiOutcome, CODE_END_OF_STREAM};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    unsafe extern "C" fn record(state: *mut c_void, outcome: *const c_void) {
        // SAFETY: `pull` boxes one `Sender` per pull and the callback fires once,
        // so it owns the box; items are `u32`.
        let tx = unsafe { Box::from_raw(state as *mut mpsc::Sender<(u8, i32)>) };
        let o = unsafe { &*(outcome as *const FfiOutcome<u32>) };
        let _ = tx.send((o.is_ok, o.error().map_or(0, |e| e.code)));
    }

    fn pull(cursor: *const c_void) -> (u8, i32) {
        let (tx, rx) = mpsc::channel();
        let state = Box::into_raw(Box::new(tx)) as *mut c_void;
        // SAFETY: live cursor; `record` takes ownership of `state`.
        unsafe { taskferry_stream_next(cursor as *const FfiStreamCursor, state, record) };
        rx.recv().unwrap()
    }

    #[test]
    fn panicking_stream_is_dropped_and_later_pulls_end() {
        static POLLS: AtomicUsize = AtomicUsize::new(0);
        let stream = futures::stream::poll_fn(|_| -> std::task::Poll<Option<RustResult<u32>>> {
            if POLLS.fetch_add(1, Ordering::SeqCst) == 0 {
                std::task::Poll::Ready(Some(Ok(1)))
            } else {
                panic!("stream boom")
            }
        });
        let cursor = FfiStreamCursor::new(stream);
        assert_eq!(pull(cursor), (1, 0));
        assert_eq!(pull(cursor), (0, CODE_PANIC));
        assert_eq!(pull(cursor), (0, CODE_END_OF_STREAM));
        assert_eq!(pull(cursor), (0, CODE_END_OF_STREAM));
        assert_eq!(
            POLLS.load(Ordering::SeqCst),
            2,
            "poisoned stream was polled again"
        );
        // SAFETY: not used afterwards.
        unsafe { taskferry_stream_free(cursor as *const FfiStreamCursor) };
    }

    #[test]
    fn ready_items_resolve_inline_and_pending_ones_on_tokio() {
        let stream = futures::stream::unfold(0u32, |i| async move {
            if i == 1 {
                tokio::task::yield_now().await; // pending once: slow path
            }
            (i < 3).then_some((Ok::<u32, RustError>(i), i + 1))
        });
        let cursor = FfiStreamCursor::new(stream) as *const FfiStreamCursor;
        let (tx, rx) = mpsc::channel::<(u8, i32)>();
        let next = || {
            let state = Box::into_raw(Box::new(tx.clone())) as *mut c_void;
            // SAFETY: live cursor; `record` takes ownership of `state`.
            unsafe { taskferry_stream_next(cursor, state, record) };
        };
        next();
        assert_eq!(
            rx.try_recv().unwrap(),
            (1, 0),
            "ready item was not delivered inline"
        );
        next();
        assert_eq!(rx.recv().unwrap(), (1, 0));
        next();
        assert_eq!(rx.try_recv().unwrap(), (1, 0));
        next();
        assert_eq!(rx.try_recv().unwrap(), (0, CODE_END_OF_STREAM));
        // SAFETY: not used afterwards.
        unsafe { taskferry_stream_free(cursor) };
    }

    unsafe extern "C" fn record_count(state: *mut c_void, outcome: *const c_void) {
        // SAFETY: one boxed `Sender` per pull, owned by this single callback; batch outcomes are `usize`.
        let tx = unsafe { Box::from_raw(state as *mut mpsc::Sender<(u8, i32, usize)>) };
        let o = unsafe { &*(outcome as *const FfiOutcome<usize>) };
        let n = if o.is_ok == 1 {
            unsafe { o.value.assume_init() }
        } else {
            0
        };
        let _ = tx.send((o.is_ok, o.error().map_or(0, |e| e.code), n));
    }

    fn pull_batch(cursor: *const c_void, buf: &mut [u32]) -> (u8, i32, Vec<u32>) {
        let (tx, rx) = mpsc::channel();
        let state = Box::into_raw(Box::new(tx)) as *mut c_void;
        // SAFETY: live cursor; `buf` outlives the pull (we block on its callback below).
        unsafe {
            taskferry_stream_next_batch(
                cursor as *const FfiStreamCursor,
                buf.as_mut_ptr() as *mut c_void,
                buf.len(),
                state,
                record_count,
            )
        };
        let (ok, code, n) = rx.recv().unwrap();
        (ok, code, buf[..n].to_vec())
    }

    #[test]
    fn batches_take_ready_items_and_defer_a_trailing_error() {
        let items: Vec<RustResult<u32>> = vec![
            Ok(0),
            Ok(1),
            Ok(2),
            Ok(3),
            Ok(4),
            Ok(5),
            Err(RustError::new("x")),
            Ok(6),
        ];
        let cursor = FfiStreamCursor::new(futures::stream::iter(items));
        let mut buf = [0u32; 4];
        assert_eq!(pull_batch(cursor, &mut buf), (1, 0, vec![0, 1, 2, 3]));
        assert_eq!(pull_batch(cursor, &mut buf), (1, 0, vec![4, 5]));
        assert_eq!(pull_batch(cursor, &mut buf).1, crate::memory::CODE_ERROR);
        assert_eq!(pull_batch(cursor, &mut buf), (1, 0, vec![6]));
        assert_eq!(pull_batch(cursor, &mut buf).1, CODE_END_OF_STREAM);

        // Pending first item: waits on Tokio, then drains whatever else is ready.
        let stream = futures::stream::unfold(0u32, |i| async move {
            if i == 0 {
                tokio::task::yield_now().await;
            }
            (i < 3).then_some((Ok::<u32, RustError>(i), i + 1))
        });
        let slow = FfiStreamCursor::new(stream);
        assert_eq!(pull_batch(slow, &mut buf), (1, 0, vec![0, 1, 2]));
        assert_eq!(pull_batch(slow, &mut buf).1, CODE_END_OF_STREAM);
        // SAFETY: not used afterwards.
        unsafe {
            taskferry_stream_free(cursor as *const FfiStreamCursor);
            taskferry_stream_free(slow as *const FfiStreamCursor);
        }
    }

    /// Batch-pulls `String` items: decodes and frees each one reported, like .NET does.
    fn pull_strings(cursor: *const c_void, max: usize) -> (u8, i32, Vec<String>) {
        let mut buf: Vec<std::mem::MaybeUninit<crate::memory::FfiString>> =
            (0..max).map(|_| std::mem::MaybeUninit::uninit()).collect();
        let (tx, rx) = mpsc::channel();
        let state = Box::into_raw(Box::new(tx)) as *mut c_void;
        // SAFETY: live cursor; `buf` holds `max` slots and outlives the pull (we block on it).
        unsafe {
            taskferry_stream_next_batch(
                cursor as *const FfiStreamCursor,
                buf.as_mut_ptr() as *mut c_void,
                max,
                state,
                record_count,
            )
        };
        let (ok, code, n) = rx.recv().unwrap();
        let items = buf[..n]
            .iter()
            .map(|slot| {
                // SAFETY: Rust initialised the first `n` slots, each an owned UTF-8 buffer
                // we now own; it is read once, then freed once.
                let s = unsafe { slot.assume_init_read() };
                let text = unsafe { std::slice::from_raw_parts(s.ptr, s.len) };
                let text = String::from_utf8(text.to_vec()).unwrap();
                unsafe { (s.drop_fn)(s.ptr, s.len, s.cap) };
                text
            })
            .collect();
        (ok, code, items)
    }

    #[test]
    fn string_batches_keep_order_and_report_a_mid_batch_error_after_its_items() {
        let items: Vec<RustResult<String>> = vec![
            Ok("a".into()),
            Ok("b".into()),
            Ok("c".into()),
            Err(RustError::new("x")),
            Ok("d".into()),
        ];
        let cursor = FfiStreamCursor::new(futures::stream::iter(items));
        let strs = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(pull_strings(cursor, 2), (1, 0, strs(&["a", "b"])));
        assert_eq!(pull_strings(cursor, 2), (1, 0, strs(&["c"])));
        assert_eq!(pull_strings(cursor, 2).1, crate::memory::CODE_ERROR);
        assert_eq!(pull_strings(cursor, 2), (1, 0, strs(&["d"])));
        assert_eq!(pull_strings(cursor, 2).1, CODE_END_OF_STREAM);

        // Pending first item: the slow path waits for it, then takes the ready rest.
        let stream = futures::stream::unfold(0u32, |i| async move {
            if i == 0 {
                tokio::task::yield_now().await;
            }
            (i < 3).then(|| (Ok::<String, RustError>(format!("s{i}")), i + 1))
        });
        let slow = FfiStreamCursor::new(stream);
        assert_eq!(pull_strings(slow, 8), (1, 0, strs(&["s0", "s1", "s2"])));
        assert_eq!(pull_strings(slow, 8).1, CODE_END_OF_STREAM);
        // SAFETY: not used afterwards.
        unsafe {
            taskferry_stream_free(cursor as *const FfiStreamCursor);
            taskferry_stream_free(slow as *const FfiStreamCursor);
        }
    }

    #[test]
    fn a_panicking_stream_drop_keeps_the_items_already_batched() {
        struct PanicOnDrop(std::vec::IntoIter<String>);
        impl Stream for PanicOnDrop {
            type Item = RustResult<String>;
            fn poll_next(
                mut self: Pin<&mut Self>,
                _: &mut Context<'_>,
            ) -> Poll<Option<Self::Item>> {
                Poll::Ready(self.0.next().map(Ok))
            }
        }
        impl Drop for PanicOnDrop {
            fn drop(&mut self) {
                panic!("drop boom");
            }
        }
        let cursor = FfiStreamCursor::new(PanicOnDrop(vec!["a".into(), "b".into()].into_iter()));
        // Reaching the end drops the stream, which panics: the two items are still delivered
        // (and freed by the receiver), the next pull reports the panic, then the stream has ended.
        assert_eq!(
            pull_strings(cursor, 8),
            (1, 0, vec!["a".to_string(), "b".to_string()])
        );
        assert_eq!(pull_strings(cursor, 8).1, CODE_PANIC);
        assert_eq!(pull_strings(cursor, 8).1, CODE_END_OF_STREAM);
        // SAFETY: not used afterwards.
        unsafe { taskferry_stream_free(cursor as *const FfiStreamCursor) };
    }

    /// A panicking stream `Drop` in `taskferry_stream_free` / `taskferry_stream_cancel` is
    /// contained: unwinding out of an `extern "C"` fn would abort the process.
    #[test]
    fn freeing_or_cancelling_a_stream_whose_drop_panics_does_not_abort() {
        struct PanicOnDrop;
        impl Stream for PanicOnDrop {
            type Item = RustResult<u32>;
            fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
                Poll::Ready(Some(Ok(1)))
            }
        }
        impl Drop for PanicOnDrop {
            fn drop(&mut self) {
                panic!("drop boom");
            }
        }
        let freed = FfiStreamCursor::new(PanicOnDrop);
        assert_eq!(pull(freed), (1, 0));
        // SAFETY: not used afterwards.
        unsafe { taskferry_stream_free(freed as *const FfiStreamCursor) };

        let cancelled = FfiStreamCursor::new(PanicOnDrop);
        assert_eq!(pull(cancelled), (1, 0));
        // SAFETY: live cursor, no pull in flight.
        unsafe { taskferry_stream_cancel(cancelled as *const FfiStreamCursor) };
        assert_eq!(pull(cancelled), (0, CODE_CANCELLED));
        // SAFETY: not used afterwards.
        unsafe { taskferry_stream_free(cancelled as *const FfiStreamCursor) };
    }

    #[test]
    fn a_stream_panicking_mid_batch_keeps_the_items_before_it() {
        let polls = Arc::new(AtomicUsize::new(0));
        let seen = polls.clone();
        let stream = futures::stream::poll_fn(move |_| -> Poll<Option<RustResult<String>>> {
            match seen.fetch_add(1, Ordering::SeqCst) {
                0 => Poll::Ready(Some(Ok("a".into()))),
                1 => Poll::Ready(Some(Ok("b".into()))),
                _ => panic!("poll boom"),
            }
        });
        let cursor = FfiStreamCursor::new(stream);
        let strs = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(pull_strings(cursor, 8), (1, 0, strs(&["a", "b"])));
        assert_eq!(pull_strings(cursor, 8).1, CODE_PANIC);
        assert_eq!(pull_strings(cursor, 8).1, CODE_END_OF_STREAM);
        assert_eq!(
            polls.load(Ordering::SeqCst),
            3,
            "poisoned stream was polled again"
        );
        // SAFETY: not used afterwards.
        unsafe { taskferry_stream_free(cursor as *const FfiStreamCursor) };
    }

    /// B24: the slow path of a batch pull wrote an item, then dropped the last reference to
    /// the cursor (.NET freed it meanwhile) and the stream's `Drop` panicked. The pull must
    /// still succeed so the receiver frees the item.
    #[test]
    fn a_batch_whose_cursor_is_freed_meanwhile_still_delivers_its_items() {
        struct FreesItsCursor {
            polls: usize,
            cursor: Arc<std::sync::atomic::AtomicPtr<c_void>>,
        }
        impl Stream for FreesItsCursor {
            type Item = RustResult<String>;
            fn poll_next(
                mut self: Pin<&mut Self>,
                _: &mut Context<'_>,
            ) -> Poll<Option<Self::Item>> {
                self.polls += 1;
                match self.polls {
                    // Fast path (inline): pending, so the pull goes to Tokio.
                    1 => Poll::Pending,
                    2 => Poll::Ready(Some(Ok("a".into()))),
                    // Inside `fill` on the worker: .NET frees the cursor while the pull runs.
                    _ => {
                        let cursor = self.cursor.load(Ordering::SeqCst) as *const FfiStreamCursor;
                        // SAFETY: the cursor is live and not used by the test afterwards.
                        unsafe { taskferry_stream_free(cursor) };
                        Poll::Pending
                    }
                }
            }
        }
        impl Drop for FreesItsCursor {
            fn drop(&mut self) {
                panic!("drop boom");
            }
        }
        let slot = Arc::new(std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()));
        let cursor = FfiStreamCursor::new(FreesItsCursor {
            polls: 0,
            cursor: slot.clone(),
        });
        slot.store(cursor as *mut c_void, Ordering::SeqCst);
        assert_eq!(pull_strings(cursor, 8), (1, 0, vec!["a".to_string()]));
    }

    #[test]
    fn cancel_resolves_a_pending_pull_and_later_pulls() {
        let cursor = FfiStreamCursor::new(futures::stream::pending::<RustResult<u32>>())
            as *const FfiStreamCursor;
        let (tx, rx) = mpsc::channel::<(u8, i32)>();
        let state = Box::into_raw(Box::new(tx)) as *mut c_void;
        // SAFETY: live cursor; `record` takes ownership of `state`.
        unsafe { taskferry_stream_next(cursor, state, record) };
        assert!(rx
            .recv_timeout(std::time::Duration::from_millis(20))
            .is_err());
        // SAFETY: live cursor.
        unsafe { taskferry_stream_cancel(cursor) };
        assert_eq!(rx.recv().unwrap(), (0, CODE_CANCELLED));
        assert_eq!(pull(cursor as *const c_void), (0, CODE_CANCELLED));
        // SAFETY: not used afterwards.
        unsafe { taskferry_stream_free(cursor) };
    }
}
