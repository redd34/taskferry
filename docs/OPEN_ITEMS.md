# Open work items

Status of the four phases and the deliberate deviations from the original spec are in the
`## Status` section of [CLAUDE.md](../CLAUDE.md). Known defects are in [BUGS.md](BUGS.md); what has been tested is in [TESTING.md](TESTING.md).

## Verification gaps

- **W2 — Test on .NET 8.** `Taskferry.Runtime` targets `net8.0;net9.0`, but the tests and the AOT
  smoke test only run on `net9.0`.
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

- **P1 — Publish the NuGet packages.** `dotnet pack` produces `Taskferry.Runtime` and
  `Taskferry.Generator` (with the MSBuild targets that wire up the manifest and native library),
  and a package-only consumer was smoke-tested on macOS. Not yet published; see
  [PROMOTION.md](PROMOTION.md). Gaps: cross-compiled `cargo build --target <triple>` output needs
  the profile set to `<triple>/release`; package-only consumption is untested on Linux and Windows.
- **P2 — Publish to crates.io.** Metadata is in place and `cargo publish --dry-run` passes for
  `taskferry-core` and `taskferry-macros`. Blocked on the name decision.
- **P4 — `tokenizers` 1.0.** The example pins `tokenizers` 0.21; a 1.0 release candidate exists.
- **P5 — Benchmark baseline.** `FfiBenchmarks.MarshalledByteArray` simulates copy-in/copy-out
  marshalling rather than using a real marshalled P/Invoke.
