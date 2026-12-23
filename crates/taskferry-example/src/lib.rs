//! Reference cdylib for `taskferry`.

mod async_callback_ops;
mod bool_ops;
mod callback_ops;
mod cross_ops;
mod data_ops;
mod diag_ops;
mod edge_ops;
mod error_ops;
mod func_callback_ops;
mod hardening_ops;
mod hf_tokenizer;
mod mutable_ops;
mod object_ops;
mod option_borrowed_ops;
mod perf_ops;
mod stress_ops;
mod types_ops;

use std::ffi::c_void;

use taskferry_core::runtime::CancelCell;
use taskferry_core::{
    spawn_task, CompletionCallback, CompletionGuard, FfiOwnedSlice, FfiReadOnlySlice,
};

/// Phase-1 hand-wired export (no macro): what `#[dotnet_export]` generates for
/// `async fn(data: &[u8]) -> Vec<u8>`. Kept as a test of the core ABI on its own.
///
/// # Safety
/// `data` must stay pinned until `callback` has run; `cancel` is null or valid for one
/// pointer write (the caller releases the cell written there).
#[no_mangle]
pub unsafe extern "C" fn taskferry_example_transform_async(
    data: FfiReadOnlySlice<u8>,
    cancel: *mut *const CancelCell,
    state: *mut c_void,
    callback: CompletionCallback,
) {
    // SAFETY: .NET passes its call context's GCHandle and its static completion callback.
    let guard = unsafe { CompletionGuard::<FfiOwnedSlice<u8>>::new(state, callback) };
    // SAFETY: .NET keeps `data` pinned until the callback, which only fires
    // after the future below (the sole user of `data`) has been dropped.
    let data: &'static [u8] = unsafe { data.as_slice() };
    // SAFETY: `cancel` validity is the caller's contract.
    let cancel = unsafe { CancelCell::export(cancel) };
    spawn_task::<Vec<u8>, _>(guard, cancel, async move {
        tokio::task::yield_now().await;
        Ok(data.iter().map(|b| b ^ 0xFF).collect())
    });
}
