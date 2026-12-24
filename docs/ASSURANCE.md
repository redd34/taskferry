# Assurance: Miri, AddressSanitizer, 32-bit

Checks that go deeper than `./scripts/verify.sh`. They run in [`.github/workflows/assurance.yml`](../.github/workflows/assurance.yml)
on every pull request, weekly (Monday, to pick up new nightlies) and on demand. Each one also runs locally.

| Check | Command | CI job | Covers |
|---|---|---|---|
| Miri | `./scripts/miri.sh` | `miri` (ubuntu) | UB in `taskferry-core`'s unit tests: the C-ABI types, `CompletionGuard`, the task and stream bridges, cancel cells, running on the real multi-thread Tokio runtime |
| ASan | `./scripts/asan.sh` | `asan` (ubuntu, net8.0 and net11.0) | Heap / stack errors in Rust while the full .NET suite (`Taskferry.Tests`) drives the example cdylib |
| 32-bit | see the `x86` job | `x86` (windows, i686 + win-x86 .NET) | Rust and C# layout-parity tests (BUGS B6) and the whole Rust and .NET suites with 4-byte pointers |

## Miri

```sh
rustup toolchain install nightly --component miri   # once
./scripts/miri.sh                                   # extra args go to the test harness, e.g. -- memory::
```

The script runs four passes, all with `-Zmiri-strict-provenance`:

1. **Tree Borrows**, host target: every test (in the unit tests, 73 run; 3 are ignored under Miri: `hook_child`
   and the two `hook_*` tests that spawn it as a child process, which Miri's isolation forbids).
2. **Stacked Borrows**, host target: the same, minus three tests. It skips the three tests whose test streams are
   `futures::stream::unfold` with a `tokio::task::yield_now().await` inside
   (`batches_take_ready_items_and_defer_a_trailing_error`, `ready_items_resolve_inline_and_pending_ones_on_tokio`,
   `string_batches_keep_order_and_report_a_mid_batch_error_after_its_items`).
   Under Stacked Borrows these fail inside `yield_now` with a "tag does not exist in the borrow stack" report.
   The same report comes from a 20-line program with no taskferry code and no `unsafe`:
   `Pin<Box<dyn Stream>>` over that `unfold`, polled with `s.next().await`. That program passes under Tree
   Borrows. So this is a known Stacked Borrows limitation with self-referential futures, not a taskferry bug,
   and the tests run under Tree Borrows (pass 1).
3. **Tree Borrows on `i686-unknown-linux-gnu` and `i686-pc-windows-msvc`**: every test, cross-interpreted
   (no 32-bit toolchain or linker is needed). `layout_matches_csharp` checks the 32-bit layouts here, including
   the case where `f64` is 4-byte aligned (`i686-unknown-linux-gnu`). Set `MIRI_TARGETS` to change the targets.

`-Zmiri-ignore-leaks` is set because the global Tokio runtime (`runtime.rs`) lives for the whole process by design.
Its worker threads are still running when the test harness returns, and Miri reports that as an error otherwise.
The cost is that Miri does not report memory leaks. The .NET suite's leak counters (`LiveBuffers`, live GCHandles,
in-flight calls) cover buffer leaks instead.

Only the child-process panic-hook tests carry `#[cfg_attr(miri, ignore)]`. Miri runs the real multi-thread
runtime, its timers and blocking pool. A run took about 5 s per pass on an M1 Pro (measured with 19 tests, before
the callback, error-reporting and runtime tests were added).

**Result (2026-12-24, nightly 2026-11-28, macOS arm64, branch `feature/0.2.0-wave5`): all four passes pass. No undefined
behaviour found.**

## AddressSanitizer

```sh
./scripts/asan.sh                    # net9.0
TFM=net11.0 ./scripts/asan.sh         # another target framework (net8.0, net10.0, net11.0)
./scripts/asan.sh --filter LayoutParity   # extra args go to dotnet test
```

What the script does:

1. `cargo +nightly build --release -p taskferry-example --target <host> -Zsanitizer=address` into `target/asan`.
   `--target` keeps the flag off build scripts and proc macros. Only Rust code is instrumented, the Rust std
   included. CoreCLR and the managed code are not instrumented.
2. Builds `Taskferry.Tests` against that library into `target/asan-dotnet` (`--artifacts-path`, with
   `TaskferryCargoTargetDir` / `TaskferryCargoProfile`), so the regular build output is untouched.
3. Runs `dotnet test` on the built assembly with the ASan runtime injected into the **test host only**:
   - macOS: `DYLD_INSERT_LIBRARIES=<rust sysroot>/lib/rustlib/<host>/lib/librustc-nightly_rt.asan.dylib`.
   - Linux: `LD_PRELOAD=` LLVM's `libclang_rt.asan-<arch>.so` (from `clang -print-file-name`; CI installs
     `libclang-rt-<v>-dev`). If that is missing the script falls back to GCC's `libasan.so`. A cdylib does not
     carry the runtime on Linux. Override with `ASAN_RT=<path>`.

   The variable goes through vstest run settings (`-- RunConfiguration.EnvironmentVariables.<VAR>=...`). On
   macOS the test host does not inherit `DYLD_INSERT_LIBRARIES` from the shell: setting it in the environment
   ends with ASan's "Interceptors are not working ... loaded too late" abort. (`/usr/bin/env` would also strip it,
   because SIP protects it.)

### `ASAN_OPTIONS` and why

