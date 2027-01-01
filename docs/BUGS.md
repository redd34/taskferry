# Bugs

Known defects and sharp edges. Fixed bugs are kept at the bottom as a record of what the
regression tests cover. Planned work lives in [OPEN_ITEMS.md](OPEN_ITEMS.md).

## Open

### B2 — A never-disposed `IMemoryOwner<T>` leaks its Rust buffer
`RustMemoryManager<T>` deliberately has no finalizer: a `Span<T>` does not keep the manager
alive, so finalizing could free memory that is still being read (CA2015). Forgetting `Dispose`
therefore leaks native memory instead. `RustDiagnostics.LiveBuffers` (or `RustLibrary.LiveBuffers` for one
library) exposes the live count. **Mitigated:** `RustDiagnostics.TrackLeaks` (or `TASKFERRY_TRACK_LEAKS=1`, or
the AppContext switch `Taskferry.TrackLeaks`) reports each owner that is garbage collected undisposed, with its
creation stack trace, through `RustDiagnostics.LeakDetected`. The buffer is still not freed (CA2015). Covered by
`LeakTracking_ReportsAnUndisposedOwner_WithItsCreationStack`, `LeakTracking_Disabled_AllocatesNothingPerOwner`.

### B5 — NuGet advisory on the NativeAOT compiler package
`Microsoft.DotNet.ILCompiler` 9.0.7 (pinned by .NET SDK 9.0.303) is flagged NU1903
(GHSA-p3jp-9v83-76w9). It is left as a visible warning. CI installs the current SDK and is not
affected. **Fix:** update the local .NET SDK.

### B7 — Overloads are rejected
Two Rust methods that map to the same C# member name (`new` + `create`, `foo` + sync
`foo_async`, or a method named like its struct) fail the build with a clear `TFY002` error
(`DuplicateMemberNames_ReportTfy002`). C# could express some of these as overloads; the generator
does not try.

