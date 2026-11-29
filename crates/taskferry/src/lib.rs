//! Facade over [`taskferry_core`] (C-ABI types, Tokio runtime, task and stream bridges) and
//! [`dotnet_export`] (the attribute that generates the `extern "C"` shims and the bindings manifest).
//!
//! Depending on this crate alone is enough: `#[dotnet_export]` detects that `taskferry-core` is
//! not a direct dependency and emits paths through [`__core`] instead.

#[doc(inline)]
pub use taskferry_core::*;
pub use taskferry_macros::dotnet_export;

/// Path used by `#[dotnet_export]`-generated code when only this facade is a dependency.
#[doc(hidden)]
pub use taskferry_core as __core;
