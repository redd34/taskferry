# Changelog

All notable changes to the crates (`taskferry`, `taskferry-core`, `taskferry-macros`) and the NuGet packages
(`Taskferry.Runtime`, `Taskferry.Generator`) are listed here. They share one version number.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow
[Semantic Versioning](https://semver.org/) (0.x: minor versions may break).

## [0.1.0] - Unreleased

First public release.

### Added

- `#[dotnet_export]` on structs, inherent impl blocks and free functions: sync methods, `async fn` as
  `ValueTask` / `ValueTask<T>`, `impl Stream<Item = RustResult<T>>` as `IAsyncEnumerable<T>`, `CancellationToken`
  that aborts the Rust future, panics and errors as `RustFfiException`.
- Types: primitives, `bool`, `&[T]`, `&str`, `String`, `Vec<T>`, `Option<T>`, `#[repr(C)]` `Copy` records (C#
  sequential structs, layout checked when the library loads), fieldless enums with an explicit `#[repr(..)]`
  (incoming values validated), `Vec<String>` returns as `string[]`, `self: Arc<Self>` receivers.
- Exported objects across the boundary: a `#[dotnet_export]` struct `T` / `Arc<T>` can be returned (also as
  `Option<..>`, `RustResult<..>`, from `async fn` and free functions) and becomes the generated SafeHandle class;
  `&T` / `Arc<T>` parameters take the generated class (AddRef'd for the call, `ObjectDisposedException` when
  disposed; async calls clone the `Arc` before returning, so disposing the argument mid-flight is safe). Async
  constructors: an `async fn` without receiver returning `Self` / `RustResult<Self>` becomes
  `static ValueTask<T> NameAsync(.., CancellationToken)` (`new` → `CreateAsync`). Manifest version 5;
  `taskferry_core::FfiObject`; diagnostic TFY008 (object used by value: parameter, slice element, record
  field, callback argument).
- More object shapes: streams of exported objects (`T`, `Arc<T>`, `Option<Arc<T>>`, `Vec<Arc<T>>` items) as
  `IAsyncEnumerable<TWrapper>` (each item a wrapper the consumer disposes; prefetched items not consumed are
  released on break, dispose, cancellation or error); `Option<&T>` / `Option<Arc<T>>` parameters as a nullable
  wrapper (one handle argument, null for `None`); `Vec<Arc<T>>` returns as `T[]` (`ObjectArrayConverter`).
  Additive manifest type strings (`option<ref<T>>`, `vec<T>` of a struct): still manifest version 5.
- `&[&str]` / `Vec<String>` parameters (`ReadOnlySpan<string>`; `string[]` on stream methods); enums as record
  fields and as `&[T]` / `Vec<T>` elements, validated when they come from .NET.
- `Callback<A>` parameters: .NET `Action<..>` delegates that Rust can store, clone and call from any thread,
  released when the last clone drops. Delegate exceptions are raised on `RustCallbacks.UnhandledException`;
  `RustCallbacks.LiveCallbacks` counts held delegates.
- `Func<A, R>` parameters: .NET `Func<.., R>` delegates that return a value to Rust (`R`: `()`, a primitive,
  `bool`, `String`, a record or `Copy` enum). `call` returns `Result<R, CallbackError>`: a delegate exception
  (`"<type>: <message>"`) or an undefined enum value is an `Err` (converts into `RustError` with `?`), not an
  `UnhandledException` event. Strings come back through `FfiStringSink` (Rust copies the UTF-16 characters;
  nothing crosses allocators). Manifest version 5.
- Error reporting: `RustFfiException.RustLocation` (panic `file:line:col`) and `RustBacktrace` (when enabled by
  `RUST_BACKTRACE`, `TASKFERRY_BACKTRACE` or `RustLibrary.SetBacktraceCapture`); a chained panic hook keeps
  caught panics off stderr (`TASKFERRY_PANIC_STDERR=1` prints them); typed error codes (`RustError::with_code`,
  the `ErrorCode` trait with `RustError::from_coded`, `RustFfiException.ErrorCode`); `RustErrorCode.Aborted` /
  `IsAborted` for a Rust task dropped without completing. Rust API: `panic::install_panic_hook`,
  `set_backtrace_capture`, `catch`, `catch_future`.
- Configurable Tokio runtime: `taskferry_core::runtime::configure`, `TASKFERRY_WORKER_THREADS` /
  `TASKFERRY_MAX_BLOCKING_THREADS`, `RustLibrary.ConfigureRuntime(RustRuntimeOptions)` (native export
  `taskferry_runtime_configure`). See docs/CONFIGURATION.md.
- `RustDiagnostics`: live handles, buffers and cancel cells across loaded libraries, context pool statistics, and
  opt-in leak tracking for undisposed `IMemoryOwner<T>` (`TrackLeaks`, `TASKFERRY_TRACK_LEAKS=1` or the AppContext
  switch `Taskferry.TrackLeaks`; `LeakDetected` event with the creation stack trace).
- Configurable call context pool: `RustTaskBridge.MaxPooledContexts`, runtimeconfig `Taskferry.MaxPooledContexts`,
  `TASKFERRY_MAX_POOLED_CONTEXTS`.
- Attribute options: `library = ".."`, `namespace = ".."`, `class = ".."` (free functions; default
  `<Library>Functions`); `#[taskferry(skip)]`; `#[taskferry(blocking)]` runs an async body on Tokio's blocking pool.
- Roslyn source generator (`Taskferry.Generator`) and MSBuild targets: one `TaskferryCargoTargetDir` property adds
  the bindings manifest and copies the native library to build and publish output, NativeAOT included.
  `TaskferryLibrary`, `TaskferryNamespace` and `TaskferryManifest` properties; diagnostics TFY001–TFY008.
- `Taskferry.Runtime` depends on `Taskferry.Generator`, so one `PackageReference` is enough.
- Opt-in packing of native libraries into `runtimes/<rid>/native/` of a library's own NuGet package
  (`TaskferryPackRids` or `TaskferryNativeAsset` items), with a TASKFERRY003 error for missing files.
- Facade crate `taskferry` re-exporting `taskferry-core` and `dotnet_export`; it works as the only dependency.
- ABI handshake: `taskferry_abi_version` (ABI 3) is checked when a library is loaded.
- Docs: getting started, packaging (multi-RID CI recipe), troubleshooting, contributing, security policy.
- `rust-version` (MSRV 1.85) for the published crates; symbol packages (`.snupkg`) and Source Link repository
  metadata for the NuGet packages.
- `bool` fields in `#[dotnet_export]` records: a `byte` (0 / 1) behind a `bool` property in C#; any other byte
  from .NET is rejected with a `RustFfiException`, never read as a `bool`.
- `RustLibrary.ResetBacktraceCapture()` / `taskferry_core::panic::reset_backtrace_capture` (native export
  `taskferry_reset_backtrace_capture`): undoes `SetBacktraceCapture`, so capture follows the environment again.
- Example and showcase: `TokenizerEngine.EncodeBatch` / `EncodeBatchAsync` (rayon), `samples/TokenizerShowcase`
  comparing it with Microsoft.ML.Tokenizers (`scripts/showcase.sh`, `scripts/fetch-showcase-data.sh`,
  docs/SHOWCASE.md).

### Changed (breaking for builds from earlier commits)

- ABI 3: `FfiError` is `{ code, error_code, message, location, backtrace }` (8 + 12P bytes) and outcome code 5
  (`CODE_ABORTED`) was added. A `CompletionGuard` dropped without completing (task abort, runtime shutdown) now
  reports aborted instead of cancelled, so .NET no longer sees it as a cancellation unless the caller's token
  was cancelled.
- `RustError` has new pub fields (`error_code`, `location`, `backtrace`); struct-literal construction breaks.
- Manifest version 4 (new type strings `callback<..>`, `slice<str>`, `vec<string>` parameters, enums in records and
  slices); the generator rejects version 3.
- Records implement `FfiField` instead of `FfiPrimitive`; by-value records cross as `MaybeUninit<Record>` (same
  C ABI).
- The context pool is a lock-protected stack that grows on demand up to its bound, behind the lock-free single
  slot. The default bound is 1024 per async signature (was 2 × `ProcessorCount`, clamped to 8–64);
  `RustTaskBridge.DefaultMaxPooledContexts`, `RustDiagnostics.ResetPoolStats()`.
- `RustFfiException.ToString()` includes only the first `BacktraceLinesInToString` (20) lines of the Rust
  backtrace, with a count of the rest; `RustBacktrace` still holds all of it.
- Callback trampolines and argument structs are named with length-prefixed type names
  (`__tfy_cb_3u32`, `__tfy_cbargs_5Pixel6string4bool`), so shapes such as `callback<A__B>` and
  `callback<A,B>` no longer collide.
- Rust releases of callbacks that arrive after `AppDomain.ProcessExit` are skipped instead of freeing the
  `GCHandle` while the runtime shuts down, and delegates are no longer called from then on: an `Action`
  trampoline returns at once, a `Func` trampoline returns an error to Rust (`RustCallbacks.ShutdownStarted` is
  public; `RustCallbacks.RefuseAfterExit`, `ProcessExitingMessage`).
- Lowering `RustTaskBridge.MaxPooledContexts` releases idle pooled contexts above the new bound at once.
- Callback and func argument structs are emitted once per library, keyed by name (one lowering helper for both).
- `RustBatchAsyncEnumerator<T>` became `RustBatchAsyncEnumerator<TNative, T, TConv>` (it now serves every stream);
  the one-item `RustAsyncEnumerator<TNative, T, TConv>`, no longer used by generated code, was removed.
- The example uses `tokenizers` 0.23.2 (was 0.21) and `encode_fast`; its counting allocator is striped per thread.

### Performance

- Async calls use pooled `IValueTaskSource` contexts (one reused `GCHandle` each) and one-shot cancel cells; an
  already-cancelled token returns without native work.
- Async bodies are polled once inline: a future that is already ready completes synchronously without a Tokio task.
  The synchronous prefix of an async body runs on the caller's thread.
- Streams: inline fast path for ready items; every stream is pulled in batches of ready items (up to 64 per native
  call, 16 for `String` / `Vec<T>` / `Option` / `Vec<String>` items, which are converted as they are consumed).
- A .NET thread enters the Tokio runtime context once and stays in it, instead of on every call (`Runtime::enter`
  takes a mutex shared by all threads).
- Async completions and batch pulls read the outcome in place instead of copying it (the error part is read only
  on failure).
- `&str` arguments: a native buffer for async calls, `stackalloc` / `ArrayPool` for sync calls.
- Generated sync methods are `[SkipLocalsInit]` and do not zero their outcome or `stackalloc` buffers (about
  2–5 ns per call).
- An async call that completes during its inline first poll reuses a per-thread spare task allocation instead of
  boxing its future (no native allocation per call); stream pulls known to pend are spawned without an extra `Box`.
- Batched stream pulls catch panics once per batch instead of once per item.
- Success outcomes leave the error part uninitialised (`FfiOutcome::err` is `MaybeUninit<FfiError>`, read it with
  `FfiOutcome::error()`; same layout, no ABI change). `FfiError::none` was removed.

### Fixed (pre-release audit)

- A cancelled stream stopped only after serving the items already fetched by the last batch (up to 15 more
  items, or 63 for plain values); it now throws `OperationCanceledException` at the next `MoveNextAsync` and
  returns the buffered items to Rust on dispose.
- Soundness: borrowed parameters with named lifetimes are rejected and shims borrow through a local scope;
  slice borrows reject null-with-length pointers, and misaligned slices (32-bit .NET arrays of 8-byte-aligned
  records) are copied into an aligned buffer and validated instead of being rejected; disposing a pinned `IMemoryOwner<T>` defers the
  free; sync methods run inside the Tokio context; a panicking stream is dropped after reporting the panic once.
- .NET runtime: concurrent `MoveNextAsync` throws; cleanup paths no longer leak on exceptions; stream items that
  arrive after `DisposeAsync` are freed.
- Bindings pipeline: the manifest is written only by real builds, next to the artifact
  (`<target>/[<triple>/]<profile>/taskferry-bindings.json`, manifest version 3); exports are resolved lazily per
  method; symbols are crate-prefixed and signature-hashed (`tfy_<crate>__<Struct>__<fn>_<hash>`); generated C# is
  `global::`-qualified.
- `Option<String>` parameters no longer allocate a `byte[]` per call (BUGS B12).
- Two exported types with the same name in one library could bind to the wrong C# type (possible memory
  corruption): the generator now reports TFY009 and binds neither, and `#[dotnet_export]` rejects a second
  exported item with an already used name in the same crate with a compile error (BUGS B21).
