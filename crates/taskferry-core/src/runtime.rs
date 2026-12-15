//! Global multi-thread Tokio runtime and the one-shot cancellation cells that
//! .NET `CancellationToken`s are bridged to.
//!
//! The runtime starts on first use (the first exported call). Until then it can be configured
//! with [`configure`], with the `TASKFERRY_WORKER_THREADS` / `TASKFERRY_MAX_BLOCKING_THREADS`
//! environment variables, or from .NET through [`taskferry_runtime_configure`]
//! (`RustLibrary.ConfigureRuntime`). See `docs/CONFIGURATION.md`.

use std::fmt;
use std::future::poll_fn;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::task::Poll;

use futures::task::AtomicWaker;
use tokio::runtime::{Builder, Runtime};
pub use tokio_util::sync::CancellationToken;

use crate::memory::FfiReadOnlySlice;

/// Worker thread count (default: one per CPU core). [`configure`] takes precedence.
pub const ENV_WORKER_THREADS: &str = "TASKFERRY_WORKER_THREADS";
/// Blocking-pool thread limit (default: Tokio's, 512). [`configure`] takes precedence.
pub const ENV_MAX_BLOCKING_THREADS: &str = "TASKFERRY_MAX_BLOCKING_THREADS";

type ConfigureFn = Box<dyn FnOnce(&mut Builder) + Send>;

struct InitState {
    started: bool,
    configure: Option<ConfigureFn>,
}

static INIT: Mutex<InitState> = Mutex::new(InitState {
    started: false,
    configure: None,
});

/// [`configure`] was called after the runtime had started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeAlreadyStarted;

impl fmt::Display for RuntimeAlreadyStarted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the taskferry Tokio runtime has already started; configure it before the first exported call")
    }
}

impl std::error::Error for RuntimeAlreadyStarted {}

/// Adjusts the Tokio builder used when the runtime starts.
///
/// `f` receives a multi-thread builder with `enable_all()`, thread name `taskferry` and the
/// environment variables already applied, so whatever it sets wins. Every call made before
/// the start applies, in call order. Fails once the runtime has started. Every exported call,
/// sync ones included, starts it, so a `#[dotnet_export]` function cannot configure it: call
/// this from Rust code that runs first, or use `RustLibrary.ConfigureRuntime` from .NET.
///
/// `f` runs while the runtime is being created and must not use it (no `tokio::spawn`). If
/// `f` panics or the configured builder fails to build, the runtime starts with the defaults
/// instead (with a message on stderr), rather than failing every call.
pub fn configure(
    f: impl FnOnce(&mut Builder) + Send + 'static,
) -> Result<(), RuntimeAlreadyStarted> {
    let mut state = INIT.lock().unwrap_or_else(PoisonError::into_inner);
    if state.started {
        return Err(RuntimeAlreadyStarted);
    }
    state.configure = Some(match state.configure.take() {
        None => Box::new(f),
        Some(previous) => Box::new(move |b: &mut Builder| {
            previous(b);
            f(b);
        }),
    });
    Ok(())
}

pub fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        let configure = {
            let mut state = INIT.lock().unwrap_or_else(PoisonError::into_inner);
            state.started = true;
            state.configure.take()
        };
        let env = |name: &str| std::env::var(name).ok();
        if let Some(configure) = configure {
            let mut builder = default_builder(env);
            match catch_unwind(AssertUnwindSafe(|| {
                configure(&mut builder);
                builder.build()
            })) {
                Ok(Ok(runtime)) => return runtime,
                Ok(Err(e)) => eprintln!(
                    "taskferry: the configured runtime failed to start ({e}); using the defaults"
                ),
                Err(p) => eprintln!(
                    "taskferry: runtime configuration panicked ({}); using the defaults",
                    crate::panic::panic_message(p)
                ),
            }
        }
        default_builder(env)
            .build()
            .expect("failed to start the taskferry runtime")
    })
}

/// Puts the calling thread inside the runtime context for the rest of the enclosing scope
/// (`let _context = runtime::enter();`), so shims may `tokio::spawn`.
///
/// `Runtime::enter` costs about 15 ns per call (it locks Tokio's seed-generator mutex, shared
/// by every thread, and clones the handle's `Arc`). A thread outside any Tokio context, which
/// is what a .NET thread is, is therefore entered once and stays entered (`None`). A thread
/// already in a context (a Tokio worker or blocking thread, ours or another runtime's) is
/// entered per call (`Some`) so the guard nesting Tokio checks stays intact.
pub(crate) fn enter() -> Option<tokio::runtime::EnterGuard<'static>> {
    thread_local! {
        // `const` and `Copy`: no destructor, so readable even while the thread exits.
        static PINNED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if PINNED.with(std::cell::Cell::get) {
        return None;
    }
    if tokio::runtime::Handle::try_current().is_ok() {
        return Some(runtime().enter());
    }
    // Never dropped: the thread keeps this context (its handle reference is released when
    // the thread's Tokio context is destroyed at thread exit).
    std::mem::forget(runtime().enter());
    PINNED.with(|p| p.set(true));
    None
}

