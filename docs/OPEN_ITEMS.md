# Open work items

Status of the four phases and the deliberate deviations from the original spec are in the
`## Status` section of [CLAUDE.md](../CLAUDE.md). Known defects are in [BUGS.md](BUGS.md); what has been tested is in [TESTING.md](TESTING.md).

## Verification gaps

- **W2 — Test on .NET 8.** Done: `Taskferry.Tests` and `Taskferry.AotSmoke` target `net8.0;net9.0`;
  `verify.sh` runs the suite and the NativeAOT publish on both (22/22 on each, macOS arm64, 2026-11-29).
  CI runs it on Linux x64/arm64, macOS arm64/x64 and Windows x64 (the arm64 Linux and x64 macOS legs are new
  and have not run yet). `samples/QuickStart` is still `net9.0` only.
- **W3 — Compile-fail tests for the macro.** Rejections (self-borrowing streams, `&mut self`,
  unsupported types, reserved parameter names) were checked by hand. Add `trybuild` tests.
- **W4 — Generator unit tests.** `Taskferry.Generator` is only tested end to end through the
  example crate. Add snapshot tests over hand-written manifests (static methods, unit-returning
  async, name clashes, keyword parameter names).
- **W5 — Tests without regression coverage.** Several fixes in BUGS.md ("Fixed" table, rows marked —)
  have no automated test.
- **W6 — Sanitizers.** Run the Rust tests under Miri and the .NET suite against an ASan build of
  the cdylib.

## Features

- **F1 — More types.** Done: `Option<T>`, `#[repr(C)]` records, fieldless enums, `Vec<String>`
  returns. Open: opaque exported structs as parameters / returns of other methods, `Vec<String>` /
  `&[&str]` parameters, `Option` of borrowed types, enums inside records, `&mut self` (via a lock),
  async constructors.
- **F2 — Free functions.** Done (`#[dotnet_export] fn`, C# `<Library>Functions` or `class = ..`).
- **F3 — Backtraces.** Capture the panic location and backtrace into `RustFfiException` (see B4).
- **F4 — Configurable runtime.** The C# namespace is configurable (`namespace = ..`,
  `TaskferryNamespace`); the Tokio runtime is still a fixed global multi-thread runtime with
  default settings.
- **F5 — Batched stream pulls.** One native round trip per item keeps backpressure simple but
  costs a task hop per element; a `next_batch(n)` pull would cut that for fast streams.
- **F6 — Stream item ownership.** Streams of `Vec<T>` hand the consumer one `IMemoryOwner<T>` per
  item that it must dispose; nothing enforces this.

## Packaging

- **P1 — Publish the NuGet packages.** Release automation is in place (`.github/workflows/release.yml`:
  version check, trusted publishing with token fallback, `--skip-duplicate`, GitHub Release with the
  packages). `Taskferry.Runtime` now depends on `Taskferry.Generator`. Package-only consumption
  (`PackageReference`, build, run, NativeAOT publish of `samples/QuickStart`) is a CI job on Linux, macOS and
  Windows; locally verified on macOS arm64 only so far. Remaining: the first actual publish (owner action, see
  CONTRIBUTING.md "Releasing"); a package icon.
- **P2 — Publish to crates.io.** Not blocked any more (the name is decided: Taskferry). `cargo publish
  --dry-run` passes, with full verification, for `taskferry-core`, `taskferry-macros` and the new facade
  `taskferry` (one multi-package invocation). Waiting only on the first release.
- **P3 — Facade crate needs `taskferry-core` as a direct dependency.** `#[dotnet_export]` emits
  `::taskferry_core::...` paths, so a crate that depends only on `taskferry` fails to compile
  (`E0433: could not find taskferry_core`). Fix in the macro: emit paths through a hidden re-export that is
  resolvable from either crate (for example resolve the crate name with `proc-macro-crate`, or have the facade
  re-export `taskferry_core` under `taskferry::__private` and let the macro accept a `crate = ...` argument).
- **P4 — `tokenizers` 1.0.** The example pins `tokenizers` 0.21; a 1.0 release candidate exists.
- **P5 — Benchmark baseline.** `FfiBenchmarks.MarshalledByteArray` simulates copy-in/copy-out
  marshalling rather than using a real marshalled P/Invoke. The README numbers were withdrawn until a fair
  matrix is re-run.
- **P6 — Native libraries in downstream packages.** `TaskferryPackRids` / `TaskferryNativeAsset` pack
  `runtimes/<rid>/native/` (docs/PACKAGING.md). Verified on macOS arm64 with a consumer app that has no Rust
  toolchain configured (`dotnet run` and NativeAOT publish). The multi-RID GitHub Actions recipe in the doc has
  not been run end to end.
- **P7 — `cargo fmt --check` fails on `main`.** The new CI lint job enforces rustfmt; several files in
  `taskferry-core` are not formatted yet. Run `cargo fmt --all` once.