- A `#[dotnet_export]` record or enum named `Func` or `Callback` can be a parameter (BUGS B27).
- `&[bool]` / `Vec<bool>` get a dedicated compile error instead of the generic unsupported-type one.
- A batched stream pull whose cursor was freed meanwhile could turn a panicking stream `Drop` into a failed pull and
  leak the items already written to the .NET buffer; the pull now succeeds and the panic goes to stderr (BUGS B24).
- See [docs/BUGS.md](docs/BUGS.md) for the per-issue record and regression tests.

### Infrastructure

- CI: Linux x64/arm64, macOS arm64/x64, Windows x64; tests on .NET 8 and .NET 9; NativeAOT on both; the sample
  built from the packed NuGet packages on Linux, macOS and Windows (`samples/QuickStart` targets net8.0 and
  net9.0; both are run and NativeAOT-published); MSRV, rustfmt and clippy jobs; all actions
  pinned to commit SHAs.
- Assurance: `scripts/miri.sh` (Miri, Tree and Stacked Borrows, also on i686 targets), `scripts/asan.sh` (the
  .NET suite against an AddressSanitizer build), and `.github/workflows/assurance.yml` (Miri, Linux ASan, win-x86;
  on pull requests, weekly and on demand). Layout-parity tests are written in terms of pointer size and cover
  32-bit targets.
- Release workflow: one version checked across the tag, `Cargo.toml` and `Directory.Build.props`; trusted
  publishing to crates.io and nuget.org from a protected `release` environment; re-runnable publish steps;
  GitHub Release with the packages attached.

[0.1.0]: https://github.com/redd34/taskferry/releases/tag/v0.1.0
