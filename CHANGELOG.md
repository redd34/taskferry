# Changelog

All notable changes to the crates (`taskferry`, `taskferry-core`, `taskferry-macros`) and the NuGet packages
(`Taskferry.Runtime`, `Taskferry.Generator`) are listed here. They share one version number.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow
[Semantic Versioning](https://semver.org/) (0.x: minor versions may break).

## [Unreleased]

### Added

- Async callbacks (#9): `AsyncFunc<A, R>` parameters bind to C# `Func<.., CancellationToken, ValueTask<R>>`
  (`ValueTask` for `R = ()`; the same `A` and `R` as `Func<A, R>`). `f.call(arg)` starts the delegate and returns a
  `Send + 'static` future of `Result<R, CallbackError>`; the task may finish on any .NET thread. A delegate that
  finishes synchronously completes the call without allocating on the .NET side. Dropping the future first (the
  exported call was cancelled, a stream was dropped) cancels the delegate's token. New
  `CallbackErrorKind::Cancelled` for cancelled tasks; `RustCallbacks.PendingAsyncCalls` and
  `RustCallbacks.LiveCancellationSources` count calls in flight. Manifest shape `asyncfunc<..->..>` (manifest
  version 6); the C ABI is unchanged (ABI 3: new `FfiCancelToken` struct and function-pointer types only).
- `&mut self` methods: `#[dotnet_export(mutable)]` on a struct keeps the object behind a Tokio mutex that every
  exported method (`&self` or `&mut self`, sync, async, `#[taskferry(blocking)]` or stream-returning) holds for its
  whole call; async calls hold it across their awaits and queue for it in call order. Such a struct needs only
  `Send`, not `Sync` (unless it has async `&self` methods). A sync call waits for the lock (also while an async call holds it); a sync call back into
  the same object from a callback the object's own method invoked fails with an error instead of deadlocking.
  `mutable` objects cannot be `&T` / `Arc<T>` / `&[Arc<T>]` parameters, `self: Arc<Self>` receivers or `Arc<T>` / `Vec<Arc<T>>`
  returns (return them by value); the C# surface is unchanged. `&mut self` on a struct without `mutable` is a
  compile error naming the fix.
- `Func<A, R>` callbacks may return `Option<R>` (C# `T?` / `string?`) for every `R` already supported except `()`,
  `Vec<T>` / `Option<Vec<T>>` of a primitive, record or enum (C# `ReadOnlyMemory<T>` / `ReadOnlyMemory<T>?`) and
  `Vec<String>` (`string[]`) (#8). Returned memory is copied into a Rust `Vec` (enum elements validated) through the
  new `FfiSliceSink` while .NET pins it for that call only.
- Exported objects in collections as parameters: `&[Arc<T>]` / `Vec<Arc<T>>` become `ReadOnlySpan<T>` (`T[]` on
  stream methods, where `&[Arc<T>]` is rejected), `Option<Vec<Arc<T>>>` becomes `T[]?`. Every element is kept
  alive for the call (a null element throws `ArgumentNullException`, a disposed one `ObjectDisposedException`,
  before Rust is called), and Rust takes its own reference to each before the call returns, so async calls are
  safe when .NET disposes the objects right after starting them.
- `Option<Vec<Arc<T>>>` returns (sync, async, in `RustResult`, as stream items) as `T[]?`.
- `&[bool]` / `Vec<bool>` parameters (also `Option<Vec<bool>>`), returns (also in `Option` / `RustResult`) and
  stream items, as C# `ReadOnlySpan<bool>` / `ReadOnlyMemory<bool>` / `IMemoryOwner<bool>`. Rust rejects element
  bytes other than 0 / 1 coming from .NET with a `RustFfiException`. Manifest version 6.
- Package icon for `Taskferry.Runtime` and `Taskferry.Generator` (#7).

### Changed

- Manifest version 6: rebuild the Rust crate and the .NET project together (`Taskferry.Generator` rejects other
  versions).
- `&[&T]` of an exported object is rejected with a dedicated message (take `&[Arc<T>]`).

## [0.1.0] - 2026-12-11

First public release. Put `#[dotnet_export]` on Rust structs, impl blocks and functions; the
`Taskferry.Generator` source generator turns them into C# classes with `ValueTask`, `IAsyncEnumerable<T>`,
`IMemoryOwner<T>` and `CancellationToken` support. NativeAOT-compatible, .NET 8 and .NET 9, ABI 3, manifest
version 5.

### Calls and lifetimes

- Sync methods; `async fn` as `ValueTask` / `ValueTask<T>` (pooled `IValueTaskSource` contexts, a cancelled
  token aborts the Rust future); `impl Stream<Item = RustResult<T>>` as `IAsyncEnumerable<T>` (pull-based, with
  backpressure; breaking out of `await foreach` drops the Rust stream).
- Exported structs become `SafeHandle`-backed C# classes. Async methods and streams keep their object alive
  (`Arc`), so disposing it while a call is in flight is safe.
- Exported objects cross the boundary: return `T` / `Arc<T>` (also in `Option`, `RustResult`, from `async fn` and
  free functions), take `&T` / `Arc<T>` / `Option<&T>` / `Option<Arc<T>>` parameters (a disposed argument throws
  `ObjectDisposedException`; async calls take their own reference), stream objects, return `Vec<Arc<T>>` as `T[]`.
- Async constructors: `async fn open(..) -> RustResult<Self>` becomes `static ValueTask<T> OpenAsync(..)`
  (`new` → `CreateAsync`).
- Free functions become static methods of `<Library>Functions` (or `class = ".."`).
- `#[taskferry(blocking)]` runs an async body on Tokio's blocking pool; `#[taskferry(skip)]` leaves a method out.

### Types

- Primitives, `bool`, `&[T]` / `Vec<T>` (zero-copy `ReadOnlySpan<T>` in, `IMemoryOwner<T>` out), `&str` /
  `String`, `Option<T>` (`T?`), `Vec<String>` (`string[]`), `&[&str]` / `Vec<String>` parameters
  (`ReadOnlySpan<string>`).
- `#[repr(C)]` `Copy` records as C# sequential structs (layout checked when the library loads), including enum and
  `bool` fields; fieldless enums with an explicit `#[repr(..)]`. Values coming from .NET are validated: an
  undefined enum value or a `bool` byte other than 0 / 1 is an error, never undefined behaviour.
- `Callback<A>` parameters as `Action<..>` delegates that Rust can store, clone and call from any thread
  (exceptions go to `RustCallbacks.UnhandledException`).
- `Func<A, R>` parameters as `Func<.., R>` delegates that return a value to Rust (`R`: `()`, primitive, `bool`,
  `String`, record, enum); a delegate exception or an invalid value comes back as `Err(CallbackError)`.

### Errors and diagnostics

- Rust errors and panics surface as `RustFfiException` with `RustLocation` (panic `file:line:col`), an optional
  `RustBacktrace`, and typed error codes (`RustError::with_code`, the `ErrorCode` trait). A chained panic hook keeps
  caught panics off stderr (`TASKFERRY_PANIC_STDERR=1` prints them).
- `RustDiagnostics`: live handles, buffers and cancel cells, context pool statistics, and opt-in leak tracking for
  undisposed `IMemoryOwner<T>` (`TASKFERRY_TRACK_LEAKS=1`) with the creation stack trace.
- Generator diagnostics TFY001–TFY009 (see docs/TROUBLESHOOTING.md); compile errors from `#[dotnet_export]` for
  unsupported shapes, including two exported types with the same name in one crate.

### Configuration and packaging

- Tokio runtime: `TASKFERRY_WORKER_THREADS`, `TASKFERRY_MAX_BLOCKING_THREADS`, `taskferry_core::runtime::configure`,
  `RustLibrary.ConfigureRuntime`; context pool bound (default 1024 per async signature):
  `RustTaskBridge.MaxPooledContexts`, `TASKFERRY_MAX_POOLED_CONTEXTS`. See docs/CONFIGURATION.md.
- One `PackageReference` to `Taskferry.Runtime` (it brings `Taskferry.Generator`); one MSBuild property,
  `TaskferryCargoTargetDir`, wires the bindings manifest and copies the native library to build and publish
  output, NativeAOT included. Optional packing of native libraries into `runtimes/<rid>/native/`
  (docs/PACKAGING.md).
- Facade crate `taskferry` (re-exports `taskferry-core` and `dotnet_export`); MSRV 1.85.
- ABI handshake (`taskferry_abi_version`) when a library loads; symbols are crate-prefixed and signature-hashed, and
  exports are resolved lazily per method.

### Performance

Apple M-series, .NET 9 (see docs/TESTING.md for methodology and the full tables):

- Sync call ~25 ns; async call that completes inline ~130 ns with no managed or native allocation; 1,000 async
  calls in flight allocate nothing per call.
- Streams are pulled in batches of ready items (up to 64 per native call): ~43 ns per `u32` item, ~105–145 ns per
  `String` / `Vec<T>` item.
- Zero-copy buffers in both directions; `&str` arguments are encoded on the stack or into pooled buffers.

### Known limitations

- Callbacks run synchronously on the calling Rust thread and cannot be async or return `Option` / `Vec`.
- Undisposed `IMemoryOwner<T>` leak their Rust buffer (no finalizer, by design; use leak tracking to find them).
- Overloads are not generated; objects cannot be record fields or callback arguments.
- See [docs/BUGS.md](docs/BUGS.md) and [docs/OPEN_ITEMS.md](docs/OPEN_ITEMS.md) for the full list, and for the
  record of issues fixed before this release with their regression tests.

### Assurance

- CI on Linux x64/arm64, macOS arm64/x64 and Windows x64, .NET 8 and .NET 9, NativeAOT on both, and a sample built
  from the packed NuGet packages; MSRV, rustfmt and clippy.
- Miri (Tree and Stacked Borrows, including 32-bit targets), an AddressSanitizer run of the .NET suite, and a
  32-bit Windows job (`.github/workflows/assurance.yml`, docs/ASSURANCE.md).

[0.1.0]: https://github.com/redd34/taskferry/releases/tag/v0.1.0
