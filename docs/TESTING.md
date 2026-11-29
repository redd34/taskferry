# Test report

Last full run: **2026-11-29**, macOS arm64, rustc 1.100.0, .NET SDK 9.0.303 with the .NET 8 runtime, via
`./scripts/verify.sh`, on branch `audit-fixes`. Result: all checks passed.

| Suite | Tests | Passed |
|---|---:|---:|
| Rust unit tests (`taskferry-core` 19, `taskferry-macros` 7, `taskferry-example` 2) | 28 | 28 |
| `trybuild` harness (`taskferry-macros/tests/ui.rs`: 22 compile-fail + 2 run-pass cases) | 1 | 1 |
| `Taskferry.Tests` on net8.0 | 53 | 53 |
| `Taskferry.Tests` on net9.0 | 53 | 53 |
| `Taskferry.Generator.Tests` (16 facts, 3 theories with 25 cases) | 41 | 41 |
| Quick-start sample (`samples/QuickStart`) | 1 | 1 |
| NativeAOT publish + run (`Taskferry.AotSmoke`, net8.0 and net9.0) | 2 | 2 |

The same script runs in CI on every push ([workflow](../.github/workflows/ci.yml)). The last CI results on
GitHub are from commit `73cd4c1` (2026-11-26, before the audit), green on Ubuntu x64, macOS arm64 and Windows x64.
The current workflow adds Linux arm64, macOS x64, .NET 8, a package-consumer job and MSRV / rustfmt / clippy
jobs; it has not run on GitHub yet ([BUGS.md](BUGS.md), B14). Not run anywhere: 32-bit targets, Miri, ASan
([OPEN_ITEMS.md](OPEN_ITEMS.md), W6).

## What each area protects

```mermaid
flowchart TB
    subgraph Boundary["FFI boundary risks"]
        R1["Struct layout mismatch"]
        R2["GC moves pinned input"]
        R3["Object freed while a call is in flight"]
        R4["Callback fires 0 or 2 times"]
        R5["Rust panic unwinds into .NET"]
        R6["Cancelled work keeps running"]
        R7["Stream outlives its consumer"]
        R8["Buffer leaked or double-freed"]
        R9["Safe Rust keeps a borrow of .NET memory"]
    end
    R1 --> T1["LayoutParity, RecordLayoutParity<br/>layout_matches_csharp, record_layouts"]
    R2 --> T2["GcCompactionTorture_10kCallsPendingAtOnce<br/>AsyncInput_IsPinnedWithoutCopy_AcrossCompactingGcs"]
    R3 --> T3["MidFlightDispose_500PendingCalls_KeepRustStateAlive"]
    R4 --> T4["dropped_guard_fires_cancelled_once<br/>CancellationRacingCompletion_10k_NoCrashNoLeak"]
    R5 --> T5["AsyncPanic / SyncPanic tests<br/>panicking_stream_is_dropped_and_later_pulls_end"]
    R6 --> T6["TaskCancellation_AbortsRustFutureImmediately"]
    R7 --> T7["EarlyBreak_DropsRustStreamWithin50ms<br/>StreamCancellation_DuringPendingPull_..."]
    R8 --> T8["Output_IsTheRustBuffer_AndDisposeFreesIt<br/>DisposingPinnedOwner_DefersFreeUntilAsyncCallCompletes"]
    R9 --> T9["trybuild: static_slice_param, async_static_slice_param,<br/>self_borrowing_stream, ..."]
```

## Mutation checks

The key tests were checked to fail when the property they protect is removed (done once by hand, not automated):

| Mutation | Result |
|---|---|
| Unpin the async input before the Rust future finishes | `GcCompactionTorture_10kCallsPendingAtOnce` fails (corrupted checksums) or the process crashes |
| Drop the `Arc` clone in the async shim | `MidFlightDispose_500PendingCalls_KeepRustStateAlive` fails |
| Remove `RunContinuationsAsynchronously` | `Continuations_DoNotRunOnTokioWorkers` fails |

## Rust unit tests (28)

