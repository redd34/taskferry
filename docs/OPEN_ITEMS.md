# Open work items

Status of the four phases and the deliberate deviations from the original spec are in the
`## Status` section of [CLAUDE.md](../CLAUDE.md). Known defects are in [BUGS.md](BUGS.md); what has been tested is in [TESTING.md](TESTING.md).

## Verification gaps

- **W2 — Test on .NET 8.** Done: `Taskferry.Tests` and `Taskferry.AotSmoke` target `net8.0;net9.0`;
  `verify.sh` runs the suite and the NativeAOT publish on both (84/84 on each, macOS arm64, 2026-12-11).
  CI is configured for Linux x64/arm64, macOS arm64/x64 and Windows x64; the workflow as it stands on this branch
  has not run on GitHub yet (BUGS B14). `samples/QuickStart` is still `net9.0` only: multi-targeting it is not
  a one-line change, because `dotnet run` / `dotnet publish` then need `-f` in `verify.sh`, the README quick
  start and the CI `packages` job.
- **W3 — Compile-fail tests for the macro.** Done: `crates/taskferry-macros/tests/ui.rs` runs 25
  `trybuild` compile-fail cases (`tests/ui/`) and 3 run-pass cases (`tests/run/`).
- **W4 — Generator unit tests.** Done: `Taskferry.Generator.Tests` (46 tests over hand-written manifests).
- **W5 — Tests without regression coverage.** Three fixes in BUGS.md ("Fixed" table, rows marked —)
  still have no automated test.
- **W6 — Sanitizers.** Done locally ([ASSURANCE.md](ASSURANCE.md)): `scripts/miri.sh` (Tree Borrows with strict
  provenance on the host, `i686-unknown-linux-gnu` and `i686-pc-windows-msvc`; Stacked Borrows on the host with two
  tests skipped for a `futures::stream::unfold` false positive reproduced without taskferry code; no UB found) and
  `scripts/asan.sh` (macOS arm64: `Taskferry.Tests` 84/84, no reports). CI: `.github/workflows/assurance.yml` (pull
  requests, weekly, on demand). Open: the Linux ASan and win-x86 jobs have not run yet (BUGS B14); Miri ignores
  leaks (B20); no NativeAOT coverage on win-x86.

## Features

- **F1 — More types.** Done: `Option<T>`, `#[repr(C)]` records, fieldless enums, `Vec<String>`
  returns, `Vec<String>` / `&[&str]` parameters, enums inside records and slices, `bool` record fields, exported objects as returns
  (`T`, `Arc<T>`, in `Option` / `RustResult`, sync and async) and as `&T` / `Arc<T>` parameters, async
  constructors (`async fn open(..) -> RustResult<Self>` → `OpenAsync`). Open: `Option` of borrowed types, `bool` slice /
  `Vec` elements, `&mut self` (via a lock), objects as stream items, `Option<&T>` / `Vec<T>` of objects,
  objects in callbacks.
- **F2 — Free functions.** Done (`#[dotnet_export] fn`, C# `<Library>Functions` or `class = ..`).
- **F3 — Backtraces.** Done: `RustFfiException.RustLocation` and `RustBacktrace`. Backtrace capture follows
  `RUST_BACKTRACE` / `RUST_LIB_BACKTRACE`, overridden by `TASKFERRY_BACKTRACE` (`0` disables), overridden by
  `taskferry_core::panic::set_backtrace_capture` / `RustLibrary.SetBacktraceCapture(bool)` (undone by
  `reset_backtrace_capture` / `ResetBacktraceCapture()`). Caveats in BUGS B16.
- **F3b — Typed errors.** Done: `RustError::with_code`, the `ErrorCode` trait with `RustError::from_coded`, surfaced
  as `RustFfiException.ErrorCode`.
- **F4 — Configurable runtime.** Done ([CONFIGURATION.md](CONFIGURATION.md)): `taskferry_core::runtime::configure`,
  `TASKFERRY_WORKER_THREADS` / `TASKFERRY_MAX_BLOCKING_THREADS`, and `RustLibrary.ConfigureRuntime` from .NET. A
  `#[dotnet_export]` function cannot configure its own runtime, because every exported call starts it. The C#
  namespace is configurable too (`namespace = ..`, `TaskferryNamespace`).
- **F5 — Batched stream pulls.** Done for primitive and record items (`taskferry_stream_next_batch`, up to
  64 ready items per native call; see BUGS B10). Streams of `String` / `Vec<T>` / `Option` items still pull
  one item per call (with an inline fast path when the item is ready).
- **F6 — Stream item ownership.** Streams of `Vec<T>` hand the consumer one `IMemoryOwner<T>` per
  item that it must dispose; nothing enforces this. Opt-in leak tracking (`RustDiagnostics.TrackLeaks`) now reports
  undisposed owners, stream items included, with their creation stack.
- **F7 — Callbacks.** Done for synchronous delegates: `Callback<A>` parameters as `Action<..>`, and
  `Func<A, R>` parameters as `Func<.., R>` (R: `()`, primitive, `bool`, `String`, record, `Copy` enum; delegate
  exceptions and invalid enum values come back to Rust as `Err(CallbackError)`). Open:
  - **Async callbacks**: `Func<A, ValueTask>` awaited from a Rust future. Skipped as risky so far.
  - `Func` returning `Option<R>` or `Vec<T>`.
  - Callbacks inside records or `Option`, and as return types.
  - Resolved: callback and `Func` shape names are length-prefixed (`__tfy_cb_1A1B` vs `__tfy_cb_4A__B`;
    `__tfy_fn_3u323i32`, return type last), so they no longer collide.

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
- **P3 — Facade crate alone.** Resolved: the macro emits `::taskferry_core` when the crate depends on it
  directly (rustc `--extern`), else `::taskferry::__core`, so depending only on `taskferry` works.
- **P4 — `tokenizers` 1.0.** 1.0 is still a release candidate (1.0.0-rc.6). The example uses the newest stable
  release, 0.23.2, with the `fancy-regex` backend; it builds with Rust 1.85.
- **P5 — Benchmark baseline.** Resolved: `FfiBenchmarks` compares against hand-written `[LibraryImport]`
  calls (sync no-op, `Task.Run` around it, pinned span in + caller span out, a real marshalled `byte[]`); results
  are in the README and [TESTING.md](TESTING.md).
- **P6 — Native libraries in downstream packages.** `TaskferryPackRids` / `TaskferryNativeAsset` pack
  `runtimes/<rid>/native/` (docs/PACKAGING.md). Verified on macOS arm64 with a consumer app that has no Rust
  toolchain configured (`dotnet run` and NativeAOT publish). The multi-RID GitHub Actions recipe in the doc has
  not been run end to end.
- **P7 — `cargo fmt --check`.** Resolved: the workspace is formatted (`cargo fmt --all --check` passes).
