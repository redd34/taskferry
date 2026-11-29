# Changelog

All notable changes to the crates (`taskferry`, `taskferry-core`, `taskferry-macros`) and the NuGet packages
(`Taskferry.Runtime`, `Taskferry.Generator`) are listed here. They share one version number.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow
[Semantic Versioning](https://semver.org/) (0.x: minor versions may break).

## [0.1.0] - Unreleased

First public release.

### Added

- `#[dotnet_export]` on structs and inherent impl blocks: sync methods, `async fn` as `Task<T>`,
  `impl Stream<Item = RustResult<T>>` as `IAsyncEnumerable<T>`, `CancellationToken` that aborts the Rust future,
  panics and errors as `RustFfiException`.
- Roslyn source generator (`Taskferry.Generator`) and MSBuild targets: one `TaskferryCargoTargetDir` property adds
  the bindings manifest and copies the native library to build and publish output, NativeAOT included.
- `Taskferry.Runtime` depends on `Taskferry.Generator`, so one `PackageReference` is enough.
- Opt-in packing of native libraries into `runtimes/<rid>/native/` of a library's own NuGet package
  (`TaskferryPackRids` or `TaskferryNativeAsset` items), with a TASKFERRY003 error for missing files.
- Facade crate `taskferry` re-exporting `taskferry-core` and `dotnet_export`.
- Docs: getting started, packaging (multi-RID CI recipe), troubleshooting, contributing, security policy.
- `rust-version` (MSRV 1.85) for the published crates; symbol packages (`.snupkg`) and Source Link repository
  metadata for the NuGet packages.

### Fixed (pre-release audit)

- Soundness, lifetime and error-handling issues found in review of the FFI shims, the task and stream bridges,
  and the generated C#; see [docs/BUGS.md](docs/BUGS.md) for the per-issue record and regression tests.
- README claims narrowed to what is implemented and tested (which values are copied, which guarantees have which
  test); benchmark numbers from a simulated baseline withdrawn pending a fair re-run.

### Infrastructure

- CI: Linux x64/arm64, macOS arm64/x64, Windows x64; tests on .NET 8 and .NET 9; NativeAOT on both; the sample
  built from the packed NuGet packages on Linux, macOS and Windows; MSRV, rustfmt and clippy jobs; all actions
  pinned to commit SHAs.
- Release workflow: one version checked across the tag, `Cargo.toml` and `Directory.Build.props`; trusted
  publishing to crates.io and nuget.org from a protected `release` environment; re-runnable publish steps;
  GitHub Release with the packages attached.

[0.1.0]: https://github.com/redd34/taskferry/releases/tag/v0.1.0
