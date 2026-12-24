//! Bridges a Rust future to a .NET `TaskCompletionSource` via a single-fire callback.

use std::alloc::{alloc, dealloc, handle_alloc_error, Layout};
use std::cell::Cell;
use std::ffi::c_void;
use std::future::Future;
use std::marker::PhantomData;
use std::mem::ManuallyDrop;
use std::pin::Pin;
use std::ptr::{self, NonNull};
use std::sync::Arc;
use std::task::{Context, Poll};

use pin_project_lite::pin_project;

use crate::memory::{FfiOutcome, IntoFfi, RustError, RustResult};
use crate::panic::{catch, catch_async, guarded_drop, panic_message};
use crate::runtime::{enter, runtime, CancelCell};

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
/// CPU-bound bodies should use [`run_blocking`], which runs them on the blocking pool.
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
    let task = Bridged {
        fut: Some(fut),
        guard: Some(guard),
    };
    if !inline {
        // Known to pend: Tokio's task cell holds the future itself (one allocation).
        runtime().spawn(task);
        return;
    }
    let _context = enter();
    // The first poll has to happen where the future will stay (an `async` block cannot move
    // once polled), and a pending future must outlive this call, so it cannot be polled on
    // the stack. `TaskBox` reuses this thread's spare allocation instead.
    let mut task = TaskBox::new(task);
    let mut cx = Context::from_waker(futures::task::noop_waker_ref());
    // The user future is wrapped in `catch_async`, so only a panicking `Drop` of it can
    // unwind here. Dropping `task` then fires the guard's aborted outcome, exactly as
    // when Tokio drops a panicked task.
    match catch(|| Pin::new(&mut task).poll(&mut cx)) {
        // The allocation goes back to this thread's spares: no `malloc` / `free` per call.
        Ok(Poll::Ready(())) | Err(_) => guarded_drop(move || drop(task)),
        // Re-polled by a worker with a real waker; futures must tolerate that extra poll.
        // Tokio's task cell holds only the pointer; the future stays where it was polled.
        Ok(Poll::Pending) => drop(runtime().spawn(task)),
    }
}

// ---------------------------------------------------------------- task allocations

/// Spare task allocations are kept per size class: 128 B, 256 B, .. 4 KiB, 16-byte aligned.
const CLASSES: usize = 6;
const MIN_CLASS_SHIFT: u32 = 7;
const CLASS_ALIGN: usize = 16;

/// The size class whose layout covers `layout`, if any.
fn class_of(layout: Layout) -> Option<usize> {
    if layout.align() > CLASS_ALIGN {
        return None;
    }
    let shift = layout.size().next_power_of_two().trailing_zeros();
    let class = shift.saturating_sub(MIN_CLASS_SHIFT) as usize;
    (class < CLASSES).then_some(class)
}

fn class_layout(class: usize) -> Layout {
    // Cannot fail: a power of two of at most 4 KiB, with a power-of-two alignment.
    Layout::from_size_align(1 << (class as u32 + MIN_CLASS_SHIFT), CLASS_ALIGN).unwrap()
}

/// At most one spare allocation per class and thread (null: none).
struct Spares([Cell<*mut u8>; CLASSES]);

impl Drop for Spares {
    fn drop(&mut self) {
        for (class, spare) in self.0.iter().enumerate() {
            let ptr = spare.get();
            if !ptr.is_null() {
                // SAFETY: every spare was allocated with `class_layout(class)`, holds no value
                // and is owned by this thread-local alone.
                unsafe { dealloc(ptr, class_layout(class)) };
            }
        }
    }
}

thread_local! {
    static SPARES: Spares = const { Spares([const { Cell::new(ptr::null_mut()) }; CLASSES]) };
}

#[cfg(test)]
thread_local! {
    /// Allocations `TaskBox::new` made on this thread instead of reusing a spare.
    static FRESH: Cell<usize> = const { Cell::new(0) };
}

/// Takes this thread's spare of `class`, if it has one. `try_with`: during thread-local
/// teardown there are no spares.
fn take_spare(class: usize) -> Option<*mut u8> {
    SPARES
        .try_with(|s| s.0[class].replace(ptr::null_mut()))
        .ok()
        .filter(|p| !p.is_null())
}

