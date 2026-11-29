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
- Attribute options: `library = ".."`, `namespace = ".."`, `class = ".."` (free functions; default
  `<Library>Functions`); `#[taskferry(skip)]`; `#[taskferry(blocking)]` runs an async body on Tokio's blocking pool.
- Roslyn source generator (`Taskferry.Generator`) and MSBuild targets: one `TaskferryCargoTargetDir` property adds
  the bindings manifest and copies the native library to build and publish output, NativeAOT included.
  `TaskferryLibrary`, `TaskferryNamespace` and `TaskferryManifest` properties; diagnostics TFY001–TFY007.
- `Taskferry.Runtime` depends on `Taskferry.Generator`, so one `PackageReference` is enough.
- Opt-in packing of native libraries into `runtimes/<rid>/native/` of a library's own NuGet package
  (`TaskferryPackRids` or `TaskferryNativeAsset` items), with a TASKFERRY003 error for missing files.
- Facade crate `taskferry` re-exporting `taskferry-core` and `dotnet_export`; it works as the only dependency.
- ABI handshake: `taskferry_abi_version` (ABI 2) is checked when a library is loaded.
- Docs: getting started, packaging (multi-RID CI recipe), troubleshooting, contributing, security policy.
- `rust-version` (MSRV 1.85) for the published crates; symbol packages (`.snupkg`) and Source Link repository
  metadata for the NuGet packages.

### Performance

- Async calls use pooled `IValueTaskSource` contexts (one reused `GCHandle` each) and one-shot cancel cells; an
  already-cancelled token returns without native work.
- Async bodies are polled once inline: a future that is already ready completes synchronously without a Tokio task.
  The synchronous prefix of an async body runs on the caller's thread.
- Streams: inline fast path for ready items; streams of primitives and records are pulled in batches of up to 64
  ready items per native call.
- `&str` arguments: a native buffer for async calls, `stackalloc` / `ArrayPool` for sync calls.

### Fixed (pre-release audit)

- Soundness: borrowed parameters with named lifetimes are rejected and shims borrow through a local scope;
  slice borrows reject null-with-length and misaligned pointers; disposing a pinned `IMemoryOwner<T>` defers the
  free; sync methods run inside the Tokio context; a panicking stream is dropped after reporting the panic once.
- .NET runtime: concurrent `MoveNextAsync` throws; cleanup paths no longer leak on exceptions; stream items that
  arrive after `DisposeAsync` are freed.
- Bindings pipeline: the manifest is written only by real builds, next to the artifact
  (`<target>/[<triple>/]<profile>/taskferry-bindings.json`, manifest version 3); exports are resolved lazily per
  method; symbols are crate-prefixed and signature-hashed (`tfy_<crate>__<Struct>__<fn>_<hash>`); generated C# is
  `global::`-qualified.
- See [docs/BUGS.md](docs/BUGS.md) for the per-issue record and regression tests.

### Infrastructure

- CI: Linux x64/arm64, macOS arm64/x64, Windows x64; tests on .NET 8 and .NET 9; NativeAOT on both; the sample
  built from the packed NuGet packages on Linux, macOS and Windows; MSRV, rustfmt and clippy jobs; all actions
  pinned to commit SHAs.
- Release workflow: one version checked across the tag, `Cargo.toml` and `Directory.Build.props`; trusted
  publishing to crates.io and nuget.org from a protected `release` environment; re-runnable publish steps;
  GitHub Release with the packages attached.

[0.1.0]: https://github.com/redd34/taskferry/releases/tag/v0.1.0