/// The builder [`configure`] receives: defaults plus the environment variables read by `env`.
fn default_builder(env: impl Fn(&str) -> Option<String>) -> Builder {
    let mut builder = Builder::new_multi_thread();
    builder.enable_all().thread_name("taskferry");
    if let Some(n) = parse_thread_count(ENV_WORKER_THREADS, env(ENV_WORKER_THREADS)) {
        builder.worker_threads(n);
    }
    if let Some(n) = parse_thread_count(ENV_MAX_BLOCKING_THREADS, env(ENV_MAX_BLOCKING_THREADS)) {
        builder.max_blocking_threads(n);
    }
    builder
}

/// A positive thread count, or `None` (unset; an invalid value is reported and ignored).
fn parse_thread_count(name: &str, value: Option<String>) -> Option<usize> {
    let value = value?;
    match value.trim().parse::<usize>() {
        Ok(n) if n > 0 => Some(n),
        _ => {
            eprintln!("taskferry: ignoring {name}={value:?} (expected a positive integer)");
            None
        }
    }
}

/// [`taskferry_runtime_configure`] status codes.
pub const CONFIGURE_OK: i32 = 0;
pub const CONFIGURE_ALREADY_STARTED: i32 = 1;
pub const CONFIGURE_INVALID: i32 = 2;

/// [`configure`] for .NET (`RustLibrary.ConfigureRuntime`). A `0` count / size or an empty
/// name keeps the default. Returns [`CONFIGURE_OK`], [`CONFIGURE_ALREADY_STARTED`] or
/// [`CONFIGURE_INVALID`] (thread name null with a length, or not UTF-8).
///
/// # Safety
/// `thread_name` must be null (with length 0) or point to `thread_name_len` readable bytes
/// for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn taskferry_runtime_configure(
    worker_threads: usize,
    max_blocking_threads: usize,
    thread_stack_size: usize,
    thread_name: *const u8,
    thread_name_len: usize,
) -> i32 {
    let scope = ();
    let name = FfiReadOnlySlice {
        ptr: thread_name,
        len: thread_name_len,
    };
    // SAFETY: caller contract (readable for the call); `borrow_str` rejects null-with-length
    // and invalid UTF-8, and the name is copied before this function returns.
    let name = match unsafe { name.borrow_str(&scope) } {
        Ok(name) => name.to_owned(),
        Err(_) => return CONFIGURE_INVALID,
    };
    let result = configure(move |b| {
        if worker_threads > 0 {
            b.worker_threads(worker_threads);
        }
        if max_blocking_threads > 0 {
            b.max_blocking_threads(max_blocking_threads);
        }
        if thread_stack_size > 0 {
            b.thread_stack_size(thread_stack_size);
        }
        if !name.is_empty() {
            b.thread_name(name);
        }
    });
    match result {
        Ok(()) => CONFIGURE_OK,
        Err(RuntimeAlreadyStarted) => CONFIGURE_ALREADY_STARTED,
    }
}

/// One-shot cancellation flag for a single async call.
///
/// Ownership protocol (async shims, `cancel` out-parameter):
/// * .NET passes a non-null `*mut *const CancelCell` only when its `CancellationToken` can be
///   cancelled. The shim then allocates the cell with **two** strong references: one kept by
///   the Rust task, one written to `*cancel` for .NET.
/// * .NET may call [`taskferry_cancel_cell_cancel`] any number of times, from any thread,
///   until it calls [`taskferry_cancel_cell_release`] exactly once. It releases only after
///   `CancellationTokenRegistration.Dispose()` has returned (so no cancel callback can still be
///   running) *and* the completion callback has fired, whichever happens last.
/// * Rust drops its reference whenever the task finishes. Either side may therefore be last;
///   the `Arc` frees the cell exactly once and no finalizer is involved.
pub struct CancelCell {
    cancelled: AtomicBool,
    waker: AtomicWaker,
}

static LIVE_CELLS: AtomicI64 = AtomicI64::new(0);

/// Cancel cells currently allocated (leak diagnostics).
#[no_mangle]
pub extern "C" fn taskferry_live_cancel_cells() -> i64 {
    LIVE_CELLS.load(Ordering::Relaxed)
}