/// Keeps `ptr` (an empty allocation of `class_layout(class)`) as this thread's spare;
/// `false` when there already is one (or during teardown): the caller frees it.
fn keep_spare(class: usize, ptr: *mut u8) -> bool {
    SPARES
        .try_with(|s| {
            let free = s.0[class].get().is_null();
            if free {
                s.0[class].set(ptr);
            }
            free
        })
        .unwrap_or(false)
}

/// A heap-pinned future, like `Pin<Box<F>>`, whose allocation is recycled through a small
/// per-thread cache (`SPARES`): an async call that completes during its inline first poll
/// (no-op bodies, cache hits) costs no `malloc` / `free` once its thread has a spare. A
/// nested call on the same thread (e.g. from a callback) finds no spare and allocates.
struct TaskBox<F> {
    ptr: NonNull<F>,
    _owns: PhantomData<F>,
}

// SAFETY: `TaskBox` owns its `F` exactly like `Box<F>` does; the spare cache it returns the
// memory to is per-thread and only touched through `try_with`.
unsafe impl<F: Send> Send for TaskBox<F> {}
// Like `Box`: moving the pointer never moves the future.
impl<F> Unpin for TaskBox<F> {}

impl<F> TaskBox<F> {
    fn new(value: F) -> Self {
        let layout = Layout::new::<F>();
        assert!(layout.size() > 0, "task futures are never zero-sized");
        let class = class_of(layout);
        let raw = class.and_then(take_spare).unwrap_or_else(|| {
            #[cfg(test)]
            FRESH.with(|n| n.set(n.get() + 1));
            // SAFETY: non-zero size (asserted above; a class layout is larger still).
            unsafe { alloc(class.map_or(layout, class_layout)) }
        });
        let Some(ptr) = NonNull::new(raw as *mut F) else {
            handle_alloc_error(layout)
        };
        // SAFETY: `ptr` is a fresh or spare allocation that nothing else uses, at least as
        // large and as aligned as `F` (`class_of` only picks a class layout covering both).
        unsafe { ptr.as_ptr().write(value) };
        Self {
            ptr,
            _owns: PhantomData,
        }
    }
}

impl<F: Future> Future for TaskBox<F> {
    type Output = F::Output;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        // SAFETY: `ptr` holds a live `F` that never moves: it is dropped in place before its
        // memory is reused or freed (`Drop` below), which is the pinning guarantee. `&mut self`
        // gives exclusive access.
        unsafe { Pin::new_unchecked(&mut *self.ptr.as_ptr()) }.poll(cx)
    }
}

impl<F> Drop for TaskBox<F> {
    fn drop(&mut self) {
        /// Recycles or frees the memory, also when `F`'s destructor panics.
        struct Release(*mut u8, Layout);
        impl Drop for Release {
            fn drop(&mut self) {
                let class = class_of(self.1);
                if !class.is_some_and(|c| keep_spare(c, self.0)) {
                    // SAFETY: allocated by `TaskBox::new` with exactly this layout; its value
                    // has been dropped and nothing refers to it any more.
                    unsafe { dealloc(self.0, class.map_or(self.1, class_layout)) };
                }
            }
        }
        let _release = Release(self.ptr.as_ptr() as *mut u8, Layout::new::<F>());
        // SAFETY: `ptr` holds a live `F`; it is dropped exactly once, here.
        unsafe { ptr::drop_in_place(self.ptr.as_ptr()) };
    }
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
        let _ = tx.send((o.is_ok, o.error().map_or(0, |e| e.code), unsafe {
            o.value.assume_init()
        }));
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

    fn fresh() -> usize {
        FRESH.with(Cell::get)
    }

