# Open work items

Status of the four phases and the deliberate deviations from the original spec are in the
`## Status` section of [CLAUDE.md](../CLAUDE.md). Known defects are in [BUGS.md](BUGS.md); what has been tested is in [TESTING.md](TESTING.md).

## Verification gaps

- **W2 — Test on .NET 8.** Done: `Taskferry.Tests` and `Taskferry.AotSmoke` target `net8.0;net9.0`;
  `verify.sh` runs the suite and the NativeAOT publish on both (53/53 on each, macOS arm64, 2026-11-29).
  CI is configured for Linux x64/arm64, macOS arm64/x64 and Windows x64; the workflow as it stands on this branch
  has not run on GitHub yet (BUGS B14). `samples/QuickStart` is still `net9.0` only.
- **W3 — Compile-fail tests for the macro.** Done: `crates/taskferry-macros/tests/ui.rs` runs 22
  `trybuild` compile-fail cases (`tests/ui/`) and 2 run-pass cases (`tests/run/`).
- **W4 — Generator unit tests.** Done: `Taskferry.Generator.Tests` (41 tests over hand-written manifests).
- **W5 — Tests without regression coverage.** Three fixes in BUGS.md ("Fixed" table, rows marked —)
  still have no automated test.
- **W6 — Sanitizers.** Run the Rust tests under Miri and the .NET suite against an ASan build of
  the cdylib.

## Features

- **F1 — More types.** Done: `Option<T>`, `#[repr(C)]` records, fieldless enums, `Vec<String>`
  returns. Open: opaque exported structs as parameters / returns of other methods, `Vec<String>` /
  `&[&str]` parameters, `Option` of borrowed types, enums inside records or slices, `bool` record fields, `&mut self` (via a lock),
  async constructors.
- **F2 — Free functions.** Done (`#[dotnet_export] fn`, C# `<Library>Functions` or `class = ..`).
- **F3 — Backtraces.** Capture the panic location and backtrace into `RustFfiException` (see B4).
- **F4 — Configurable runtime.** The C# namespace is configurable (`namespace = ..`,
  `TaskferryNamespace`); the Tokio runtime is still a fixed global multi-thread runtime with
  default settings.
- **F5 — Batched stream pulls.** Done for primitive and record items (`taskferry_stream_next_batch`, up to
  64 ready items per native call; see BUGS B10). Streams of `String` / `Vec<T>` / `Option` items still pull
  one item per call (with an inline fast path when the item is ready).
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
- **P3 — Facade crate alone.** Resolved: the macro emits `::taskferry_core` when the crate depends on it
  directly (rustc `--extern`), else `::taskferry::__core`, so depending only on `taskferry` works.
- **P4 — `tokenizers` 1.0.** The example pins `tokenizers` 0.21; a 1.0 release candidate exists.
- **P5 — Benchmark baseline.** Resolved: `FfiBenchmarks` compares against hand-written `[LibraryImport]`
  calls (sync no-op, `Task.Run` around it, pinned span in + caller span out, a real marshalled `byte[]`); results
  are in the README and [TESTING.md](TESTING.md).
- **P6 — Native libraries in downstream packages.** `TaskferryPackRids` / `TaskferryNativeAsset` pack
  `runtimes/<rid>/native/` (docs/PACKAGING.md). Verified on macOS arm64 with a consumer app that has no Rust
  toolchain configured (`dotnet run` and NativeAOT publish). The multi-RID GitHub Actions recipe in the doc has
  not been run end to end.
- **P7 — `cargo fmt --check`.** Resolved: the workspace is formatted (`cargo fmt --all --check` passes).