| Option | Reason |
|---|---|
| `handle_segv=0`, `handle_sigbus=0`, `handle_sigfpe=0`, `handle_sigill=0`, `allow_user_segv_handler=1` | CoreCLR turns these signals into managed exceptions (`NullReferenceException`, ...). ASan must not take them over. |
| `use_sigaltstack=0` | CoreCLR manages its own alternate signal stacks. |
| `detect_leaks=0` | LeakSanitizer is not supported on macOS. On Linux, CoreCLR, the GC heap and the global Tokio runtime hold memory until exit, which would only produce noise. Leaks are covered by the .NET suite's counters. |
| `detect_stack_use_after_return=0` | Fake stacks interact badly with CoreCLR's stack walking. Also the default. |
| `abort_on_error=1`, `halt_on_error=1` | The first report aborts the test host. `dotnet test` then reports "Test host process crashed" with the ASan report. |

A caller's own `ASAN_OPTIONS` is appended and takes precedence.

**Known false positives / suppressions:** none needed so far. No suppression file is used.

**Proof that it detects bugs:** as a temporary mutation, `drop_vec` in `memory.rs` read the buffer after freeing
it. `./scripts/asan.sh --filter Output_IsTheRustBuffer` then aborted with an ASan heap-use-after-free report
(stack through `StressOps::transform` and the `tfy_..._transform_*` shim). With the mutation reverted, it passes.

**Results:**

| Platform | Result |
|---|---|
| macOS arm64 (local, 2026-12-24, branch `feature/0.2.0-wave5`) | `Taskferry.Tests` 208/208 on net10.0, no ASan reports. |
| macOS arm64 (local, 2026-12-11, branch `next-wave`) | `Taskferry.Tests` 84/84, no ASan reports. (Before the callback, error-reporting and runtime tests were merged: 53/53 on net9.0 and on net8.0.) |
| Linux x64 (CI `asan` job) | Green on GitHub for `main` (`e627ec3`, 2026-12-21) with net8.0 and net9.0; net11.0 passed on [PR #12](https://github.com/redd34/taskferry/pull/12). |

## 32-bit (B6)

The layout-parity tests no longer assume 64-bit. They are written in terms of the pointer size `P` and the `f64`
alignment. On the Rust side these are `layout_matches_csharp` (taskferry-core) and `record_layouts`
(taskferry-example). On the C# side they are `LayoutParity`, `OptionLayoutParity` and `RecordLayoutParity`, with
the rules in `dotnet/Taskferry.Tests/Abi.cs`.

| Type | Size | Notable offsets |
|---|---|---|
| `FfiReadOnlySlice` | 2P | |
| `FfiOwnedSlice` | 4P | |
| `FfiError` (ABI 3) | 8 + 12P | `error_code` at 4, `message` at 8, `location` at 8 + 4P, `backtrace` at 8 + 8P |
| `FfiOutcome<u8>` | 8 + 13P | `value` at 1, `err` at P |
| `FfiOutcome<FfiOwnedSlice>` | 8 + 17P | `value` at P, `err` at 5P |
| `FfiOption<f64>` | A + 8 | `value` at A (A = 4 on x86 outside Windows, else 8) |
| `FfiOption<FfiOwnedSlice>` | 5P | `value` at P |
| `FfiOutcome<FfiOption<FfiOwnedSlice>>` | 8 + 18P | `err` at 6P |
| Callback argument tuples (example) | e.g. `(i64, String)`: 8 + 2P | see `callback_ops::tests::callback_arg_layouts` |
| `FfiStringSink` (`Func<.., String>` returns, exception text) | 2P | `write` at P |
| `FfiSliceSink` (`Func<.., Vec<T>>` returns) | 2P | `write` at P |
| `FfiOption<Pixel>` (`Func<.., Option<Pixel>>` return, example) | A + size of `Pixel` | `value` at A |
| `Segment` (example record) | round_up(A + 36, A) | `from` A, `to` A + 16, `id` A + 32 |

The CI `x86` job (windows-latest) does the following:

- installs the **x86** .NET SDKs (`setup-dotnet` `architecture: x86`) and checks `dotnet --info` reports x86;
- runs `cargo test --target i686-pc-windows-msvc` for taskferry-core and taskferry-example (32-bit test
  executables run natively on 64-bit Windows);
- builds the i686 cdylib and runs `Taskferry.Tests` (net8.0 to net11.0) as 32-bit processes against it, with
  `-p:TaskferryCargoProfile=i686-pc-windows-msvc/release`.
- sets `TASKFERRY_EXPECT_POINTER_SIZE=4`, which `LayoutParity` asserts. A job that silently ran 64-bit fails.
  (Loading the i686 DLL into a 64-bit process would also fail.)
- publishes `Taskferry.AotSmoke` with NativeAOT for win-x86 and runs it, on net9.0 to net11.0. .NET 8 has no NativeAOT
  for win-x86 ([Microsoft's list](https://learn.microsoft.com/dotnet/core/deploying/native-aot/#platformarchitecture-restrictions)).

**What has run:** the Rust 32-bit layout expectations pass under Miri for `i686-unknown-linux-gnu` and
`i686-pc-windows-msvc` (locally, above). The C# expectations pass on 64-bit (`verify.sh`, every target framework). The
`x86` job is green on GitHub for `main` (`e627ec3`, 2026-12-21) on net8.0 and net9.0; net10.0 and
net11.0 passed on [PR #12](https://github.com/redd34/taskferry/pull/12). The NativeAOT step has not run yet.

Not covered: .NET on 32-bit Linux or ARM (no supported .NET runtime there).