impl Default for CancelCell {
    fn default() -> Self {
        LIVE_CELLS.fetch_add(1, Ordering::Relaxed);
        Self {
            cancelled: AtomicBool::new(false),
            waker: AtomicWaker::new(),
        }
    }
}

impl Drop for CancelCell {
    fn drop(&mut self) {
        LIVE_CELLS.fetch_sub(1, Ordering::Relaxed);
    }
}

impl CancelCell {
    /// Allocates a cell for the shim's `cancel` out-parameter, or `None` when it is null.
    ///
    /// # Safety
    /// `out` must be null or valid for one pointer-sized write.
    pub unsafe fn export(out: *mut *const CancelCell) -> Option<Arc<CancelCell>> {
        if out.is_null() {
            return None;
        }
        let cell = Arc::new(CancelCell::default());
        // SAFETY: caller contract; the written strong reference is released by .NET.
        unsafe { out.write(Arc::into_raw(cell.clone())) };
        Some(cell)
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.waker.wake();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    /// Resolves once [`cancel`](Self::cancel) has been called.
    pub async fn cancelled(&self) {
        poll_fn(|cx| {
            if self.is_cancelled() {
                return Poll::Ready(());
            }
            // Register first, then re-check: a concurrent `cancel` either sees our waker or
            // its store is visible to the second load.
            self.waker.register(cx.waker());
            if self.is_cancelled() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await
    }
}

/// # Safety
/// `cell` must be a pointer written by an async shim that .NET has not released yet.
#[no_mangle]
pub unsafe extern "C" fn taskferry_cancel_cell_cancel(cell: *const CancelCell) {
    // SAFETY: .NET holds its strong reference until `taskferry_cancel_cell_release`.
    let cell = unsafe { &*cell };
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cell.cancel())).is_err() {
        // Only a panicking waker could get here; never unwind into .NET.
        eprintln!("taskferry: panic while waking a cancelled task");
    }
}

/// Releases .NET's reference to `cell`.
///
/// # Safety
/// `cell` must be a pointer written by an async shim; call exactly once per cell.
#[no_mangle]
pub unsafe extern "C" fn taskferry_cancel_cell_release(cell: *const CancelCell) {
    // SAFETY: this is .NET's single strong reference (see the protocol on `CancelCell`).
    let cell = unsafe { Arc::from_raw(cell) };
    crate::panic::guarded_drop(move || drop(cell));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_pins_plain_threads_and_scopes_tokio_threads() {
        std::thread::spawn(|| {
            assert!(
                enter().is_none(),
                "a plain thread is entered once, for good"
            );
            assert!(tokio::runtime::Handle::try_current().is_ok());
            assert!(enter().is_none());
            let _spawned = tokio::spawn(async {});
        })
        .join()
        .unwrap();

        // A Tokio worker already has a context: the guard is scoped, and dropping it (LIFO)
        // leaves the worker's own context in place.
        let (tx, rx) = std::sync::mpsc::channel();
        runtime().spawn(async move {
            let guard = enter();
            let scoped = guard.is_some();
            drop(guard);
            tx.send(scoped && tokio::runtime::Handle::try_current().is_ok())
                .unwrap();
        });
        assert!(rx.recv().unwrap());
    }

    #[test]
    fn cell_is_shared_and_released_once_by_each_side() {
        let mut out = std::ptr::null();
        let rust = unsafe { CancelCell::export(&mut out) }.unwrap();
        assert_eq!(Arc::strong_count(&rust), 2);
        unsafe { taskferry_cancel_cell_cancel(out) };
        assert!(rust.is_cancelled());
        unsafe { taskferry_cancel_cell_release(out) };
        assert_eq!(Arc::strong_count(&rust), 1);
        assert!(unsafe { CancelCell::export(std::ptr::null_mut()) }.is_none());
    }

    #[test]
    fn thread_counts_parse_positive_integers_only() {
        let parse = |v: &str| parse_thread_count("X", Some(v.to_string()));
        assert_eq!(parse("4"), Some(4));
        assert_eq!(parse(" 2 "), Some(2));
        assert_eq!(parse("0"), None);
        assert_eq!(parse("-1"), None);
        assert_eq!(parse("many"), None);
        assert_eq!(parse_thread_count("X", None), None);
    }

    #[test]
    fn env_vars_size_the_default_builder() {
        let env = |name: &str| match name {
            ENV_WORKER_THREADS => Some("3".to_string()),
            ENV_MAX_BLOCKING_THREADS => Some("5".to_string()),
            _ => None,
        };
        let rt = default_builder(env).build().unwrap();
        assert_eq!(rt.metrics().num_workers(), 3);
    }
}
