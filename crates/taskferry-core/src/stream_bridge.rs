//! Pull-based stream cursor backing `IAsyncEnumerable<T>`: .NET asks for one
//! item at a time, so a slow consumer applies backpressure for free.
//!
//! Each pull resolves an `FfiOutcome<T>`: ok = item, `CODE_END_OF_STREAM` = done,
//! `CODE_CANCELLED` = cancelled, anything else = stream error.

use std::ffi::c_void;
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::sync::Arc;

use futures::{FutureExt, Stream, StreamExt};
use tokio::sync::Mutex;

use crate::memory::{IntoFfi, RustError, RustResult, CODE_CANCELLED, CODE_PANIC};
use crate::panic::{guarded_drop, panic_message};
use crate::runtime::CancellationToken;
use crate::task_bridge::{spawn_task, CompletionCallback, CompletionGuard};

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

impl<T: IntoFfi + Send + 'static> Cursor for TypedCursor<T> {
    fn spawn_next(self: Arc<Self>, state: *mut c_void, callback: CompletionCallback) {
        // SAFETY: .NET passes a fresh GCHandle and its static callback per pull.
        let guard = unsafe { CompletionGuard::<T::Ffi>::new(state, callback) };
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
            match item {
                Some(Ok(value)) => Ok(value),
                Some(Err(e)) => {
                    // Cancelled or panicked: drop the stream, later pulls end.
                    if e.code == CODE_CANCELLED || e.code == CODE_PANIC {
                        *slot = None;
                    }
                    Err(e)
                }
                None => {
                    *slot = None;
                    Err(RustError::end_of_stream())
                }
            }
        };
        // SAFETY: null token; cancellation is handled by the cursor's own token above.
        unsafe { spawn_task::<T, _>(guard, std::ptr::null(), work) };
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
}
