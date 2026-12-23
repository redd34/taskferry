//! FFI ABI structs, the global Tokio runtime, and the task/stream bridges
//! used by `#[dotnet_export]`-generated shims.

pub mod callback;
pub mod data;
pub mod elements;
pub mod memory;
pub mod object;
pub mod panic;
pub mod runtime;
pub mod stream_bridge;
pub mod task_bridge;

pub use callback::{
    AsyncFunc, AsyncFuncCall, Callback, CallbackArg, CallbackError, CallbackErrorKind,
    CallbackReturn, Func,
};
pub use data::FfiData;
pub use elements::{FfiElement, FfiField};
pub use memory::{
    ErrorCode, FfiBytes, FfiError, FfiObject, FfiOption, FfiOutcome, FfiOwnedSlice, FfiPrimitive,
    FfiReadOnlySlice, FfiSlice, FfiString, FfiValue, IntoFfi, IntoFfiVec, RustError, RustResult,
};
pub use task_bridge::{spawn_task, CompletionCallback, CompletionGuard};

/// Version of the C ABI shared by `taskferry-core` and `Taskferry.Runtime`.
/// Bump on any `#[repr(C)]` layout or call-protocol change; .NET refuses to load
/// a library whose version differs from the one it was built for.
pub const ABI_VERSION: u32 = 3;

#[no_mangle]
pub extern "C" fn taskferry_abi_version() -> u32 {
    ABI_VERSION
}
