//! Pull-based stream cursor backing `IAsyncEnumerable<T>`: .NET asks for one
//! item at a time, so a slow consumer applies backpressure for free.
//!
//! Each pull resolves an `FfiOutcome<T>`: ok = item, `CODE_END_OF_STREAM` = done,
//! `CODE_CANCELLED` = cancelled, anything else = stream error.

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use futures::{FutureExt, Stream, StreamExt};
use tokio::sync::Mutex;

use crate::memory::{FfiOutcome, IntoFfi, RustError, RustResult, CODE_CANCELLED, CODE_PANIC};
use crate::panic::{guarded_drop, panic_message};
use crate::runtime::{runtime, CancellationToken};
use crate::task_bridge::{spawn_task_with, CompletionCallback, CompletionGuard};

type BoxStream<T> = Pin<Box<dyn Stream<Item = RustResult<T>> + Send>>;

/// Item-type-erased cursor operations, so the exported functions are not generic.
trait Cursor: Send + Sync {
    fn spawn_next(self: Arc<Self>, state: *mut c_void, callback: CompletionCallback);
    fn cancel(&self);
}

struct TypedCursor<T> {
    /// `None` once finished, cancelled or freed (the stream is dropped eagerly).
    stream: Mutex<Option<BoxStream<T>>>,
    token: CancellationToken,
}

impl<T> TypedCursor<T> {
    /// Turns a polled item into the pull's result, dropping the stream once it is done.
    fn settle(slot: &mut Option<BoxStream<T>>, item: Option<RustResult<T>>) -> RustResult<T> {
        match item {
            Some(Ok(value)) => Ok(value),
            Some(Err(e)) => {
                // Cancelled or panicked: drop the stream, later pulls end. `take` first, so
                // a panicking `Drop` still leaves the slot empty.
                if e.code == CODE_CANCELLED || e.code == CODE_PANIC {
                    drop(slot.take());
                }
                Err(e)
            }
            None => {
                drop(slot.take());
                Err(RustError::end_of_stream())
            }
        }
    }

    /// Fast path: one non-blocking poll on the calling thread. `None` when the cursor is busy
    /// or the stream is pending (the caller then spawns the slow path, which polls again with
    /// a real waker). Must run inside the runtime context.
    fn try_ready(&self) -> Option<RustResult<T>> {
        let mut slot = self.stream.try_lock().ok()?;
        let item = match slot.as_mut() {
            // Dropped by `cancel` (not by reaching the end): report cancellation.
            None if self.token.is_cancelled() => Some(Err(RustError::cancelled())),
            None => None,
            Some(_) if self.token.is_cancelled() => Some(Err(RustError::cancelled())),
            Some(stream) => {
                let mut cx = Context::from_waker(futures::task::noop_waker_ref());
                match catch_unwind(AssertUnwindSafe(|| stream.as_mut().poll_next(&mut cx))) {
                    Ok(Poll::Pending) => return None,
                    Ok(Poll::Ready(item)) => item,
                    Err(p) => Some(Err(RustError::panic(panic_message(p)))),
                }
            }
        };
        Some(Self::settle(&mut slot, item))
    }
}

impl<T: IntoFfi + Send + 'static> Cursor for TypedCursor<T> {
    fn spawn_next(self: Arc<Self>, state: *mut c_void, callback: CompletionCallback) {
        // SAFETY: .NET passes its enumerator's GCHandle and static callback per pull.
        let guard = unsafe { CompletionGuard::<T::Ffi>::new(state, callback) };
        let fast = {
            let _context = runtime().enter();
            // Catches a panicking `Drop` in `settle` (the poll itself is caught inside).
            catch_unwind(AssertUnwindSafe(|| self.try_ready()))
        };
        match fast {
            // Ready: resolve inline, on the calling .NET thread. No task, no allocation.
            Ok(Some(result)) => return guard.complete(FfiOutcome::from_result(result)),
            Err(p) => return guard.complete(FfiOutcome::err(RustError::panic(panic_message(p)))),
            Ok(None) => {}
        }
        let work = async move {
            let mut slot = self.stream.lock().await;
            let item = match slot.as_mut() {
                // Dropped by `cancel` (not by reaching the end): report cancellation.
                None if self.token.is_cancelled() => Some(Err(RustError::cancelled())),
                None => None,
                Some(stream) => tokio::select! {
                    biased;
                    _ = self.token.cancelled() => Some(Err(RustError::cancelled())),
                    // Caught here (not only by `spawn_task`) so a panicking stream is
                    // dropped below instead of being polled again by the next pull.
                    item = AssertUnwindSafe(stream.next()).catch_unwind() => match item {
                        Ok(item) => item,
                        Err(p) => Some(Err(RustError::panic(panic_message(p)))),
                    },
                },
            };
            Self::settle(&mut slot, item)
        };
        // Not polled inline again: the fast path just saw it pending. Cancellation is
        // handled by the cursor's own token above.
        spawn_task_with::<T, _>(guard, None, work, false);
    }

    fn cancel(&self) {
        self.token.cancel();
        // No pull in flight: drop the stream right now. Otherwise the in-flight
        // pull observes the token and drops it.
        if let Ok(mut slot) = self.stream.try_lock() {
            *slot = None;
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
        let cursor = TypedCursor { stream: Mutex::new(Some(stream)), token: CancellationToken::new() };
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
        let _ = tx.send((o.is_ok, o.err.code));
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
        assert_eq!(POLLS.load(Ordering::SeqCst), 2, "poisoned stream was polled again");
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
        assert_eq!(rx.try_recv().unwrap(), (1, 0), "ready item was not delivered inline");
        next();
        assert_eq!(rx.recv().unwrap(), (1, 0));
        next();
        assert_eq!(rx.try_recv().unwrap(), (1, 0));
        next();
        assert_eq!(rx.try_recv().unwrap(), (0, CODE_END_OF_STREAM));
        // SAFETY: not used afterwards.
        unsafe { taskferry_stream_free(cursor) };
    }

    #[test]
    fn cancel_resolves_a_pending_pull_and_later_pulls() {
        let cursor = FfiStreamCursor::new(futures::stream::pending::<RustResult<u32>>()) as *const FfiStreamCursor;
        let (tx, rx) = mpsc::channel::<(u8, i32)>();
        let state = Box::into_raw(Box::new(tx)) as *mut c_void;
        // SAFETY: live cursor; `record` takes ownership of `state`.
        unsafe { taskferry_stream_next(cursor, state, record) };
        assert!(rx.recv_timeout(std::time::Duration::from_millis(20)).is_err());
        // SAFETY: live cursor.
        unsafe { taskferry_stream_cancel(cursor) };
        assert_eq!(rx.recv().unwrap(), (0, CODE_CANCELLED));
        assert_eq!(pull(cursor as *const c_void), (0, CODE_CANCELLED));
        // SAFETY: not used afterwards.
        unsafe { taskferry_stream_free(cursor) };
    }
}