### B8 — The synchronous prefix of an async body runs on the caller's thread
`spawn_task` polls the future once inline, on the calling .NET thread (inside the Tokio context),
so a future that is already ready completes without a Tokio task or a thread-pool hop. The cost:
everything the body does before its first pending `.await` runs on the caller's thread, like a C#
`async` method before its first `await`. A CPU-heavy body without an `.await` therefore blocks the
caller. Mark such methods `#[taskferry(blocking)]` (the tokenizer's `encode_async` is).

### B9 — `#[taskferry(blocking)]` keeps running after cancellation
A blocking-pool thread cannot be interrupted. Cancelling resolves the .NET call as cancelled at
once, while the body runs to completion in the background and its result is dropped. Borrowed
inputs are copied into the body for that reason (no zero-copy input on blocking methods).

### B10 — Batched stream pulls read ahead
Every stream is pulled with `taskferry_stream_next_batch`: one native call takes the items that are
already ready, up to 64 (primitives, records, enums, `bool`) or 16 (items that own Rust memory: `String`,
`Vec<T>`, `Option` of those, `Vec<String>`). The stream is therefore polled past the item the consumer
asked for (bounded prefetch of ready items, never waiting for more). Side effects of producing those items
happen early, and a stream that produces large buffers synchronously can have up to 16 of them alive at
once. Items fetched but not consumed before an early break are dropped: buffered items stay native values
owned by the enumerator until `MoveNextAsync` converts them, and `DisposeAsync` (or a pull completing after
it) returns the rest to Rust. The first item of a batch still waits normally, so backpressure on pending
items holds.

### B13 — Removing a crate's last export leaves a stale manifest fragment
The manifest is merged from per-crate fragments, and nothing runs the macro for a crate that no
longer has exports, so its fragment stays (likewise, a compile that fails after macro expansion
still rewrites the fragment). The same happens to a crate that is renamed or removed from the build: its fragment
stays under the old name, and the manifest keeps listing its exports. Nothing known during macro expansion proves
such a fragment stale (cargo may still hold the old crate in its cache, B32; cargo does not delete old artifacts
either), so fragments are never dropped automatically. Fails closed on the .NET side: method exports are resolved
lazily (a missing one throws `EntryPointNotFoundException` naming the symbol, only for that call), and
symbol names carry a signature hash, so a stale entry cannot call into a changed ABI. A stale record, data struct or
enum of a bound library is checked when the library loads: if the library no longer has that exact type, its first
use throws (a `TypeInitializationException` around an `InvalidOperationException` "does not match the Rust type in
the loaded library"), and so does every later call into that library.
**Mitigated for renames:** a cdylib renamed in place (same package directory and source file) no longer stays the
manifest's `default_library` when the old name sorts first (`a_renamed_crate_is_not_the_default_library`,
`tests/manifest.rs`); its old entries are still listed.
**Workaround:** delete `<target>/<profile>/taskferry-bindings/`, then make cargo recompile every crate that has
exports: `cargo clean -p <crate>` for each of them, with the flags of the build (`--release`, `--target <triple>`;
without `--release` it cleans only the dev profile), then `cargo build`. Or run `cargo clean` and build.
Deleting the directory alone is not enough: cargo does not know the fragments, so a crate it has cached is not
recompiled and its exports would be missing from the manifest (or there would be no manifest at all).
No build warning detects it: fragments are written during macro expansion (before the artifact exists),
rewritten only when they change, and a crate without exports runs no taskferry code, so neither file times nor
contents tell a stale fragment from a current one. A reliable check needs a hook that runs after each crate's
compile (a `build.rs` or a cargo wrapper).

### B15 — A callback blocks the Rust thread that calls it
`Callback<A>` delegates run synchronously on the calling Rust thread: a Tokio worker, a blocking-pool
thread, or the .NET caller during a synchronous method. A slow or blocking delegate called from a Tokio
worker stalls the other tasks on that worker. Keep delegates short and thread-safe; hand heavy work off
inside the delegate (`Task.Run`, a `Channel`). .NET attaches Tokio threads to the runtime on their first
callback.

### B16 — A panic hook installed after taskferry's replaces it
taskferry installs its panic hook (chained to the previous one) on the first exported call. A hook the
application installs later replaces it: panics inside exported calls print to stderr again and carry no
`RustLocation` / `RustBacktrace`. **Workaround:** keep the hook that `std::panic::take_hook()` returns and call it
from yours. Installing yours first also works (taskferry chains to it), but not from a `#[dotnet_export]` function:
taskferry's hook is installed before its body runs. Related details:
- A panic that user code catches itself (its own `catch_unwind`) inside an exported call is also kept off
  stderr.
- If the very first exported call ever happens while the thread is already panicking (during an unwind),
  `std::panic::take_hook` panics and the process aborts. Theoretical.
- `SetBacktraceCapture` / `set_backtrace_capture` is process-wide: it overrides `RUST_BACKTRACE` /
  `TASKFERRY_BACKTRACE` until `ResetBacktraceCapture` / `reset_backtrace_capture` (fixed, see below). It also decides
  whether a failed `Func` / `AsyncFunc` call brings its .NET stack trace (`CallbackError::stack_trace`), which works
  without the hook.

### B19 — `EncodeBatch` has poor tail latency under concurrent callers
The example's `TokenizerEngine.EncodeBatch` / `EncodeBatchAsync` run each batch on rayon's shared pool,
which does not schedule concurrent batches fairly. In the showcase run, 64 concurrent batch callers saw a
p99 of about 0.3 s against a p50 of about 5.5 ms ([SHOWCASE.md](SHOWCASE.md)). Per-text `Encode` /
`EncodeAsync` had far better tail latency at that concurrency. Not mitigated.

### B20 — Miri does not check for leaks
`scripts/miri.sh` runs with `-Zmiri-ignore-leaks`, because the global Tokio runtime lives for the whole
process and its threads are still running when the test harness exits. Miri therefore reports no memory
leaks; leaks are covered only by the .NET suite's counters (`LiveBuffers`, live handles, in-flight calls).
Miri covers `taskferry-core`'s tests only, not the macro-generated shims or the .NET side.

### B22 — Some misuse is caught only by the C# generator
The macro sees one item at a time, so returning a struct exported by a different library compiles in Rust and is
reported only when the C# generator runs (TFY006). (Streams of exported objects are now supported.)


### B26 — .NET threads stay inside the Tokio context after their first call
A .NET thread outside any Tokio context enters the runtime once and stays entered (a wave-3 hot-path win, about
10 ns per sync call). `Handle::try_current()` therefore succeeds on such threads afterwards, and each one holds one
runtime-handle reference until it exits.

### B28 — An identical exported item generated twice passes the duplicate-name check
The B21 check treats an identical fragment as a re-expansion of the same item, so one `macro_rules!` that defines
the same `#[dotnet_export]` record in two modules leaves one manifest entry for two Rust types (their duplicate
`#[no_mangle]` layout exports probably fail at link time; untested). The check also relies on rustc expanding one
crate per process, so it is skipped under rust-analyzer (`crates/taskferry-macros/src/codegen_meta.rs`,
`insert_fragment`).

### B30 — Sharp edges of `AsyncFunc` (async .NET delegates)
- **The synchronous part of the delegate runs on the Rust thread that calls `AsyncFunc::call`** (a Tokio worker, a
  blocking-pool thread, or the .NET caller during a sync method), up to its first incomplete `await`; slow
  synchronous work there stalls that thread (as B15). Only the continuation after that runs on .NET threads.
- **The token of a call that finished synchronously is reused** for the next call started on the same thread (its
  source is `TryReset`, which also removes what the delegate registered on the token). A delegate that keeps its
  token and uses it after its task finished may see a later, unrelated call's cancellation. Tokens of calls that
  went asynchronous are never reused.
- **Cancellation is a request:** dropping the Rust call cancels the token (callbacks run on the thread pool, via
  `CancelAsync`) and discards the late result; a delegate that ignores its token keeps running until it finishes.
  Its result still crosses into Rust (and is dropped there).
- **Any `OperationCanceledException`** from the delegate is `CallbackErrorKind::Cancelled`, also one that has
  nothing to do with the token Rust passed.
- **Blocking on a call in a sync method** (`futures::executor::block_on(f.call(x))`) deadlocks when the delegate
  needs the blocked thread, e.g. a .NET caller with a `SynchronizationContext` (a UI thread) whose delegate awaits
  without `ConfigureAwait(false)`. Spawn the call on Tokio instead.
- **Process exit:** after `ProcessExit` new calls complete at once with `RustCallbacks.ProcessExitingMessage`
  (the delegate is not called, B23) and token releases are skipped (B17). A call whose task is still running at
  exit completes into Rust normally if the task finishes before the process ends; otherwise its Rust future simply
  never resolves.

### B31 — Sharp edges of `#[dotnet_export(mutable)]` objects
Every exported method of a `mutable` object holds its Tokio mutex for the whole call (`taskferry_core::object`):
- **Calls are serialized**, `&self` ones included (no concurrent readers), and an async call holds the lock across
  its awaits, so one slow `async fn(&mut self)` delays every other call on that object.
- **A sync call blocks its thread** until the lock is free, also behind an async call. From a .NET thread that is
  the intended mutex behaviour. A callback running on a Tokio worker blocks that worker, but the worker's other
  tasks and timers move to a thread of the blocking pool first (`block_in_place`), since the call holding the lock
  may need them. If every blocking thread is busy (`TASKFERRY_MAX_BLOCKING_THREADS`), they wait for one.
- **The blocking pool must not fill up with callers of one object.** A `#[taskferry(blocking)]` method gets the lock
  first and then waits for a pool thread. If every pool thread runs a blocking body whose delegate makes a sync call to
  that object, they wait for the lock and its holder waits for one of them, forever. With the default 512 threads this
  takes 512 such callbacks at once; keep that in mind when lowering the limit.
- **Opening a stream is a sync call:** the first `MoveNextAsync` of a stream method blocks its thread until the lock is
  free, and does not see a cancellation while it waits. Reading the stream afterwards does not need the lock.
- **Re-entrancy:** a sync call into an object from a callback that one of the object's own methods invoked on the
  same thread (a sync method, or an async one while it is being polled, or dropped because it was cancelled) fails
  with a `RustFfiException`
  ("re-entrant call ..."), `&self` methods included, instead of deadlocking. An *async* call made from such a
  callback queues for the lock and runs after the outer method returns; blocking on it inside the callback
  (`.GetAwaiter().GetResult()`) deadlocks.
- **An async delegate must not call its own object.** While a method awaits an `AsyncFunc`, it holds the lock. If the
  delegate calls the same object after its first `await`, or awaits an async call to it at any point, each waits for the
  other, forever, with no error. Cancelling the outer call ends it, if the delegate passes its token on.
- **Lock order:** methods of two `mutable` objects that call into each other from opposite sides (through
  callbacks or Rust code) can deadlock like any two mutexes.
- **No poisoning:** a panic inside a `&mut self` method becomes a `RustFfiException` and releases the lock; the
  object keeps whatever state the method left behind.
- **Cancellation** drops a call waiting for the lock (it never runs) or running with it (the lock is released at
  its next await). A `#[taskferry(blocking)]` body that already started keeps the lock until it finishes (B9).

### B32 — The manifest describes the build that compiled last, not the library on disk
The manifest is written while a crate compiles, and cargo does not know it. When cargo reuses a cached build,
no compiler runs and the manifest is not touched. Switching between configurations that cargo has cached
therefore leaves the manifest of the previous one next to the library of the current one: `cargo build -p app`,
`cargo build -p app --features extra`, `cargo build -p app` again ends with the library built without `extra` and
a manifest that still lists the exports behind `extra`. The same goes for cached switches of `RUSTFLAGS` / `--cfg`,
or of a git branch whose sources cargo considers unchanged. For the same reason a deleted manifest, or a deleted
`taskferry-bindings/` directory, is not written again by a build that compiles nothing, and only partly by a build
that recompiles some of the exporting crates (B13).
Fails closed, as B13: a method the library does not have throws `EntryPointNotFoundException` for that call only, a
changed signature has another symbol name, and a record, data struct or enum that differs fails the first use of the
library (`TypeInitializationException`, as above). Exports that the library has but the manifest lacks are just not bound.
**Workaround:** after switching, make cargo recompile every crate that has exports, in the configuration you
want: `cargo clean -p <crate>` for each of them with the flags of the build (`--release`, `--target <triple>`), then
build; then `dotnet build`. (`cargo clean -p` also drops the other cached configurations of those crates.)
**Fix (planned):** derive the manifest from the built artifact instead of from macro expansion.
Covered as a known limit by `cargo_builds_write_the_manifest` (`crates/taskferry-macros/tests/manifest.rs`), which
also checks the workaround.

## Fixed

| Bug | Fix | Covered by |
|---|---|---|
| A sync call on a `mutable` object that waited for the lock on a Tokio worker (in a callback) could hang for good, with the async calls using the object: the call holding the lock, or next in line for it, was queued on that worker or slept on the timers it drove | The wait runs in `tokio::task::block_in_place`, which first hands the worker's tasks and timers to another thread. Where Tokio forbids that (a current-thread runtime or `LocalSet` of the user's) the thread just waits, as before | `object::tests::a_sync_call_waiting_on_a_worker_hands_over_its_queued_tasks`, `a_sync_call_waiting_on_a_worker_hands_over_the_timers`, `a_sync_call_waits_where_tokio_forbids_blocking` |
| Cancelling an async method of a `mutable` object deadlocked if a local's `Drop` called a delegate that called the object synchronously: the future was dropped with the lock held, but not marked as running | `object::Running` marks the thread while it drops the method's future too, so the inner call fails as re-entrant | `object::tests::dropping_an_async_holder_counts_as_running_it` |
| A list of objects passed to Rust released the wrong ones if the caller's array changed during the call (its own delegate is enough): the new element was closed under its owner, the original leaked | `ObjectArrayArg<T>` copies the array and releases exactly the objects it AddRef'd | `CrossFeatureTests.ObjectArrays_ChangedByTheCallsOwnDelegate` |
| An exported async method whose error borrows from `self` (`Result<u32, &str>`) did not compile (E0716) | The shim converts the error while it still holds the object | trybuild run-pass `shims`, `mutable` |
| A method with a parameter named `nameof` and an object list generated C# that did not compile | The generator writes the parameter name as a string literal | generator `Objects_ArrayParametersAndOptionalArrayReturns` |
| A panicking `Drop` on a returned data struct aborted the process: the value was dropped after encoding, outside the panic guard | `data::encode` takes the value and drops it under `guarded_drop` | `data::tests::a_panicking_drop_after_encoding_is_contained` |
| A panic in the `Eq`, `Hash` or `Ord` of a map key aborted the process when an async method took the data struct: async shims decode their arguments outside the panic guard | `data::decode` catches it, so the call fails with `Code = Panic` as sync calls did | `data::tests::a_panicking_key_comparison_is_an_error` |
| B29: exported stream methods taking `&self` did not compile in edition 2024 crates (the `cargo new` default), E0716: there an `impl Stream` return type captures the `&self` lifetime automatically, but the shim needs a stream that does not borrow `self` | The macro adds `+ 'static`, which the shim needs anyway, to the return type of exported `&self` stream methods that have no lifetime or `use<..>` bound of their own; other methods and functions are left alone. (Not `+ use<>`: it is an error next to a trait bound that mentions a lifetime, even an elided one the macro cannot see.) An exported stream that really borrows `self` fails to compile on the user's method ("lifetime may not live long enough") | `parser::tests::make_stream_static_only_where_needed`; trybuild compile-fail `self_borrowing_stream_inferred`; `tests/edition2024` (checked by `verify.sh`) |
| A cancelled batched stream kept yielding the items already fetched (up to 15 owned items or 63 plain values) | `MoveNextAsync` checks the token before serving a buffered item; buffered items are freed on dispose | `BatchedStreamTests.CancellationWithItemsBuffered_StopsAtOnce_AndFreesThem` |
| B23: Rust could still call a `Callback` / `Func` delegate (from a Tokio thread) while .NET shut down after `AppDomain.ProcessExit` | Once `RustCallbacks.ShutdownStarted` is set, generated `Callback` trampolines return without calling the delegate and `Func` trampolines return an error (`RustCallbacks.RefuseAfterExit`, text `ProcessExitingMessage`) that Rust sees as `Err(CallbackError)`. Same limit as B17: a call that reaches a trampoline after the runtime stopped running managed code cannot be intercepted. (B15, a delegate blocks the Rust thread that calls it, applies to `Func` as to `Callback` and stays open.) | `CallbackTests.DelegatesAreNotCalledAfterProcessExit`; generator `Callbacks_MapToActions_WithOneTrampolinePerShape`, `Funcs_MapToFuncDelegates_WithOneTrampolinePerShape` |
| B25: lowering `RustTaskBridge.MaxPooledContexts` freed idle pooled contexts only as calls rented and returned them, so an idle process kept the memory | Each pool registers a trim function on first use; the setter releases the idle contexts above the new bound at once (counted in `PoolStats.ContextsTrimmed`). Pool statistics are still summed over all signatures | `RuntimeConfigTests.LoweringMaxPooledContexts_TrimsIdleContextsAtOnce` |
| B27: a `#[dotnet_export]` record or enum named `Func` or `Callback` was not accepted as a parameter | The parser treats `Callback` / `Func` as the callback types only with generic arguments (`Callback<..>`); a bare name is an ordinary record / enum | trybuild run-pass `named_like_callbacks`; generator `TypesNamedFuncOrCallback_AreOrdinaryParameters` |
| B24: a batch pull's items could be lost after Rust wrote them into the .NET buffer, because .NET frees batch items only on a successful outcome | The documented trigger (Tokio aborting the task after `fill`) cannot occur: there is no `.await` between the first write and the pull's return. The reachable one was a panic after the write: when .NET freed the cursor while the slow-path pull ran, the pull dropped the last reference, a panicking stream `Drop` then became a panic outcome and the items leaked. That drop now runs under `guarded_drop` (reported on stderr), so nothing after the first write can fail; `fill` is infallible and never unwinds | `stream_bridge::tests::a_batch_whose_cursor_is_freed_meanwhile_still_delivers_its_items` (fails without the fix: panic outcome, item lost), `a_stream_panicking_mid_batch_keeps_the_items_before_it` |
| B21: two exported types with the same bare name in one library could bind to the wrong C# type (the generator's type table kept the last one), and same-named exports in different modules of one crate overwrote each other's manifest fragment | The manifest names types by their bare Rust name (a proc macro cannot see module paths), so a clash is now a hard error instead of a guess. Generator: any two records / enums / structs of one library sharing a name (any crate, namespace or kind) report **TFY009** naming each, and neither the types nor any member using them is generated (no TFY006 noise for those members). Macro: records, enums and structs share one fragment stem per name (`{name}.type`), and a stem claimed again in the same rustc process with different content (another type, or a free function of the same name) is a `compile_error!` on the second item, also under `cargo check`; re-expanding the same item is not an error. The check is skipped outside rustc (rust-analyzer's long-lived proc-macro server expands edited items and other crates in one process) | `SameNameInTwoNamespaces_ReportsTfy009_AndBindsNothingThatUsesIt`, `SameNameAcrossKindsAndCrates_ReportsTfy009`; `codegen_meta::tests::same_stem_with_other_content_is_a_clash`; trybuild `duplicate_type_name` |
| B17: callbacks could be released (their `GCHandle` freed) while .NET shut down | `RustCallbacks` sets a flag on `AppDomain.ProcessExit`; the release entry point is a no-op from then on (the handle is left to process exit). Limit: a release that reaches the trampoline after the runtime has stopped running managed code at all cannot be intercepted from .NET; the test sets the flag directly, as a real exit cannot be observed in-process | `CallbackTests.ReleaseAfterProcessExit_IsANoOp` |
| B16 (part): `SetBacktraceCapture` could not be undone; `RustFfiException.ToString()` appended the whole Rust backtrace | `ResetBacktraceCapture()` / `reset_backtrace_capture` return capture to the environment default; `ToString()` keeps the first 20 lines (`BacktraceLinesInToString`) plus a count of the rest, `RustBacktrace` keeps all of it | `panic::tests::backtrace_capture_can_be_reset_to_the_environment_default`; `ErrorReportingTests.ToString_CapsTheRustBacktrace_ButRustBacktraceKeepsAllOfIt`, `Backtrace_IsCapturedOnlyWhenEnabled_AndFreed` |
| F7: callback shape names joined type names with `__`, so `callback<A__B>` and `callback<A,B>` shared a trampoline name | Shape names are length-prefixed (`__tfy_cb_4A__B`, `__tfy_cb_1A1B`) | generator `CallbackShapeNames_DoNotCollide_ForRecordsNamedLikeJoinedShapes` |
| B3: a dropped Rust task reported "cancelled" even when nobody cancelled | A `CompletionGuard` dropped without completing reports `CODE_ABORTED` (5), which .NET turns into `RustFfiException { Code = Aborted }` unless the caller's token was cancelled (ABI 3) | `task_bridge::tests::dropped_guard_fires_aborted_once`, `aborted_task_resolves_as_aborted_not_cancelled`; `ErrorReportingTests.AbortedTask_IsNotACancellation`, `Aborted_MapsToCancellationOnlyWhenTheTokenWasCancelled` |
| B4: Rust panics printed to stderr and carried no location or backtrace | A panic hook, chained to the previous one, records the location and (when enabled) a backtrace while a shim runs and keeps caught panics off stderr (`TASKFERRY_PANIC_STDERR=1` restores the output); `RustFfiException.RustLocation` / `RustBacktrace`. See B16 for a hook installed later | `panic::tests::hook_keeps_shim_panics_off_stderr_and_chains_app_panics`, `hook_prints_shim_panics_when_asked_and_captures_backtraces`, `caught_panics_carry_their_location`; `ErrorReportingTests.SyncPanic_CarriesLocation`, `AsyncPanic_CarriesLocation`, `StreamPanic_CarriesLocation`, `Backtrace_IsCapturedOnlyWhenEnabled_AndFreed` |
| B6: layout-parity tests were 64-bit only | Rust and C# expectations written in terms of pointer size and `f64` alignment; Rust side checked for `i686-unknown-linux-gnu` and `i686-pc-windows-msvc` under Miri. Covered by the CI `x86` job (win-x86 .NET, green on GitHub) | `memory::tests::layout_matches_csharp` (Miri i686), `types_ops::tests::record_layouts`, `callback_ops::tests::callback_arg_layouts`; `LayoutParity`, `OptionLayoutParity`, `RecordLayoutParity`, `CallbackTests.LayoutParity`; `assurance.yml` `x86` |
| B18: the default context pool bound (2 × `ProcessorCount`, clamped to 8–64) still allocated under high concurrency, and `HighWater` never reset | Default bound raised to 1024 per signature (`RustTaskBridge.DefaultMaxPooledContexts`); pools still grow only as far as concurrency demands, so the bound costs nothing until reached and at most about 0.2 MB per signature (0.7 MB once string arguments were passed) at it. `RustDiagnostics.ResetPoolStats()` zeroes the counters. `AsyncNoopPipelined` (1,000 in flight): 189 B per call to 0 B. Statistics are still summed over all signatures | `RuntimeConfigTests.ContextPool_DefaultBound_Holds1000InFlightCalls_AndStatsReset` |
| B11: the context pool allocated once it was exhausted, with a fixed size | The bound is configurable (`RustTaskBridge.MaxPooledContexts`, runtimeconfig `Taskferry.MaxPooledContexts`, `TASKFERRY_MAX_POOLED_CONTEXTS`) and pools grow on demand up to it. With 1024, 1,000 calls in flight allocate 0 B per call (`AsyncNoopPipelined` 260 ns / 189 B to 162 ns / 0 B). The default was raised later (B18) | `RuntimeConfigTests.ContextPool_GrowsToTheConfiguredHighWaterMark_ThenStopsAllocating` |
| B12: `Option<String>` parameters allocated a `byte[]` per call | Encoded with `Utf8Arg` (stack or pooled buffer), like `&str` | `StringAndEnumSurfaceTests.OptionalStrings_NullEmptyShortAndLong_RoundTrip`; generator `OptionParameters_PassAFlagAndAValue` |
| B1: editor tooling and `cargo check` / `test` / `clippy` could write a stale or mismatched manifest | Manifest written only for real builds (rustc `--emit` with `link`, no `--test`, a library crate type), next to the artifact in `<target>/[<triple>/]<profile>/`; `--target-dir` honoured; fragment merge under a lock; exports resolved lazily per method | `codegen_meta::tests::non_shipping_invocations_write_nothing`, `cargo_build_writes_next_to_artifact`, `publish_merges_fragments_under_a_lock`; `ExportsResolveLazily_AMissingSymbolFailsOnlyItsOwnCall` |
| S1: a borrowed parameter with a named lifetime (`&'static [u8]`) let safe code keep .NET-pinned memory | Named lifetimes on borrowed params and `&'a self` rejected; shims borrow through a local `()` scope, so `'static` cannot be inferred | trybuild `static_slice_param`, `static_str_param`, `async_static_slice_param`, `lifetime_generic` |
| S2: disposing an `IMemoryOwner<T>` that an async call still had pinned freed the buffer under Rust | Pins are ref-counted; `Dispose` of a pinned owner defers the free to the last `Unpin` | `DisposingPinnedOwner_DefersFreeUntilAsyncCallCompletes`, `Pins_AreRefCounted` |
| S3: `FfiReadOnlySlice` accepted a null pointer with a length, or a misaligned pointer | `borrow` / `borrow_str` check both (and UTF-8) and return an error, surfaced as `RustFfiException` | `memory::tests::borrow_accepts_empty_and_aligned_and_rejects_misaligned_or_null`, `borrow_str_validates_utf8` |
| Misaligned slices of 8-byte-aligned elements were rejected, so record slices failed on win-x86 (32-bit .NET aligns such arrays to 4) | `borrow_valid` returns a `SliceParam`: borrowed in place when aligned, otherwise copied into an aligned buffer and validated there before any element is read | `elements::tests::misaligned_slices_are_copied_aligned_and_still_validated` (Miri, incl. i686); `TypeSurfaceTests.MisalignedRecordSlices_AreCopiedNotRejected`; `shims.rs` misaligned sync/async sums |
| R1: sync methods ran outside the Tokio context (`tokio::spawn` etc. panicked) | `catch_sync` enters the runtime | `panic::tests::catch_sync_runs_inside_the_tokio_context` |
| R4: a stream that panicked could be polled again | The stream is dropped; the panic is reported once, then end-of-stream | `stream_bridge::tests::panicking_stream_is_dropped_and_later_pulls_end` |
| N1: concurrent `MoveNextAsync` calls corrupted the enumerator | Throws `InvalidOperationException` | `ConcurrentMoveNextAsync_Throws` |
| N2: a throwing unpin leaked the native result; cancellation built an exception on the callback path | Cleanup survives throwing pins and frees the result; cancellation completes without an exception object | `ThrowingUnpin_FailsTaskWithoutLeakingResult`, `AlreadyCancelledToken_CompletesAsCancelled` |
| N3: user code could derive `RustCallContext` and reach the callback with arbitrary state | Derivation restricted to the runtime; `OnComplete` guarded | `CallContext_CannotBeDerivedOutsideRuntime` |
| N4: `FfiError.ToException` leaked the message when decoding threw | Message freed in `finally` | `ToException_FreesMessageWhenDecodingThrows` |
| N5: a stream item arriving after `DisposeAsync` leaked | Freed on arrival | `ItemAfterDispose_IsFreed` |
| A2: a `Taskferry.Runtime` / `taskferry-core` ABI mismatch failed in undefined ways | `taskferry_abi_version` export (now ABI 3) checked in `RustLibrary` on load | `AbiVersion_MatchesLoadedLibrary`, `AbiVersion_MismatchOrMissing_Throws` |
| C2: exports of every crate in the manifest bound to one library | `#[dotnet_export(library = "..")]`; the generator filters to `TaskferryLibrary` | `TaskferryLibrary_FiltersToNamedLibraries`, `RlibOnlyExports_BindToTheSingleTaskferryLibrary_UnlessNamedExplicitly` |
| C5: a struct named like a framework type (`Task`, `Memory`, `String`, ...) broke the generated code | All generated references are `global::`-qualified; function pointers live in `__TaskferryNative` | `StructNamedLikeAFrameworkType_Compiles` (10 cases) |
| C6: a method named `dispose`, `to_string`, `release_handle`, ... hid a `SafeHandle` / `object` member | Reported as `TFY002`; the other members are still generated | `MethodHidingSafeHandleMember_ReportsTfy002_AndKeepsTheRest` (8 cases) |
| C7: raw identifiers (`r#type`) leaked `r#` into symbols and C# names | Identifiers are unrawed | `KeywordAndRawIdentifierNames_Compile`, `symbols_are_crate_prefixed_unrawed_and_signature_hashed` |
| C8: symbols could collide across crates and types (`Foo::bar_baz` vs `Foo_bar::baz`), and a changed signature kept its name | Symbols are `tfy_<crate>__<Struct>__<fn>_<sighash8>` | `symbols_are_crate_prefixed_unrawed_and_signature_hashed`, `signature_hash_is_stable` |
| Use-after-free: a stream method could keep borrowing `&self` after `Dispose` | Shims borrow the handle through `borrow_handle` with a bounded lifetime; self-borrowing streams no longer compile | trybuild `self_borrowing_stream` |
| A Rust parameter named `handle` was passed as the object pointer | Generator emits `this.handle` | `SyncCalls_RoundTrip` (`Echo`) |
| Cancelled stream ended silently instead of throwing | Cursor reports cancellation when the stream was dropped by `cancel` | `StreamCancellation_DuringPendingPull_ThrowsAndDropsRustStream` |
| Parameter names `ctx` / `out` / `cancellation_token` clashed with generated locals | Generator locals are prefixed `__tfy_`; the token parameter is renamed on clash | `CancellableCall_ThatCompletes_ReturnsNormally` (`EchoAsync`) |
| Rust parameters named `__out`, `__state`, ... clashed with shim locals | Parser rejects parameter names starting with `__` | trybuild `reserved_param_name` |
| Methods named `clone`, `to_string`, ... resolved to `Arc`'s method in async shims | Shims call `Type::method(&*this, ..)` | trybuild `run/shadowed_names.rs` (async `clone`, `to_owned`, `as_ref`, `to_string`) |
| A panicking `Drop` in `free_*` / stream free / cancel aborted the process | Teardown runs under `guarded_drop` (catch_unwind + Tokio context) | `freeing_or_cancelling_a_stream_whose_drop_panics_does_not_abort`, trybuild `run/shadowed_names.rs`, `PanickingDrop_OnDispose_DoesNotAbort`, `PanickingStreamDrop_OnEarlyBreak_DoesNotAbort`, `PanickingStreamDrop_OnCancel_DoesNotAbort` |
| A managed exception could escape the `[UnmanagedCallersOnly]` callback | `Complete` implementations catch and route to the task/enumerator; `OnComplete` fails fast with a message only on a runtime bug | `ThrowingUnpin_FailsTaskWithoutLeakingResult` |
| A disposed `RustMemoryManager` could still be pinned | `Pin` throws `ObjectDisposedException` | `DisposedOwner_CannotBePinned` |
| `#[cfg]` on a method, record / data field, enum variant or parameter inside a `#[dotnet_export]` item was ignored by the macro, which runs before rustc applies it: where the condition was false the shim named something that did not exist (E0599 / E0061 / E0609 in generated code), and the manifest listed it either way | A compile error at the attribute (`#[cfg]`, or a `#[cfg_attr]` that can expand to one); methods that are not exported may keep it. `#[cfg]` on a whole exported item or impl block, above or below `#[dotnet_export]`, works as before | trybuild compile-fail `cfg_inside_item`; run-pass `cfg_items` |
| An exported `pub unsafe fn` became an ordinary safe .NET method: the shim is an `unsafe extern "C" fn`, so its call needed no `unsafe` block | A compile error at `unsafe` | trybuild compile-fail `unsafe_fn` |
| A type from a `macro_rules!` `$t:ty` fragment (an invisible group) or in parentheses was rejected as unsupported when it was `&str`, `&[T]`, `&[&str]`, `()`, `impl Stream<..>` or an object reference | The parser looks through groups and parentheses (`parser::strip`), also inside `Option<..>` / `RustResult<..>` and for the `+ 'static` bound of exported streams | trybuild run-pass `macro_rules_types` |
| `#[dotnet_export] impl a::Engine` / `impl crate::a::Engine` / `impl super::Engine` failed with E0425: the shims named the struct by its last path segment | The shims name the struct as the impl block does (also where `Self` is substituted); symbols, aliases and the manifest still use the last segment | trybuild run-pass `impl_paths` |
| A `#[deprecated]` exported function or method made its generated shim warn ("use of deprecated function"), an error under `deny(warnings)` | The shim allows `deprecated` | trybuild run-pass `deprecated` |
| The "unsupported return type" error for `Pin<Box<dyn Stream<..>>>` / `BoxStream<..>` did not say what to return | The message adds "to export a stream, return `impl Stream<Item = RustResult<T>>`" | trybuild compile-fail `boxed_stream_ret` |
| `taskferry-macros` declared `quote = "1"` / `proc-macro2 = "1"`, which cannot be resolved at minimal versions next to `syn` 2.0.87 (needs quote 1.0.35, proc-macro2 1.0.83) | Floors raised to those versions | `cargo +nightly check -Z direct-minimal-versions` on the macros crate alone (manual) |
| A `taskferry-bindings/.lock` left by a killed rustc stalled the next build about 30 s without a message | The lock holds its owner's pid; a lock whose owner is gone is broken after 1 s (Linux, macOS, BSD); any wait over 2 s prints one note | `a_lock_left_by_a_dead_process_is_broken_at_once`, `a_held_lock_names_its_owner_and_is_removed_on_drop`, `cargo_builds_write_the_manifest` |
| A failed rename of the merged manifest (file held open on Windows) was ignored: stale manifest, leftover `.tmp<pid>` file | Retried for 0.5 s, then the temp file is removed and one warning names the path; the compile goes on | `a_failed_replace_cleans_up_its_temp_file` |
| B13 (part): after renaming a cdylib in place, `default_library` stayed the old name when it sorted first | Fragments record their cargo target (`<crate>.origin`); a fragment superseded by the same target under a new name is not picked as `default_library` | `a_renamed_crate_is_not_the_default_library`, `fragments_without_origin_keep_the_alphabetical_default`, `cargo_builds_write_the_manifest` |
| Generated code raised CS1591 (29 on a small crate) with `GenerateDocumentationFile`, an error under `TreatWarningsAsErrors` | `#pragma warning disable CS1591` in every generated file | `DocumentationFileOn_GeneratedCodeRaisesNoDocumentationWarnings` |
| A missing or wrong-architecture native library surfaced as a raw `DllNotFoundException` with a dozen dlopen lines | `RustLibrary.Load` rethrows the same type with name, RID, architecture, directory and causes | `LoadingAMissingLibrary_ThrowsDllNotFoundWithTheUsualCauses`, `LoadingAFileThatIsNotALibrary_ThrowsWithTheUsualCauses` |
| `TaskferryCrate` builds for musl RIDs could never produce the cdylib (crt-static) | The targets pass `CARGO_TARGET_<TRIPLE>_RUSTFLAGS=-C target-feature=-crt-static` | `check-templates.sh` (`check_cross`) checks what cargo receives; a real musl link has not been run |
| A cargo failure was printed three times, one `TASKFERRY006` per output line | One single-line error with the first compiler error and hints | `check-templates.sh` (exactly one TASKFERRY006) |
| A crate without `crate-type = ["cdylib"]` built "successfully" with a misleading `TASKFERRY002`, then failed at run time | The warning names the `Cargo.toml` change | — (manual repro) |
| `Taskferry.Runtime` shipped no XML documentation | `GenerateDocumentationFile` on | — (nupkg contents) |
| Four tests raced timers (50 ms, 250 ms, 100-of-200 ms, 1 s) | Explicit release or cancel, generous bounds | the tests themselves, 25 loops under load |
| A C# language version below 11 gave raw CS8936 / CS8706 in `.g.cs` | `TFY010` | `LanguageVersionBelow11_ReportsTfy010_AndGeneratesNothing` |
| The up-to-date check listed a nonexistent `build.rs` and missed `Cargo.lock`, `.cargo/config.toml`, `rust-toolchain.toml` | Conditional inputs | — (`dotnet msbuild -getItem:UpToDateCheckInput`) |