    #[test]
    fn ready_inline_calls_reuse_one_allocation() {
        let (tx, rx) = mpsc::channel();
        let mut before = 0;
        for i in 0..100 {
            if i == 1 {
                // The first round filled this thread's spare of each size class used.
                before = fresh();
            }
            spawn_task::<u32, _>(guard(&tx), None, async move { Ok(i) });
            assert_eq!(rx.try_recv().unwrap(), (1, 0, i));
            // Ready-inline panics and already-cancelled calls recycle the allocation too.
            spawn_task::<u32, _>(guard(&tx), None, async { panic!("boom") });
            assert_eq!(rx.try_recv().unwrap(), (0, crate::memory::CODE_PANIC, 0));
            let token = Arc::new(CancelCell::default());
            token.cancel();
            spawn_task::<u32, _>(guard(&tx), Some(token), std::future::pending());
            assert_eq!(
                rx.try_recv().unwrap(),
                (0, crate::memory::CODE_CANCELLED, 0)
            );
        }
        assert_eq!(fresh(), before, "a ready-inline call allocated its task");
    }

    #[test]
    fn pending_calls_take_the_spare_and_resolve_on_a_worker() {
        let (tx, rx) = mpsc::channel();
        spawn_task::<u32, _>(guard(&tx), None, async { Ok(1) });
        assert_eq!(rx.try_recv().unwrap(), (1, 0, 1));
        let before = fresh();
        // The pending call takes the spare to Tokio; the next call allocates a new one.
        spawn_task::<u32, _>(guard(&tx), None, async {
            tokio::task::yield_now().await;
            Ok(2)
        });
        spawn_task::<u32, _>(guard(&tx), None, async { Ok(3) });
        assert_eq!(fresh(), before + 1);
        let mut got = [rx.recv().unwrap(), rx.recv().unwrap()];
        got.sort();
        assert_eq!(got, [(1, 0, 2), (1, 0, 3)]);

        // Pending, then panicking on a worker.
        spawn_task::<u32, _>(guard(&tx), None, async {
            tokio::task::yield_now().await;
            panic!("later boom")
        });
        assert_eq!(rx.recv().unwrap(), (0, crate::memory::CODE_PANIC, 0));
    }

    /// Ready at once; panics when dropped.
    struct PanicOnDrop;
    impl Future for PanicOnDrop {
        type Output = RustResult<u32>;
        fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<RustResult<u32>> {
            Poll::Ready(Ok(1))
        }
    }
    impl Drop for PanicOnDrop {
        fn drop(&mut self) {
            panic!("drop boom");
        }
    }

    #[test]
    fn a_panicking_future_drop_inline_resolves_aborted_and_recycles_the_allocation() {
        let (tx, rx) = mpsc::channel();
        spawn_task::<u32, _>(guard(&tx), None, async { Ok(0) });
        assert_eq!(rx.try_recv().unwrap(), (1, 0, 0));
        let before = fresh();
        spawn_task::<u32, _>(guard(&tx), None, PanicOnDrop);
        assert_eq!(rx.try_recv().unwrap(), (0, crate::memory::CODE_ABORTED, 0));
        assert!(rx.try_recv().is_err());
        spawn_task::<u32, _>(guard(&tx), None, async { Ok(5) });
        assert_eq!(rx.try_recv().unwrap(), (1, 0, 5));
        assert_eq!(
            fresh(),
            before,
            "the panicking task's allocation was not recycled"
        );
    }

    #[test]
    fn size_classes_cover_their_layouts() {
        assert_eq!(class_of(Layout::new::<u8>()), Some(0));
        assert_eq!(class_of(Layout::new::<[u8; 128]>()), Some(0));
        assert_eq!(class_of(Layout::new::<[u8; 129]>()), Some(1));
        assert_eq!(class_of(Layout::new::<[u8; 4096]>()), Some(CLASSES - 1));
        assert_eq!(class_of(Layout::new::<[u8; 4097]>()), None);
        assert_eq!(class_of(Layout::from_size_align(64, 32).unwrap()), None);
        for class in 0..CLASSES {
            assert_eq!(class_of(class_layout(class)), Some(class));
        }
        // A future too large for a class still works (allocated and freed exactly).
        let (tx, rx) = mpsc::channel();
        let big = [7u8; 8192];
        spawn_task::<u32, _>(guard(&tx), None, async move { Ok(big[100] as u32) });
        assert_eq!(rx.try_recv().unwrap(), (1, 0, 7));
    }
}
