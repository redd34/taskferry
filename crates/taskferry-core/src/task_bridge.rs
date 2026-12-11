//! Bridges a Rust future to a .NET `TaskCompletionSource` via a single-fire callback.

use std::ffi::c_void;
use std::future::Future;
use std::marker::PhantomData;
use std::mem::ManuallyDrop;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use pin_project_lite::pin_project;

use crate::memory::{FfiOutcome, IntoFfi, RustError, RustResult};
use crate::panic::{catch, catch_async, guarded_drop, panic_message};
use crate::runtime::{runtime, CancelCell};

/// `.NET [UnmanagedCallersOnly]` callback: `(GCHandle state, FfiOutcome<T>* outcome)`.
/// The outcome is type-erased so one non-generic C# callback serves every `T`;
/// the pointee is only valid for the duration of the call.
pub type CompletionCallback = unsafe extern "C" fn(state: *mut c_void, outcome: *const c_void);

/// Guarantees the .NET callback fires exactly once: on `complete`, or with an
/// aborted outcome (`CODE_ABORTED`) if dropped first (task abort, runtime shutdown), so .NET
/// never leaks its `GCHandle` or hangs a `Task`. `complete` consumes the guard
/// and suppresses `Drop`, so no runtime flag is needed for single-fire.
pub struct CompletionGuard<T> {
    state: *mut c_void,
    callback: CompletionCallback,
    _outcome: PhantomData<fn(T)>,
}

// SAFETY: `state` is an opaque GCHandle value (not dereferenced by Rust) and the
// callback is a thread-agnostic static function; .NET allows both on any thread.
unsafe impl<T> Send for CompletionGuard<T> {}

impl<T> CompletionGuard<T> {
    /// # Safety
    /// `callback(state, &FfiOutcome<T>)` must be sound to call once from any thread.
    pub unsafe fn new(state: *mut c_void, callback: CompletionCallback) -> Self {
        Self {
            state,
            callback,
            _outcome: PhantomData,
        }
    }

    pub fn complete(self, outcome: FfiOutcome<T>) {
        // `Drop` must not fire a second time. The fields are plain pointers, so
        // skipping their destructors leaks nothing.
        let this = ManuallyDrop::new(self);
        this.fire(outcome);
    }

    fn fire(&self, outcome: FfiOutcome<T>) {
        // SAFETY: contract of `new`. Called exactly once per guard: either from
        // `complete` (which suppresses `Drop`) or from `Drop`.
        unsafe {
            (self.callback)(
                self.state,
                &outcome as *const FfiOutcome<T> as *const c_void,
            )
        }
    }
}

impl<T> Drop for CompletionGuard<T> {
    fn drop(&mut self) {
        self.fire(FfiOutcome::aborted());
    }
}

pin_project! {
    /// Future + guard with a fixed drop order: the future (which may borrow
    /// .NET-pinned memory) is always dropped *before* the callback unpins it.
    ///
    /// * Completion: `poll` drops the future in place (`set(None)`) and only then
    ///   calls `complete`.
    /// * Abort (Tokio drops the task unfinished): fields drop in declaration
    ///   order, so `fut` goes first and `guard`'s `Drop` fires the aborted
    ///   outcome afterwards. Keep `fut` declared before `guard`.
    ///
    /// The future is stored inline (pinned inside Tokio's task allocation)
    /// instead of in a second `Box`.
    struct Bridged<T, F> {
        #[pin]
        fut: Option<F>,
        guard: Option<CompletionGuard<T>>,
    }
}

impl<T, R, F> Future for Bridged<T, F>
where
    R: IntoFfi<Ffi = T>,
    F: Future<Output = RustResult<R>>,
{
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let mut this = self.project();
        let Some(fut) = this.fut.as_mut().as_pin_mut() else {
            return Poll::Ready(());
        };
        let result = match fut.poll(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(r) => r,
        };
        // Drop the future (and its borrows of pinned memory) before .NET unpins.
        this.fut.set(None);
        if let Some(guard) = this.guard.take() {
            guard.complete(FfiOutcome::from_result(result));
        }
        Poll::Ready(())
    }
}

/// Runs `fut` on the global runtime and resolves `guard` with its result.
/// Panics become `RustError::panic`; cancelling `cancel` drops the future
/// immediately and resolves with a cancelled outcome.
///
/// Fast path: the future is polled once right here, on the calling (.NET) thread inside the
/// runtime context. If it is already ready (no-op bodies, cache hits, sync-ish work) the
/// callback fires before this returns and nothing is spawned, which avoids the Tokio wake-up
/// and the .NET ThreadPool hop. Only a pending future is handed to a Tokio worker. The body
/// therefore runs on the caller's thread until its first `.await` that is not ready;
/// CPU-bound bodies should use [`Blocking`] (which is pending at once).
pub fn spawn_task<R, F>(guard: CompletionGuard<R::Ffi>, cancel: Option<Arc<CancelCell>>, fut: F)
where
    R: IntoFfi + Send + 'static,
    F: Future<Output = RustResult<R>> + Send + 'static,
{
    spawn_task_with(guard, cancel, fut, true);
}

