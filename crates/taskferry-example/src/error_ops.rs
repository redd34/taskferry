//! Helpers for `ErrorReportingTests`: panic locations, error codes and aborted tasks.

use std::ffi::c_void;

use futures::{stream, Stream, StreamExt};
use taskferry_core::{CompletionCallback, CompletionGuard, ErrorCode, RustError, RustResult};
use taskferry_macros::dotnet_export;

/// Application error type with stable codes (see `taskferry_core::ErrorCode`).
pub enum LookupError {
    NotFound,
    Forbidden,
}

impl std::fmt::Display for LookupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotFound => "not found",
            Self::Forbidden => "forbidden",
        })
    }
}

impl ErrorCode for LookupError {
    fn error_code(&self) -> i32 {
        match self {
            Self::NotFound => 404,
            Self::Forbidden => 403,
        }
    }
}

fn lookup(key: &str) -> Result<u32, LookupError> {
    match key {
        "secret" => Err(LookupError::Forbidden),
        "one" => Ok(1),
        _ => Err(LookupError::NotFound),
    }
}

/// Error reporting operations.
#[dotnet_export]
#[derive(Default)]
pub struct ErrorOps {}

#[dotnet_export]
impl ErrorOps {
    pub fn new() -> Self {
        Self::default()
    }

    /// Panics synchronously.
    pub fn panic_sync(&self) -> u32 {
        panic!("sync located")
    }

    /// Panics, before its first `.await` (inline first poll) or after it (Tokio worker).
    pub async fn panic_async(&self, after_yield: bool) -> RustResult<u32> {
        if after_yield {
            tokio::task::yield_now().await;
        }
        panic!("async located")
    }

    /// Yields 1, then panics.
    pub fn panic_stream(&self) -> impl Stream<Item = RustResult<u32>> {
        stream::iter(1..=2u32).map(|i| {
            if i == 2 {
                panic!("stream located")
            }
            Ok(i)
        })
    }

    /// Fails with the application-defined `code`.
    pub fn fail_with_code(&self, code: i32) -> RustResult<u32> {
        Err(RustError::with_code(code, "coded failure"))
    }

    /// Async [`Self::fail_with_code`].
    pub async fn fail_with_code_async(&self, code: i32) -> RustResult<u32> {
        tokio::task::yield_now().await;
        Err(RustError::with_code(code, "coded failure"))
    }

    /// Looks `key` up, converting a typed error with its code.
    pub fn lookup(&self, key: String) -> RustResult<u32> {
        lookup(&key).map_err(RustError::from_coded)
    }

    /// `?` on an error type without a code: code 0.
    pub fn parse(&self, text: String) -> RustResult<u32> {
        Ok(text.parse::<u32>()?)
    }
}

/// Hand-wired async export whose Tokio task is aborted before it completes: the
/// `CompletionGuard` is dropped unresolved and reports `CODE_ABORTED`.
///
/// # Safety
/// `callback(state, outcome)` must be sound to call once from any thread (.NET passes its
/// call context's GCHandle and static completion callback).
#[no_mangle]
pub unsafe extern "C" fn taskferry_example_aborted_async(
    state: *mut c_void,
    callback: CompletionCallback,
) {
    // SAFETY: caller contract above.
    let guard = unsafe { CompletionGuard::<u32>::new(state, callback) };
    let task = taskferry_core::runtime::runtime().spawn(async move {
        let _guard = guard;
        std::future::pending::<()>().await
    });
    task.abort();
}
