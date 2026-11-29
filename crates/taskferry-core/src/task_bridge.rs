//! Bridges a Rust future to a .NET `TaskCompletionSource` via a single-fire callback.

use std::ffi::c_void;
use std::future::Future;
use std::marker::PhantomData;
use std::mem::ManuallyDrop;
use std::pin::Pin;
use std::task::{Context, Poll};

use pin_project_lite::pin_project;

use crate::memory::{FfiOutcome, IntoFfi, RustError, RustResult};
use crate::panic::{catch_async, panic_message};
use crate::runtime::{runtime, CancellationToken};

/// `.NET [UnmanagedCallersOnly]` callback: `(GCHandle state, FfiOutcome<T>* outcome)`.
/// The outcome is type-erased so one non-generic C# callback serves every `T`;
/// the pointee is only valid for the duration of the call.
pub type CompletionCallback = unsafe extern "C" fn(state: *mut c_void, outcome: *const c_void);

/// Guarantees the .NET callback fires exactly once: on `complete`, or with a
/// cancelled outcome if dropped first (task abort, runtime shutdown), so .NET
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
        Self { state, callback, _outcome: PhantomData }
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
        unsafe { (self.callback)(self.state, &outcome as *const FfiOutcome<T> as *const c_void) }
    }
}

impl<T> Drop for CompletionGuard<T> {
    fn drop(&mut self) {
        self.fire(FfiOutcome::cancelled());
    }
}

pin_project! {
    /// Future + guard with a fixed drop order: the future (which may borrow
    /// .NET-pinned memory) is always dropped *before* the callback unpins it.
    ///
    /// * Completion: `poll` drops the future in place (`set(None)`) and only then
    ///   calls `complete`.
    /// * Abort (Tokio drops the task unfinished): fields drop in declaration
    ///   order, so `fut` goes first and `guard`'s `Drop` fires the cancelled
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
        let Some(fut) = this.fut.as_mut().as_pin_mut() else { return Poll::Ready(()) };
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

/// Spawns `fut` on the global runtime and resolves `guard` with its result.
/// Panics become `RustError::panic`; cancelling `cancel` drops the future
/// immediately and resolves with a cancelled outcome.
///
/// # Safety
/// `cancel` must be null or a live token pointer for the duration of this call
/// (it is cloned synchronously, not retained).
pub unsafe fn spawn_task<R, F>(guard: CompletionGuard<R::Ffi>, cancel: *const CancellationToken, fut: F)
where
    R: IntoFfi + Send + 'static,
    F: Future<Output = RustResult<R>> + Send + 'static,
{
    // SAFETY: caller contract.
    let cancel = unsafe { cancel.as_ref() }.cloned();
    let fut = async move {
        let work = catch_async(fut);
        match cancel {
            Some(token) => tokio::select! {
                biased;
                _ = token.cancelled() => Err(RustError::cancelled()),
                r = work => r,
            },
            None => work.await,
        }
    };
    runtime().spawn(Bridged { fut: Some(fut), guard: Some(guard) });
}

/// Opt-in marker for CPU-bound `async fn` exports: writing
/// `-> Blocking<RustResult<T>>` makes `#[dotnet_export]` run the body through
/// [`run_blocking`]. A transparent alias, so the method body is unchanged and the
/// .NET side still sees an ordinary async method.
pub type Blocking<T> = T;

/// Runs `fut` to completion on Tokio's blocking pool (methods returning
/// [`Blocking`]), so CPU-bound bodies do not starve the async workers. Panics are caught.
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
        Err(_) => Err(RustError::cancelled()),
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
    fn dropped_guard_fires_cancelled_once() {
        let (tx, rx) = mpsc::channel();
        drop(guard(&tx));
        assert_eq!(rx.try_recv().unwrap(), (0, crate::memory::CODE_CANCELLED, 0));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn spawn_resolves_ok_panic_and_cancel() {
        let (tx, rx) = mpsc::channel();
        unsafe { spawn_task::<u32, _>(guard(&tx), std::ptr::null(), async { Ok(7) }) };
        assert_eq!(rx.recv().unwrap(), (1, 0, 7));

        unsafe { spawn_task::<u32, _>(guard(&tx), std::ptr::null(), async { panic!("boom") }) };
        assert_eq!(rx.recv().unwrap(), (0, crate::memory::CODE_PANIC, 0));

        let token = CancellationToken::new();
        unsafe { spawn_task::<u32, _>(guard(&tx), &token, std::future::pending()) };
        token.cancel();
        assert_eq!(rx.recv().unwrap(), (0, crate::memory::CODE_CANCELLED, 0));
        assert!(rx.try_recv().is_err());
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
            if self.ready { Poll::Ready(Ok(1)) } else { Poll::Pending }
        }
    }
    impl Drop for Tracked {
        fn drop(&mut self) {
            self.dropped.store(true, std::sync::atomic::Ordering::SeqCst);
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
        let _ = p.tx.send(p.dropped.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn future_is_dropped_before_the_callback_fires() {
        for ready in [true, false] {
            let (tx, rx) = mpsc::channel();
            let dropped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let p = Box::into_raw(Box::new(Probe { dropped: dropped.clone(), tx }));
            let guard = unsafe { CompletionGuard::<u32>::new(p as *mut c_void, probe) };
            let fut = Tracked { dropped, ready };
            let task = runtime().spawn(Bridged { fut: Some(fut), guard: Some(guard) });
            if !ready {
                task.abort(); // abort path: fields drop in declaration order
            }
            assert!(rx.recv().unwrap(), "callback fired before the future was dropped (ready = {ready})");
        }
    }

    #[test]
    fn run_blocking_returns_results_and_catches_panics() {
        let (tx, rx) = mpsc::channel();
        let work = async { Ok(tokio::task::spawn_blocking(|| 3u32).await.unwrap() + 1) };
        unsafe { spawn_task::<u32, _>(guard(&tx), std::ptr::null(), run_blocking(work)) };
        assert_eq!(rx.recv().unwrap(), (1, 0, 4));

        unsafe { spawn_task::<u32, _>(guard(&tx), std::ptr::null(), run_blocking(async { panic!("boom") })) };
        assert_eq!(rx.recv().unwrap(), (0, crate::memory::CODE_PANIC, 0));
    }

    #[test]
    fn cancelling_a_blocking_call_resolves_promptly() {
        let (tx, rx) = mpsc::channel();
        let token = CancellationToken::new();
        let slow = async {
            std::thread::sleep(std::time::Duration::from_secs(2));
            Ok(0u32)
        };
        unsafe { spawn_task::<u32, _>(guard(&tx), &token, run_blocking(slow)) };
        let start = std::time::Instant::now();
        token.cancel();
        assert_eq!(rx.recv().unwrap(), (0, crate::memory::CODE_CANCELLED, 0));
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
    }
}