| Test | Verifies |
|---|---|
| `memory::tests::layout_matches_csharp` | Sizes and field offsets of every `#[repr(C)]` core type (the same numbers are asserted in C#; 64-bit only) |
| `memory::tests::string_vec_round_trips` | `Vec<String>` to the C-ABI string array and back |
| `memory::tests::option_values_and_bool_validation` | `FfiOption` encoding; bytes other than 0 / 1 are rejected as `bool` |
| `memory::tests::borrow_accepts_empty_and_aligned_and_rejects_misaligned_or_null` | `FfiReadOnlySlice::borrow` (S3) |
| `memory::tests::borrow_str_validates_utf8` | `borrow_str` rejects invalid UTF-8 |
| `panic::tests::catch_sync_runs_inside_the_tokio_context` | Sync methods can use `tokio::spawn` (R1) |
| `panic::tests::catch_sync_converts_panics` | A sync panic becomes a panic error |
| `runtime::tests::cell_is_shared_and_released_once_by_each_side` | `CancelCell` hand-off between Rust and .NET |
| `stream_bridge::tests::panicking_stream_is_dropped_and_later_pulls_end` | A panicking stream is dropped; the panic is reported once, then end-of-stream (R4) |
| `stream_bridge::tests::ready_items_resolve_inline_and_pending_ones_on_tokio` | Inline fast path for ready stream items |
| `stream_bridge::tests::batches_take_ready_items_and_defer_a_trailing_error` | Batched pulls stop at the first pending item; an error after items is delivered on the next pull |
| `stream_bridge::tests::cancel_resolves_a_pending_pull_and_later_pulls` | Stream cancellation |
| `task_bridge::tests::dropped_guard_fires_cancelled_once` | A dropped `CompletionGuard` fires the callback exactly once, with a cancelled outcome |
| `task_bridge::tests::completed_guard_does_not_fire_again_on_drop` | `complete` suppresses the `Drop` callback |
| `task_bridge::tests::spawn_resolves_ok_panic_and_cancel` | A spawned future resolves with its value, a panic becomes a panic error, a cancelled cell aborts it |
| `task_bridge::tests::ready_future_completes_inline_and_pending_one_on_a_worker` | Inline first poll |
| `task_bridge::tests::future_is_dropped_before_the_callback_fires` | Drop order of `Bridged` (borrows end before .NET unpins) |
| `task_bridge::tests::run_blocking_returns_results_and_catches_panics` | `#[taskferry(blocking)]` runner |
| `task_bridge::tests::cancelling_a_blocking_call_resolves_promptly` | Cancel resolves while the blocking body finishes in the background |
| `codegen_meta::tests::cargo_build_writes_next_to_artifact` | Manifest path `<target>/[<triple>/]<profile>/taskferry-bindings.json` |
| `codegen_meta::tests::non_shipping_invocations_write_nothing` | `check`, `clippy`, `test`, rustdoc and rust-analyzer invocations write no manifest (B1) |
| `codegen_meta::tests::core_path_follows_direct_dependencies` | `::taskferry_core` vs `::taskferry::__core` (facade-only crates) |
| `codegen_meta::tests::argfiles_are_expanded` | rustc `@argfile` command lines are understood |
| `codegen_meta::tests::symbols_are_crate_prefixed_unrawed_and_signature_hashed` | Symbol scheme `tfy_<crate>__<Struct>__<fn>_<sighash8>` (C7, C8) |
| `codegen_meta::tests::signature_hash_is_stable` | The hash does not change between builds |
| `codegen_meta::tests::publish_merges_fragments_under_a_lock` | Concurrent crates merge their fragments without losing entries |
| `types_ops::tests::record_layouts` | Example record layouts (mirrored by `RecordLayoutParity`) |
| `types_ops::tests::enums_validate_discriminants` | Out-of-range enum values are rejected |

## Macro compile-fail and run-pass cases (`trybuild`)

`crates/taskferry-macros/tests/ui/` (each must fail with the recorded message): `async_static_slice_param`,
`blocking_sync`, `enum_with_fields`, `enum_without_repr`, `lifetime_generic`, `misplaced_namespace`, `mut_self`,
`non_copy_record`, `not_exported_type`, `old_blocking_marker`, `option_borrowed`, `packed_record`,
`record_bool_field`, `record_enum_field`, `reserved_param_name`, `self_borrowing_stream`, `slice_of_enum`,
`static_slice_param`, `static_str_param`, `unknown_helper`, `unsupported_type`, `vec_string_param`.

`crates/taskferry-macros/tests/run/` (must compile and run): `shims.rs`, `types.rs`.

## .NET tests — `Taskferry.Tests` (53, on net8.0 and net9.0)

### ZeroCopyMemoryTests (6)

| Test | Verifies |
|---|---|
| `LayoutParity` | C# struct sizes and offsets equal the Rust ones |
| `HandWired_AsyncTransform_ReturnsZeroCopyMemoryOwner` | **Phase 1 gate.** A hand-written export driven through the runtime alone: buffer in, async transform on Tokio, `IMemoryOwner<byte>` out |
| `Input_IsPassedWithoutCopy` | The address Rust sees equals the pinned .NET array address (sync) |
| `AsyncInput_IsPinnedWithoutCopy_AcrossCompactingGcs` | Same for an async call held pending while compacting GCs run |
| `Output_IsTheRustBuffer_AndDisposeFreesIt` | Returned memory is Rust's own buffer (pointer identity, sync and async, 1 MB); `Dispose` frees it once; double dispose is safe; use after dispose throws |
| `EmptyBuffers_RoundTrip` | Empty spans and empty strings cross the boundary safely |

### ConcurrencyAndGcTests (5)

| Test | Verifies |
|---|---|
| `SyncCalls_RoundTrip` | Primitives, `bool`, UTF-8 strings, tokenizer encode/decode; a parameter named `handle` does not shadow the object pointer |
| `GcCompactionTorture_10kConcurrentEncodes` | 10,000 concurrent tokenizer `EncodeAsync` calls with random payloads while another thread runs aggressive compacting GCs: 0 corrupted results, 0 leaked GCHandles, 0 leaked buffers |
| `GcCompactionTorture_10kCallsPendingAtOnce` | **Phase 4.** 10,000 calls held pending at once on a Rust gate (asserted) while at least 25 compacting gen-2 GCs run; payloads up to 1 MB, about 175 MB pinned; every checksum verified after release; GCHandles and Rust's in-flight count back to 0 |
| `MidFlightDispose_500PendingCalls_KeepRustStateAlive` | **Phase 4.** 500 calls parked on a gate, the object disposed: the Rust struct is still alive, all 500 complete correctly, and it is dropped exactly once afterwards |
| `Continuations_DoNotRunOnTokioWorkers` | `await` continuations resume on the .NET thread pool, never on a Tokio worker (cannot pass vacuously: the call is pending) |

### StreamingAndCancelTests (8)

| Test | Verifies |
|---|---|
| `Stream_Yields10kItemsInOrder_ThenDropsRustStream` | **Phase 3 gate.** 10,000 items arrive in order; the Rust stream is dropped at the end |
| `EarlyBreak_DropsRustStreamWithin50ms` | **Phase 3 gate.** Breaking out at item 5 drops the Rust stream within 50 ms (measured about 0.1 ms) |
| `TokenizerStream_YieldsTokenIds` | The Hugging Face tokenizer streams the expected ids |
| `StreamError_SurfacesAfterPrecedingItems` | Items before an error are delivered, then `RustFfiException` is thrown |
| `StreamCancellation_DuringPendingPull_ThrowsAndDropsRustStream` | Cancelling while a pull is pending in Rust (asserted) throws `OperationCanceledException` with the caller's token and drops the stream |
| `TaskCancellation_AbortsRustFutureImmediately` | Cancelling a 60 s Rust sleep completes the call as cancelled promptly and the Rust future is actually dropped |
| `PreCancelledToken_CancelsWithoutRunning` | An already-cancelled token cancels the call and the Rust body never runs |
| `CancellableCall_ThatCompletes_ReturnsNormally` | Cancelling after completion is harmless; a Rust parameter named `cancellation_token` works |

### PanicSafetyTests (5)

| Test | Verifies |
|---|---|
| `AsyncPanic_BecomesRustFfiException_AndRuntimeSurvives` | **Phase 4.** `panic!("boom")` mid-await surfaces as `RustFfiException` containing "boom"; later calls still work |
| `SyncPanic_BecomesRustFfiException` | Same for a synchronous method |
| `RustError_BecomesRustFfiException` | An `Err` carries its message (non-ASCII included) and the message buffer is freed |
| `ConstructorError_Throws` | A failing constructor throws instead of returning a handle |
| `DisposedHandle_ThrowsWithoutLeaking` | Sync, async and stream calls on a disposed object throw `ObjectDisposedException` and leak no handles |

### HotPathTests (10)

| Test | Verifies |
|---|---|
| `PooledContexts_10kConcurrentCalls_WithGcChurn` | Pooled `ValueTask` contexts reused across rounds of mixed inline-ready and pending calls under GC churn |
| `ValueTask_AwaitedTwice_Throws_AndDoesNotStealAnotherCallsResult` | A stale `ValueTask` copy cannot observe the pooled context's next call |
| `ReadyFuture_CompletesSynchronously` | A ready future completes before the method returns |
| `CancellationRacingCompletion_10k_NoCrashNoLeak` | 10,000 cancels racing completion: no crash, no leaked handles or cancel cells |
| `CancelledPendingCall_ReleasesItsCell` | A cancelled pending call releases its `CancelCell` |
| `ReadyStreamItems_AreDeliveredSynchronously` | Inline stream fast path |
| `MixedReadyAndPendingStreamItems_StayInOrder` | Ordering across inline and Tokio-resolved items |
| `BatchedStream_LongRun_EarlyBreak_NoLeak` | Batched pulls over a long stream, early break, no leaks |
| `BatchedEnumerator_DisposedWhilePulling_CompletesTheLatePullWithoutLeaking` | Disposal during a pending batch pull |
| `StringArguments_SmallLargeAndManyPins_RoundTrip` | `&str` arguments: stack, pooled and native-buffer paths |

### RuntimeHardeningTests (10)

| Test | Verifies |
|---|---|
| `DisposingPinnedOwner_DefersFreeUntilAsyncCallCompletes` | S2: an async call keeps a Rust buffer it was given alive past the owner's `Dispose` |
| `Pins_AreRefCounted` | The buffer is freed by the last `Unpin`, once |
| `ConcurrentMoveNextAsync_Throws` | N1 |
| `ItemAfterDispose_IsFreed` | N5 |
| `ThrowingUnpin_FailsTaskWithoutLeakingResult` | N2 |
| `CallContext_CannotBeDerivedOutsideRuntime` | N3 |
| `ToException_FreesMessageWhenDecodingThrows` | N4 |
| `AlreadyCancelledToken_CompletesAsCancelled` | Pre-cancelled token returns `ValueTask.FromCanceled` without native work |
| `AbiVersion_MatchesLoadedLibrary` | A2: handshake with the real library |
| `AbiVersion_MismatchOrMissing_Throws` | A2: mismatch and missing export throw a clear error |

### TypeSurfaceTests (9)

| Test | Verifies |
|---|---|
| `OptionLayoutParity` | `FfiOption<T>` layouts match Rust |
| `RecordLayoutParity` | Example record layouts match Rust (and the generated load-time check agrees) |
| `Records_PassByValue_AndAsZeroCopySlices` | Records by value, in `&[T]` and in returned `Vec<T>` |
| `Enums_RoundTrip_AndRejectOutOfRangeValues` | Enum values round trip; a value Rust has no variant for is an error |
| `Options_MapToNullable` | `Option<T>` parameters and returns as `T?` |
| `StringVectors_DecodeToArrays_AndFreeTheRustBuffers` | `Vec<String>` returns as `string[]`, Rust buffers freed |
| `FreeFunctions_AreStaticMethods_InConfiguredClassesAndNamespaces` | `<Library>Functions`, `class = ..`, `namespace = ..` |
| `SkippedMethods_AreNotBound` | `#[taskferry(skip)]` |
| `ArcSelfStream_OutlivesDispose` | A `self: Arc<Self>` stream keeps the object alive after `Dispose` |

## Generator tests — `Taskferry.Generator.Tests` (41)

Snapshot-style tests over hand-written manifests; generated code is compiled with Roslyn.

| Test | Verifies |
|---|---|
| `StructNamedLikeAFrameworkType_Compiles` (10 cases) | `Task`, `Memory`, `String`, `RustLibrary`, ... as struct names (C5) |
| `AllShapes_Compile_AndExposeIdiomaticApi` | Every method shape compiles to the expected public API |
| `StaticMethods_AndUnitReturningAsync_Compile` | Static methods, `ValueTask`-returning unit async |
| `KeywordAndRawIdentifierNames_Compile` | C# keywords and Rust raw identifiers (C7) |
| `MethodHidingSafeHandleMember_ReportsTfy002_AndKeepsTheRest` (8 cases) | C6 |
| `DuplicateMemberNames_ReportTfy002` | B7 |
| `TaskferryLibrary_FiltersToNamedLibraries` | C2 |
| `RlibOnlyExports_BindToTheSingleTaskferryLibrary_UnlessNamedExplicitly` | C2 |
| `ImplsJoinStructsByCrate` | An impl binds to the struct of its own crate; TFY003 otherwise |
| `TypeSurface_Compiles_AndExposesIdiomaticApi` | Records, enums, `Option`, `string[]`, free functions |
| `Records_AreSequentialStructs_CheckedAgainstRustAtLoad` | Generated record structs and load-time layout check |
| `Enums_KeepUnderlyingTypeAndValues` | Generated enums |
| `OptionParameters_PassAFlagAndAValue` | `Option` parameter lowering |
| `Namespaces_FromAttribute_ThenTaskferryNamespace_ThenLibrary` | Namespace precedence |
| `TypeNamedLikeItsNamespace_ReportsTfy005` | TFY005 |
| `UnknownType_ReportsTfy006_AndSkipsOnlyThatMember` | TFY006 |
| `DuplicateType_ReportsTfy007` | TFY007 |
| `MalformedManifest_ReportsTfy001WithLocation` (7 cases) | Truncated / invalid JSON, wrong manifest version, missing fields |
| `ExportsResolveLazily_AMissingSymbolFailsOnlyItsOwnCall` | Lazy per-method export resolution (B1) |

## NativeAOT smoke test (2)

**Phase 2 gate.** `dotnet/Taskferry.AotSmoke` is published with `PublishAot=true` for net8.0 and net9.0 and the
native binaries are executed. It exercises a sync call, a string round trip, an async zero-copy call, a 100-item
stream and a caught panic. Result: both published and printed `AOT OK`.

## Other checks

| Check | Result |
|---|---|
| `cargo clippy --workspace` | 0 warnings |
| `cargo fmt --all --check` | Pass |
| Independent review of all unsafe code (before the audit) | 2 memory-safety bugs found and fixed; see [BUGS.md](BUGS.md) |
| Pre-release audit | Findings S1–S3, R1, R4, N1–N5, A2, C2, C5–C8, B1 fixed with regression tests; see [BUGS.md](BUGS.md) |

## Benchmarks

Run on 2026-11-29 with `./scripts/bench.sh` (BenchmarkDotNet 0.14.0 default job, in-process), Apple M1 Pro
(8 cores), macOS 15.7.4, .NET 9.0.7 (SDK 9.0.303), Rust 1.100.0 release build, branch `audit-fixes`.
"Native Allocated" is what the Rust library allocated per operation (its counting allocator).

Baselines are hand-written `[LibraryImport]` calls to plain `extern "C"` functions in the same library:
`RawLibraryImport_Sync` (a no-op), `TaskRun_RawLibraryImport` (the same no-op inside `Task.Run`, the usual way to make
a blocking native call awaitable), `PinnedSpanIn_CallerSpanOut` (input pinned, output written into a caller-provided
span: no copies, no allocation; the fastest shape a hand-written binding can have) and
`MarshalledByteArray_Copying` (a real marshalled `byte[]` parameter; the native result is copied into a new
`byte[]`).

### Call overhead (`CallOverheadBenchmarks`)

| Method | Mean | Managed allocated | Native allocated |
|---|---:|---:|---:|
| `RawLibraryImport_Sync` (baseline) | 3.08 ns | 0 B | 0 B |
| `Taskferry_Sync` (no-op) | 22.07 ns | 0 B | 0 B |
| `TaskRun_RawLibraryImport` | 1,120 ns | 64 B | 0 B |
| `Taskferry_Async` (no-op, completes inline) | 104.4 ns | 0 B | 200 B |
| `Taskferry_Async_WithToken` (cancellable token) | 170.9 ns | 0 B | 248 B |

### Buffer round trips (`BufferBenchmarks`)

| Size | `PinnedSpanIn_CallerSpanOut` (baseline) | `MarshalledByteArray_Copying` | `Taskferry_Sync` | `Taskferry_Async` (pending, Tokio hop) |
|---:|---:|---:|---:|---:|
| 64 B | 5.50 ns | 37.5 ns (88 B) | 54.0 ns (56 B) | 12,485 ns (177 B) |
| 4 KB | 82.7 ns | 334 ns (4,120 B) | 151 ns (56 B) | 12,409 ns (177 B) |
| 64 KB | 967 ns | 4,287 ns (65,560 B) | 1,067 ns (56 B) | 13,909 ns (178 B) |
| 1 MB | 19.1 µs | 114.6 µs (1,049,084 B) | 22.8 µs (56 B) | 48.5 µs (227 B) |

Values in parentheses are managed bytes allocated per call. Every taskferry row also allocates the output buffer
in Rust (`Size` bytes, plus about 540 B of task state for the async rows); the copying baseline's output buffer is
managed. The output is XOR of the input. `transform_async` does `tokio::task::yield_now().await` before the work, so
it is always genuinely pending: these rows include the Tokio wake-up and the .NET thread-pool hop (about 12 µs here),
which an async call whose future is already ready avoids (see the no-op row above).

### Streams (`StreamBenchmarks`)

| Method | Mean per item | Managed allocated |
|---|---:|---:|
| `Taskferry_StreamU32` (10,000 ready `u32` items, batched pulls) | 30.57 ns | 0 B |

### Hot paths

`HotPathBenchmarks` (BenchmarkDotNet short run, 8 iterations, 1,000 operations per invocation; indicative):

| Method | Mean per op | Managed allocated |
|---|---:|---:|
| `SyncNoop` | 22.15 ns | 0 B |
| `AsyncNoop` (awaited one at a time) | 103.5 ns | 0 B |
| `AsyncNoopWithToken` | 172.7 ns | 0 B |
| `AsyncNoopPipelined` (1,000 in flight, more than the context pool) | 208.2 ns | 189 B |
| `AsyncNoopPipelinedWithToken` | 272.8 ns | 189 B |
| `SyncStr` (32-byte `&str`) | 31.33 ns | 0 B |
| `AsyncStr` (32-byte `&str`) | 151.4 ns | 0 B |
| `StreamItem` | 30.16 ns | 0 B |

For comparison, the same machine before the hot-path work (Task-based API, a cancellation handle per call, one
Tokio hop per call and per stream item): async no-op 6.44 µs / 168 B managed, with token 7.68 µs, stream `u32`
9.63 µs per item, sync no-op 13.6 ns (raw P/Invoke 3.1 ns).

How to read this: the synchronous bridge costs about 19 ns over a raw P/Invoke for a no-op. An async call whose
Rust future is already complete costs about 100 ns and no managed allocation, because it is polled inline and
never reaches Tokio. An async call that is genuinely pending costs about 12–18 µs, almost all of it the Tokio
wake-up and the .NET thread-pool hop; that is the case to plan for with real async work. For large buffers the
synchronous zero-copy path is close to the hand-written pinned-span baseline (22.8 vs 19.1 µs at 1 MB), and both
are well ahead of a marshalled `byte[]` that copies its result (114.6 µs and a 1 MB managed allocation).

Raw reports: `BenchmarkDotNet.Artifacts/results/*-report-github.md` after running `./scripts/bench.sh`
(`--quick` for a short, indicative run).
