# Open work items

Status of the four phases and the deliberate deviations from the original spec are in the
`## Status` section of [CLAUDE.md](../CLAUDE.md). Known defects are in [BUGS.md](BUGS.md); what has been tested is in [TESTING.md](TESTING.md).

## Verification gaps

- **W2 — Test on every .NET version the packages run on.** Done: `Taskferry.Tests` and `Taskferry.AotSmoke` target
  `net8.0;net9.0;net10.0;net11.0`; `verify.sh` runs the suite and the NativeAOT publish on all four.
  CI is configured for Linux x64/arm64, macOS arm64/x64 and Windows x64; it was
  green on GitHub with .NET 8 and 9 (PR #2), and .NET 10 and 11 were added in PR #12. `samples/QuickStart` targets the same four: `verify.sh` runs it on each, the
  CI `packages` job runs and NativeAOT-publishes it per framework (`-f`), and the README quick start passes
  `-f net10.0`.
- **W3 — Compile-fail tests for the macro.** Done: `crates/taskferry-macros/tests/ui.rs` runs 59
  `trybuild` compile-fail cases (`tests/ui/`) and 11 run-pass cases (`tests/run/`).
- **W4 — Generator unit tests.** Done: `Taskferry.Generator.Tests` (93 tests over hand-written manifests).
- **W5 — Tests without regression coverage.** Done: every fix in BUGS.md ("Fixed" table) names its test;
  the last three (methods shadowed by `Arc`, panicking `Drop` in teardown, pinning a disposed
  `RustMemoryManager`) got tests that fail with their fix reverted.
- **W6 — Sanitizers.** Done locally ([ASSURANCE.md](ASSURANCE.md)): `scripts/miri.sh` (Tree Borrows with strict
  provenance on the host, `i686-unknown-linux-gnu` and `i686-pc-windows-msvc`; Stacked Borrows on the host with three
  tests skipped for a `futures::stream::unfold` false positive reproduced without taskferry code; no UB found) and
  `scripts/asan.sh` (macOS arm64: `Taskferry.Tests` 208/208, no reports). CI: `.github/workflows/assurance.yml` (pull
  requests, weekly, on demand). Open: Miri ignores
  leaks (B20). The NativeAOT step for win-x86 (net9.0 to net11.0) has run on CI: green on 2026-12-24 for the last
  commit of the 0.2.0 pull request (#28).
- **W7 — Versions that must work together.** Open: a CI job that builds a project with the crates of one 0.x patch
  release and the NuGet packages of another (and the previous patch release against the current one), to test the
  promise in the README's "Versioning and compatibility". Today nothing tests it.
- **W8 — Platforms without CI.** Open: `linux-musl-x64`, `linux-musl-arm64` and `win-arm64` are known to
  `TaskferryPackRids` but nothing in this repository's CI builds or runs them (README, "Supported platforms").

## Features

- **F1 — More types.** Done: `Option<T>`, `#[repr(C)]` records, fieldless enums, `Vec<String>`
  returns, `Vec<String>` / `&[&str]` parameters, enums inside records and slices, `bool` record fields, exported objects as returns
  (`T`, `Arc<T>`, in `Option` / `RustResult`, sync and async, `Vec<Arc<T>>`, `Option<Vec<Arc<T>>>`) and as `&T` /
  `Arc<T>` / `Option<&T>` / `Option<Arc<T>>` / `&[Arc<T>]` / `Vec<Arc<T>>` / `Option<Vec<Arc<T>>>` parameters, objects as
  stream items, async constructors (`async fn open(..) -> RustResult<Self>` → `OpenAsync`), `&mut self` methods (sync,
  async, blocking and stream) on `#[dotnet_export(mutable)]` structs, which keep the object behind a Tokio mutex every
  method takes (issue #10; sharp edges in BUGS B31), `bool` slice / `Vec` elements (F9), data structs (F10),
  `Option<&str>` / `Option<&[T]>` parameters (issue #17). Open: objects in the places F8 lists.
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
- **F5 — Batched stream pulls.** Done for every item type (`taskferry_stream_next_batch`): up to 64 ready
  primitive / record / enum / `bool` items per native call, up to 16 for items that own Rust memory (`String`,
  `Vec<T>`, `Option<..>` of those, `Vec<String>`). Buffered items stay native until consumed; an early break
  returns the rest to Rust (BUGS B10).
- **F6 — Stream item ownership.** Streams of `Vec<T>` hand the consumer one `IMemoryOwner<T>` per
  item that it must dispose; nothing enforces this. Opt-in leak tracking (`RustDiagnostics.TrackLeaks`) now reports
  undisposed owners, stream items included, with their creation stack.
- **F7 — Callbacks.** Done for synchronous delegates: `Callback<A>` parameters as `Action<..>`, and
  `Func<A, R>` parameters as `Func<.., R>` (R: `()`, primitive, `bool`, `String`, record, `Copy` enum, `Option` of
  those, `Vec<T>` / `Option<Vec<T>>` as `ReadOnlyMemory<T>` / `ReadOnlyMemory<T>?`, `Vec<String>` as `string[]`;
  delegate exceptions and invalid enum values come back to Rust as `Err(CallbackError)`). Open:
  - Resolved (#9): **async callbacks**. `AsyncFunc<A, R>` parameters as `Func<.., CancellationToken, ValueTask<R>>`
    (the same `A` / `R` as `Func`), awaited by Rust; dropping the Rust call cancels the delegate's token. Open: a
    delegate whose task does not finish synchronously costs a `GCHandle` to its `CancellationTokenSource` and the
    state machine of the `async` method awaiting it (a pooled `IValueTaskSource` continuation would avoid both); a
    source is newly allocated for every call except one per thread recycled after a synchronous completion.
    `AsyncFunc` returning what `Func` cannot (below) is open with it.
  - `Func` returning `Option<Vec<String>>`, objects (F8) or nested `Option`s.
  - Resolved (#8): `Func` returning `Option<R>` and `Vec<T>` (manifest 6). Vectors are copied into Rust through an
    `FfiSliceSink` while .NET pins its memory for the `write` call only.
  - Callbacks inside records, and as return types. Resolved (first step of #19): `Option<Callback<A>>`,
    `Option<Func<A, R>>` and `Option<AsyncFunc<A, R>>` parameters are nullable delegates (a null handle is `None`).
  - Resolved (#20): a failed `Func` / `AsyncFunc` call carries the exception's .NET stack trace
    (`CallbackError::stack_trace`) while backtrace capture (F3) is on.
  - Resolved: `CallbackShape` and `FuncShape` share one argument-lowering helper (`LowerCallbackArgs`) that adds
    argument structs to the shape table keyed by name, so each is emitted once per library (no CS0102 risk).
  - Resolved (B23): after `AppDomain.ProcessExit` trampolines no longer call delegates (`Func` gets an error).
- **F8 — Objects, remaining.** Exported objects in records and in callbacks (arguments and `Func` returns);
  `&[&T]` parameters (rejected by the parser: take `&[Arc<T>]`, since the shim must own a reference to each).
  Done: stream items (`T`, `Arc<T>`, `Option<Arc<T>>`, `Vec<Arc<T>>`, `Option<Vec<Arc<T>>>`), `Option<&T>` /
  `Option<Arc<T>>` parameters, `Vec<Arc<T>>` / `Option<Vec<Arc<T>>>` returns, `&[Arc<T>]` / `Vec<Arc<T>>` /
  `Option<Vec<Arc<T>>>` parameters (manifest 6: `ReadOnlySpan<T>`, `T[]` on streams, `T[]?`; every element is
  AddRef'd for the call and Rust clones each `Arc` before the shim returns, so async calls survive .NET disposing
  the objects mid-flight); `Taskferry.AotSmoke` exercises objects.
- **F9 — `bool` elements.** Done (manifest 6): `&[bool]` / `Vec<bool>` parameters (also in `Option`), returns
  (also in `Option` / `RustResult`) and stream items, as C# `bool` elements (`ReadOnlySpan<bool>` /
  `ReadOnlyMemory<bool>` / `IMemoryOwner<bool>`; a C# `bool` is one byte). Rust validates every incoming element
  (`FfiField for bool`: 0 / 1 only, else `RustFfiException`); gate: `BoolElementTests`.
  - Resolved: callback and `Func` shape names are length-prefixed (`__tfy_cb_1A1B` vs `__tfy_cb_4A__B`;
    `__tfy_fn_3u323i32`, return type last), so they no longer collide.

- **F10 — Data structs.** Done (`#[dotnet_export(data)]`): strings, lists, maps, options, nesting; by value, in `Option`,
  slices, `Vec`, streams, sync and async. Open: as callback arguments and record fields, maps as direct parameters or
  returns, enums with fields.
- **F11 — .NET Framework / `netstandard2.0`.** Not supported (the runtime needs function pointers with
  `UnmanagedCallersOnly`). Several existing Rust-backed .NET libraries still target them.

## Performance

Leads found while measuring wave 3 (`HotPathBenchmarks`; see [TESTING.md](TESTING.md)). Not yet done:

- **H5 — Batch size for owned stream items.** 16 for items that own Rust memory (64 for plain values) is
  reasoned, not measured.
- **H6 — Benchmarks on an idle machine.** Done for the tables (full suite re-run 2026-12-11 on `wave4`, README and
  TESTING updated) but under load average 4–11. Earlier note: The full `./scripts/bench.sh` suite (`CallOverheadBenchmarks`,
  `BufferBenchmarks`, `StreamBenchmarks`) has not been re-run since ABI 3; README / TESTING tables predate it. Re-run on
  a quiet machine (wave-3 numbers were taken under load average 6–50).
- **H8 — Second allocation on the pending path.** A pending inline-polled call still allocates twice (its task
  allocation, then Tokio's task cell holding the pointer). Removing it needs a hand-rolled task (own header +
  waker that reschedules onto Tokio) and is dwarfed by the 12–18 µs Tokio / thread-pool hop.
- **H9 — `#[taskferry(blocking)]` is polled inline for little.** It is usually still pending then (only a short job
  can finish before its `JoinHandle` is first polled); the generated shim could skip the poll (one allocation less).
  Not worth it as is: the inline poll is what calls `spawn_blocking` on the caller's thread; skipping it would add a
  Tokio-worker hop before the job starts. Worth doing only together with starting the blocking job directly in the
  shim.
- **H10 — Async inline and stream items slower than before ABI 3.** The 2026-12-11 full run measured
  `Taskferry_Async` at 127 ns (104 ns on 2026-11-29) and `Taskferry_StreamU32` at 42.9 ns per item (30.6 ns),
  while baselines were 15–30% slower from machine load. Re-measure both builds back to back on an idle machine;
  if the gap holds, profile (ABI 3's larger outcome, panic-hook thread-locals, the per-thread Tokio context).

Done in `wave4-dotnet`:

- **H3 — Zeroed outcome per sync call.** Generated sync methods are `[SkipLocalsInit]` and declare the outcome
  with `Unsafe.SkipInit` (Rust writes all of it; the `stackalloc` UTF-8 buffer is sliced to the bytes written):
  about −2.5 ns for a no-op and −4.5 ns for a 32-byte `&str` call ([TESTING.md](TESTING.md)).
- **H7 — Unused enumerator.** `RustAsyncEnumerator<TNative, T, TConv>` was removed (0.1.0 is unreleased) with
  `RustStreamCursor.Next` and the `taskferry_stream_next` lookup; its N1 / N5 tests run against the batch
  enumerator. The Rust export `taskferry_stream_next` stays (used by Rust tests).
- Resolved (branch `wave4-hotpath`, numbers in [TESTING.md](TESTING.md)): **H1** an async call that completes
  in its inline first poll reuses a per-thread spare task allocation (no `malloc` / `free`); a call known to
  pend (stream slow path) is spawned without a separate `Box`. **H2** one panic `catch` per stream batch instead
  of one per item. **H4** the error part of a success outcome is left uninitialised (`MaybeUninit<FfiError>`;
  no ABI change, .NET reads it only on failure).

## Packaging

- **P1 — Publish the NuGet packages.** Done: 0.1.0 (2026-12-15), 0.1.1 (2026-12-23) and 0.2.0 (2027-01-01) were
  released through `.github/workflows/release.yml` with nuget.org trusted publishing: `Taskferry.Runtime` and
  `Taskferry.Generator`, and from 0.2.0 on `Taskferry.Templates`.
- **P2 — Publish to crates.io.** Done: `taskferry`, `taskferry-core`, `taskferry-macros` are published by the
  same runs, still with a token (`CRATES_IO_TRUSTED_PUBLISHING=false`; the 0.2.0 run skipped the trusted-publishing
  step). Remaining: add a trusted publisher for each crate, then remove that variable and the `CARGO_REGISTRY_TOKEN`
  secret.
- **P3 — Facade crate alone.** Resolved: the macro emits `::taskferry_core` when the crate depends on it
  directly (rustc `--extern`), else `::taskferry::__core`, so depending only on `taskferry` works.
- **P4 — `tokenizers` 1.0.** 1.0 is still a release candidate (1.0.0-rc.6). The example uses the newest stable
  release, 0.23.2, with the `fancy-regex` backend; it builds with Rust 1.85.
- **P5 — Benchmark baseline.** Resolved: `FfiBenchmarks` compares against hand-written `[LibraryImport]`
  calls (sync no-op, `Task.Run` around it, pinned span in + caller span out, a real marshalled `byte[]`); results
  are in the README and [TESTING.md](TESTING.md).
- **P6 — Native libraries in downstream packages.** `TaskferryPackRids` / `TaskferryNativeAsset` pack
  `runtimes/<rid>/native/` (docs/PACKAGING.md), and `dotnet new taskferry-lib` sets it up.
  `check-templates.sh` runs the packed package without cargo, and checks with a stand-in for cargo that cross builds and
  packs use the right target. Its Linux arm64 builds (glibc, musl) ran in their
  containers. The template's GitHub Actions workflow has not been run on GitHub yet.
- **P7 — `cargo fmt --check`.** Resolved: the workspace is formatted (`cargo fmt --all --check` passes).
- **P8 — Manifest from the built artifact.** Open: the bindings manifest is written while the crate compiles, next
  to the library. Deriving it from the built library itself would remove the ways the two get out of step (a
  configured `build-dir`, `cargo check` writing nothing, a stale file next to a newer library).
- **P9 — Supply-chain checks.** Open: `cargo deny` / `cargo audit` in CI, `cargo semver-checks` against the last
  release, and build provenance attestations for the crates, the `.nupkg` files and the release assets.
  `.github/dependabot.yml` proposes dependency updates.
- **P10 — Repository settings.** Open (owner): `main` has no branch protection, so nothing requires CI to be green
  before a merge or a tag; private vulnerability reporting, which SECURITY.md points to, is turned off.
