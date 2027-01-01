# Changelog

All notable changes to the crates (`taskferry`, `taskferry-core`, `taskferry-macros`) and the NuGet packages
(`Taskferry.Runtime`, `Taskferry.Generator`, `Taskferry.Templates`) are listed here. They share one version number.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow
[Semantic Versioning](https://semver.org/) (0.x: minor versions may break).

## [Unreleased]

### Changed

- `taskferry-macros` requires `syn` 3 (was 2). Generated shims, symbol names and the manifest are unchanged.

## [0.2.1] - 2027-01-01

A hardening release: clearer errors where 0.2.0 failed inside generated code or at run time. The ABI version (3),
the manifest version (6) and the symbol names are unchanged, so 0.2.1 crates work with 0.2.0 packages and the
reverse; see "Versioning and compatibility" in the README.

### Added

- `TFY010`: one generator error when the project's C# language version is below 11, instead of CS8936 / CS8706 errors
  in generated files.

### Changed

- `#[cfg]` on a method, field, variant or parameter inside a `#[dotnet_export]` item is a compile error at the
  attribute. It used to compile only where the condition was true and failed in generated code elsewhere, with the
  manifest listing the member either way. Put `#[cfg]` on a separate `#[dotnet_export]` item or impl block.
- `pub unsafe fn` can no longer be exported (compile error at `unsafe`); it used to be bound as an ordinary safe .NET
  method.
- `taskferry` depends on exactly its own version of `taskferry-core` and `taskferry-macros`.
- `taskferry-macros` requires `quote` 1.0.35 and `proc-macro2` 1.0.83, and `taskferry-core` `pin-project-lite` 0.2.6:
  the versions their other dependencies already needed.
- Types and members of `Taskferry.Runtime` that exist only for generated code are marked `[EditorBrowsable(Never)]`
  and no longer show in IntelliSense; the API is unchanged, and `dotnet pack` now validates it against 0.2.0.

### Fixed

- `dotnet build -r linux-musl-x64` / `linux-musl-arm64` with `TaskferryCrate` (and builds on a musl SDK) pass
  `-C target-feature=-crt-static` to cargo, unless `RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS` or the per-target variable is
  set; before, rustc refused to produce the cdylib. Checked up to what cargo receives; not yet linked on Alpine in CI.
- A native library that is missing or built for another platform fails with a `DllNotFoundException` /
  `BadImageFormatException` that names the library, the runtime identifier, the process architecture and the
  application directory and lists the usual causes; the loader's message is the inner exception.
- Generated bindings no longer raise CS1591 when the project sets `GenerateDocumentationFile` (which broke
  `TreatWarningsAsErrors`); the `taskferry-lib` template generates the documentation file, so Rust doc comments reach
  package consumers.
- A failed cargo build is a single `TASKFERRY006` error with the exit code, the crate directory and the first compiler
  error, instead of one error per output line; for a build with `--target` it names `rustup target add <triple>`.
- `TASKFERRY002` for a crate that builds no cdylib says to add `[lib] crate-type = ["cdylib"]` to its `Cargo.toml`.
- `#[dotnet_export] impl` blocks that name their struct by a path (`impl engine::Engine`, `impl crate::engine::Engine`,
  `impl super::Engine`) no longer fail with E0425.
- Types passed through a `macro_rules!` `$t:ty` fragment, or written in parentheses, are recognised as `&str`, `&[T]`,
  `&[&str]`, `()`, `impl Stream<..>` and object references instead of "unsupported parameter / return type".
- A `#[deprecated]` exported function or method no longer produces a deprecation warning from its generated shim.
- The "unsupported return type" error for `Pin<Box<dyn Stream<..>>>` / `BoxStream<..>` says to return
  `impl Stream<Item = RustResult<T>>`.
- After renaming a cdylib crate in place, the manifest's `default_library` is the new name even when the old one sorts
  first.
- A `taskferry-bindings/.lock` left by an interrupted build no longer stalls the next build for 30 s on Linux and
  macOS; a wait of more than 2 s prints a note naming the lock file.
- A bindings manifest that cannot be replaced (for example held open on Windows) is retried briefly and then reported
  with a warning, instead of staying stale silently.
- The Visual Studio / `dotnet watch` up-to-date check no longer lists a `build.rs` that does not exist, and watches
  `Cargo.lock`, `.cargo/config.toml` and `rust-toolchain.toml` of the crate.
- `Taskferry.Runtime` ships its XML documentation file.
- NuGet packages are published in dependency order (Generator, Runtime, Templates), and the release workflow installs
  the template from nuget.org afterwards to check what it published.

### Documentation

- The requirement is the .NET 8 SDK or newer, not .NET 10; the templates target `net10.0` by default (pass
  `--Framework net8.0` or `net9.0` on an older SDK).
- README: a "Supported platforms" table (musl and win-arm64 are not tested in CI) and a "Versioning and
  compatibility" section.
- The workaround for stale bindings (BUGS B13) was wrong: deleting `taskferry-bindings/` does not regenerate the
  manifest for crates cargo has cached; recompile the exporting crates (`cargo clean [--release] -p <crate>`).
- New known issue B32: after switching between build configurations cargo has cached, the manifest describes the
  configuration compiled last, not the library on disk.
- The library template says to merge the `taskferry` crate update and the `Taskferry.Runtime` update together.

## [0.2.0] - 2027-01-01

### Added

- `dotnet build` runs cargo: set `TaskferryCrate` to the crate's directory. `dotnet watch` follows `.rs` files, and
  `dotnet publish -r <rid>` builds for that platform.
- `Taskferry.Templates`: `dotnet new taskferry` (a console app with a crate) and `dotnet new taskferry-lib` (a NuGet
  package with native libraries for every platform, and its GitHub Actions workflow).
- `#[dotnet_export(data)]` structs: strings, lists, maps, options and nested structs, copied to and from C# records.
- `TaskferryVisibility=internal` keeps the generated types out of a library's public API.
- `AsyncFunc<A, R>` parameters: Rust awaits a C# `async` delegate (`Func<.., CancellationToken, ValueTask<R>>`), and
  dropping the call cancels its token.
- `#[dotnet_export(mutable)]` structs may have `&mut self` methods; every exported method locks the object for its whole
  call.
- `Func<A, R>` delegates may return `Option<R>`, `Vec<T>`, `Option<Vec<T>>` and `Vec<String>`.
- `Option<Callback<A>>`, `Option<Func<A, R>>` and `Option<AsyncFunc<A, R>>` parameters: nullable delegates in C#.
- `CallbackError::stack_trace()`: the .NET stack trace of a failed `Func` or `AsyncFunc` delegate, while backtrace
  capture is on (off by default).
- Lists of exported objects as parameters (`&[Arc<T>]`, `Vec<Arc<T>>`, `Option<Vec<Arc<T>>>`), and
  `Option<Vec<Arc<T>>>` returns.
- `&[bool]` and `Vec<bool>` parameters, returns and stream items.
- `Vec<T>` parameters of enums that are not `Clone`.
- `Option<&str>` and `Option<&[T]>` parameters, as `string?` and `ReadOnlyMemory<T>?`; the slice is read in place.

### Changed

- Manifest version 6: use the same version of the crates and the NuGet packages.
- `taskferry_core::FfiValue::from_ffi` is an `unsafe fn`, and `Vec<T>` implements `IntoFfi` through the new `IntoFfiVec`
  trait. This only affects code that uses these traits directly.
- `#[dotnet_export] impl` with `self` methods or constructors on a type that is not an exported object (no
  `#[dotnet_export]`, a record or an enum) is a Rust compile error. Before, the methods were skipped with warning TFY003.

### Fixed

- An exported function may have a parameter with its own name.

### Documentation

- `samples/HtmlRewriter`: streaming HTML rewriting with Cloudflare's `lol_html`, compared with AngleSharp and
  HtmlAgilityPack.
- Shorter README; types, callbacks and errors moved to docs/REFERENCE.md, with a pattern for Apache Arrow.

## [0.1.1] - 2026-12-23

### Fixed

- Exported stream methods taking `&self` now compile in edition 2024 crates.

### Changed

- .NET 10 and 11 are tested; `Taskferry.Runtime` adds a `net10.0` build.
- Both NuGet packages have an icon.

### Documentation

- README and getting-started example now use the `taskferry` crate alone and are built in CI.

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

[0.2.1]: https://github.com/redd34/taskferry/releases/tag/v0.2.1
[0.2.0]: https://github.com/redd34/taskferry/releases/tag/v0.2.0
[0.1.1]: https://github.com/redd34/taskferry/releases/tag/v0.1.1
[0.1.0]: https://github.com/redd34/taskferry/releases/tag/v0.1.0