/// [`spawn_task`], optionally without the inline first poll.
pub(crate) fn spawn_task_with<R, F>(
    guard: CompletionGuard<R::Ffi>,
    cancel: Option<Arc<CancelCell>>,
    fut: F,
    inline: bool,
) where
    R: IntoFfi + Send + 'static,
    F: Future<Output = RustResult<R>> + Send + 'static,
{
    let fut = async move {
        let work = catch_async(fut);
        match cancel {
            Some(cell) => tokio::select! {
                biased;
                _ = cell.cancelled() => Err(RustError::cancelled()),
                r = work => r,
            },
            None => work.await,
        }
    };
    run_bridged(
        Box::pin(Bridged {
            fut: Some(fut),
            guard: Some(guard),
        }),
        inline,
    );
}

/// Polls `task` once inline (if `inline`), then spawns it if it is still pending.
pub(crate) fn run_bridged<F: Future<Output = ()> + Send + 'static>(
    mut task: Pin<Box<F>>,
    inline: bool,
) {
    let _context = runtime().enter();
    if inline {
        let mut cx = Context::from_waker(futures::task::noop_waker_ref());
        // The user future is wrapped in `catch_async`, so only a panicking `Drop` of it can
        // unwind here. Dropping `task` then fires the guard's aborted outcome, exactly as
        // when Tokio drops a panicked task.
        match catch(|| task.as_mut().poll(&mut cx)) {
            Ok(Poll::Pending) => {}
            Ok(Poll::Ready(())) | Err(_) => return guarded_drop(move || drop(task)),
        }
    }
    // Re-polled by a worker with a real waker; futures must tolerate that extra poll.
    runtime().spawn(task);
}

