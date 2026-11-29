//! Global multi-thread Tokio runtime and the one-shot cancellation cells that
//! .NET `CancellationToken`s are bridged to.

use std::future::poll_fn;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, OnceLock};
use std::task::Poll;

use futures::task::AtomicWaker;
use tokio::runtime::{Builder, Runtime};
pub use tokio_util::sync::CancellationToken;

pub fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        Builder::new_multi_thread()
            .enable_all()
            .thread_name("taskferry")
            .build()
            .expect("failed to start the taskferry runtime")
    })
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
}