/// Runs `fut` to completion on Tokio's blocking pool (`async fn` exports marked
/// `#[taskferry(blocking)]`), so CPU-bound bodies do not starve the async workers.
/// The .NET side still sees an ordinary async method. Panics are caught.
///
/// The blocking thread cannot be interrupted: if the surrounding task is
/// cancelled, the .NET task resolves as cancelled right away while `fut` keeps
/// running to completion in the background and its result is discarded. `fut`
/// must therefore own everything it uses (generated shims copy borrowed
/// parameters before calling this).
pub async fn run_blocking<R, F>(fut: F) -> RustResult<R>
where
    R: Send + 'static,
    F: Future<Output = RustResult<R>> + Send + 'static,
{
    // Blocking-pool threads run inside the runtime context, so `fut` may still
    // use Tokio timers, channels and `spawn`.
    let job = tokio::task::spawn_blocking(move || futures::executor::block_on(catch_async(fut)));
    match job.await {
        Ok(r) => r,
        Err(e) if e.is_panic() => Err(RustError::panic(panic_message(e.into_panic()))),
        // The blocking task itself was cancelled: only at runtime shutdown.
        Err(_) => Err(RustError::aborted()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    unsafe extern "C" fn record(state: *mut c_void, outcome: *const c_void) {
        // SAFETY: `guard` boxes one `Sender` per guard and the guard fires once, so
        // the callback owns it (like .NET freeing its GCHandle). Borrowing a stack
        // sender instead races with the test thread dropping it after `recv`.
        let tx = unsafe { Box::from_raw(state as *mut mpsc::Sender<(u8, i32, u32)>) };
        // SAFETY: every guard here resolves an `FfiOutcome<u32>` (value zeroed on error).
        let o = unsafe { &*(outcome as *const FfiOutcome<u32>) };
        let _ = tx.send((o.is_ok, o.err.code, unsafe { o.value.assume_init() }));
    }

    fn guard(tx: &mpsc::Sender<(u8, i32, u32)>) -> CompletionGuard<u32> {
        let state = Box::into_raw(Box::new(tx.clone())) as *mut c_void;
        unsafe { CompletionGuard::new(state, record) }
    }

    #[test]
    fn dropped_guard_fires_aborted_once() {
        let (tx, rx) = mpsc::channel();
        drop(guard(&tx));
        assert_eq!(rx.try_recv().unwrap(), (0, crate::memory::CODE_ABORTED, 0));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn spawn_resolves_ok_panic_and_cancel() {
        let (tx, rx) = mpsc::channel();
        spawn_task::<u32, _>(guard(&tx), None, async { Ok(7) });
        assert_eq!(rx.recv().unwrap(), (1, 0, 7));

        spawn_task::<u32, _>(guard(&tx), None, async { panic!("boom") });
        assert_eq!(rx.recv().unwrap(), (0, crate::memory::CODE_PANIC, 0));

        let token = Arc::new(CancelCell::default());
        spawn_task::<u32, _>(guard(&tx), Some(token.clone()), std::future::pending());
        token.cancel();
        assert_eq!(rx.recv().unwrap(), (0, crate::memory::CODE_CANCELLED, 0));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn ready_future_completes_inline_and_pending_one_on_a_worker() {
        let (tx, rx) = mpsc::channel();
        spawn_task::<u32, _>(guard(&tx), None, async { Ok(3) });
        // Already delivered: the callback ran on this thread before spawn_task returned.
        assert_eq!(rx.try_recv().unwrap(), (1, 0, 3));

        let caller = std::thread::current().id();
        let (thread_tx, thread_rx) = mpsc::channel();
        spawn_task::<u32, _>(guard(&tx), None, async move {
            tokio::task::yield_now().await;
            thread_tx.send(std::thread::current().id()).unwrap();
            Ok(4)
        });
        assert_eq!(rx.recv().unwrap(), (1, 0, 4));
        assert_ne!(
            thread_rx.recv().unwrap(),
            caller,
            "pending future was not handed to Tokio"
        );
    }

    #[test]
    fn aborted_task_resolves_as_aborted_not_cancelled() {
        let (tx, rx) = mpsc::channel();
        let g = guard(&tx);
        let task = runtime().spawn(async move {
            let _g = g;
            std::future::pending::<()>().await
        });
        task.abort();
        assert_eq!(rx.recv().unwrap(), (0, crate::memory::CODE_ABORTED, 0));
    }

    #[test]
    fn completed_guard_does_not_fire_again_on_drop() {
        let (tx, rx) = mpsc::channel();
        guard(&tx).complete(FfiOutcome::ok(5));
        assert_eq!(rx.try_recv().unwrap(), (1, 0, 5));
        assert!(rx.try_recv().is_err());
    }

    /// Future that resolves at once (or never) and records its own drop.
    struct Tracked {
        dropped: std::sync::Arc<std::sync::atomic::AtomicBool>,
        ready: bool,
    }
    impl Future for Tracked {
        type Output = RustResult<u32>;
        fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<RustResult<u32>> {
            if self.ready {
                Poll::Ready(Ok(1))
            } else {
                Poll::Pending
            }
        }
    }
    impl Drop for Tracked {
        fn drop(&mut self) {
            self.dropped
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Callback state: reports whether the future was already dropped when it fired.
    struct Probe {
        dropped: std::sync::Arc<std::sync::atomic::AtomicBool>,
        tx: mpsc::Sender<bool>,
    }
    unsafe extern "C" fn probe(state: *mut c_void, _: *const c_void) {
        // SAFETY: the test boxes one `Probe` per guard; the callback owns it.
        let p = unsafe { Box::from_raw(state as *mut Probe) };
        let _ =
            p.tx.send(p.dropped.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn future_is_dropped_before_the_callback_fires() {
        for ready in [true, false] {
            let (tx, rx) = mpsc::channel();
            let dropped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let p = Box::into_raw(Box::new(Probe {
                dropped: dropped.clone(),
                tx,
            }));
            let guard = unsafe { CompletionGuard::<u32>::new(p as *mut c_void, probe) };
            let fut = Tracked { dropped, ready };
            let task = runtime().spawn(Bridged {
                fut: Some(fut),
                guard: Some(guard),
            });
            if !ready {
                task.abort(); // abort path: fields drop in declaration order
            }
            assert!(
                rx.recv().unwrap(),
                "callback fired before the future was dropped (ready = {ready})"
            );
        }
    }

    #[test]
    fn run_blocking_returns_results_and_catches_panics() {
        let (tx, rx) = mpsc::channel();
        let work = async { Ok(tokio::task::spawn_blocking(|| 3u32).await.unwrap() + 1) };
        spawn_task::<u32, _>(guard(&tx), None, run_blocking(work));
        assert_eq!(rx.recv().unwrap(), (1, 0, 4));

        spawn_task::<u32, _>(guard(&tx), None, run_blocking(async { panic!("boom") }));
        assert_eq!(rx.recv().unwrap(), (0, crate::memory::CODE_PANIC, 0));
    }

    #[test]
    fn cancelling_a_blocking_call_resolves_promptly() {
        let (tx, rx) = mpsc::channel();
        let token = Arc::new(CancelCell::default());
        let slow = async {
            std::thread::sleep(std::time::Duration::from_secs(2));
            Ok(0u32)
        };
        spawn_task::<u32, _>(guard(&tx), Some(token.clone()), run_blocking(slow));
        let start = std::time::Instant::now();
        token.cancel();
        assert_eq!(rx.recv().unwrap(), (0, crate::memory::CODE_CANCELLED, 0));
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
    }
}
