# Bugs

Known defects and sharp edges. Fixed bugs are kept at the bottom as a record of what the
regression tests cover. Planned work lives in [OPEN_ITEMS.md](OPEN_ITEMS.md).

## Open

### B2 — A never-disposed `IMemoryOwner<T>` leaks its Rust buffer
`RustMemoryManager<T>` deliberately has no finalizer: a `Span<T>` does not keep the manager
alive, so finalizing could free memory that is still being read (CA2015). Forgetting `Dispose`
therefore leaks native memory instead. `RustLibrary.LiveBuffers` exposes the live count.

### B3 — A dropped Rust task reports "cancelled" even when nobody cancelled
If a `CompletionGuard` is dropped without completing (task abort, or a future whose `Drop` panics
during the inline first poll), .NET sees `TaskCanceledException` with a default token. This is the
specified behaviour, but it is indistinguishable from a real cancellation. Task abort is not
reachable today (the runtime never shuts down).

### B4 — Rust panics print to stderr and carry no stack trace
The default panic hook still prints `thread '...' panicked at ...` for every caught panic, and
`RustFfiException` contains only the panic message, not the location or backtrace.

### B5 — NuGet advisory on the NativeAOT compiler package
`Microsoft.DotNet.ILCompiler` 9.0.7 (pinned by .NET SDK 9.0.303) is flagged NU1903
(GHSA-p3jp-9v83-76w9). It is left as a visible warning. CI installs the current SDK and is not
affected. **Fix:** update the local .NET SDK.

### B6 — Only 64-bit layouts are asserted
The Rust/C# struct layout parity tests are compiled only for 64-bit targets. 32-bit is unverified.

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
Streams of primitives and records are pulled with `taskferry_stream_next_batch`: one native call
takes up to 64 items that are already ready. The stream is therefore polled past the item the
consumer asked for (bounded prefetch of ready items, never waiting for more). Side effects of
producing those items happen early, and items fetched but not consumed before an early break are
dropped. The first item of a batch still waits normally, so backpressure on pending items holds.

### B11 — The context pool allocates once it is exhausted
Async calls rent a pooled `RustTaskContext` (pool size `2 × ProcessorCount`, clamped to 8–64, per
generic instantiation). Beyond that many concurrent calls, each extra call allocates a new context
(about 189 B per call in the perf runs) plus its `GCHandle`.

### B12 — `Option<String>` parameters allocate
`Option<String>` parameters are encoded with `Encoding.UTF8.GetBytes` (a `byte[]` per call);
plain `&str` / `String` parameters use a native buffer (async) or
`stackalloc` / `ArrayPool` (sync).

### B13 — Removing a crate's last export leaves a stale manifest fragment
The manifest is merged from per-crate fragments, and nothing runs the macro for a crate that no
longer has exports, so its fragment stays (likewise, a compile that fails after macro expansion
still rewrites the fragment). Contained on the .NET side: exports are resolved lazily per method
(a missing one throws `EntryPointNotFoundException` naming the symbol, only for that call), and
symbol names carry a signature hash, so a stale entry cannot call into a changed ABI.
**Workaround:** delete `<target>/<profile>/taskferry-bindings/` and rebuild.

### B14 — The updated CI workflows have not run on GitHub yet
The linux-arm64 and osx-x64 legs, the package-consumer job, the release workflow and trusted
publishing were verified only locally (macOS arm64) so far.

## Fixed

| Bug | Fix | Covered by |
|---|---|---|
| B1: editor tooling and `cargo check` / `test` / `clippy` could write a stale or mismatched manifest | Manifest written only for real builds (rustc `--emit` with `link`, no `--test`, a library crate type), next to the artifact in `<target>/[<triple>/]<profile>/`; `--target-dir` honoured; fragment merge under a lock; exports resolved lazily per method | `codegen_meta::tests::non_shipping_invocations_write_nothing`, `cargo_build_writes_next_to_artifact`, `publish_merges_fragments_under_a_lock`; `ExportsResolveLazily_AMissingSymbolFailsOnlyItsOwnCall` |
| S1: a borrowed parameter with a named lifetime (`&'static [u8]`) let safe code keep .NET-pinned memory | Named lifetimes on borrowed params and `&'a self` rejected; shims borrow through a local `()` scope, so `'static` cannot be inferred | trybuild `static_slice_param`, `static_str_param`, `async_static_slice_param`, `lifetime_generic` |
| S2: disposing an `IMemoryOwner<T>` that an async call still had pinned freed the buffer under Rust | Pins are ref-counted; `Dispose` of a pinned owner defers the free to the last `Unpin` | `DisposingPinnedOwner_DefersFreeUntilAsyncCallCompletes`, `Pins_AreRefCounted` |
| S3: `FfiReadOnlySlice` accepted a null pointer with a length, or a misaligned pointer | `borrow` / `borrow_str` check both (and UTF-8) and return an error, surfaced as `RustFfiException` | `memory::tests::borrow_accepts_empty_and_aligned_and_rejects_misaligned_or_null`, `borrow_str_validates_utf8` |
| R1: sync methods ran outside the Tokio context (`tokio::spawn` etc. panicked) | `catch_sync` enters the runtime | `panic::tests::catch_sync_runs_inside_the_tokio_context` |
| R4: a stream that panicked could be polled again | The stream is dropped; the panic is reported once, then end-of-stream | `stream_bridge::tests::panicking_stream_is_dropped_and_later_pulls_end` |
| N1: concurrent `MoveNextAsync` calls corrupted the enumerator | Throws `InvalidOperationException` | `ConcurrentMoveNextAsync_Throws` |
| N2: a throwing unpin leaked the native result; cancellation built an exception on the callback path | Cleanup survives throwing pins and frees the result; cancellation completes without an exception object | `ThrowingUnpin_FailsTaskWithoutLeakingResult`, `AlreadyCancelledToken_CompletesAsCancelled` |
| N3: user code could derive `RustCallContext` and reach the callback with arbitrary state | Derivation restricted to the runtime; `OnComplete` guarded | `CallContext_CannotBeDerivedOutsideRuntime` |
| N4: `FfiError.ToException` leaked the message when decoding threw | Message freed in `finally` | `ToException_FreesMessageWhenDecodingThrows` |
| N5: a stream item arriving after `DisposeAsync` leaked | Freed on arrival | `ItemAfterDispose_IsFreed` |
| A2: a `Taskferry.Runtime` / `taskferry-core` ABI mismatch failed in undefined ways | `taskferry_abi_version` export (ABI 2) checked in `RustLibrary` on load | `AbiVersion_MatchesLoadedLibrary`, `AbiVersion_MismatchOrMissing_Throws` |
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
| Methods named `clone`, `to_string`, ... resolved to `Arc`'s method in async shims | Shims call `Type::method(&*this, ..)` | — |
| A panicking `Drop` in `free_*` / stream free / cancel aborted the process | Teardown runs under `guarded_drop` (catch_unwind + Tokio context) | — |
| A managed exception could escape the `[UnmanagedCallersOnly]` callback | `Complete` implementations catch and route to the task/enumerator; `OnComplete` fails fast with a message only on a runtime bug | `ThrowingUnpin_FailsTaskWithoutLeakingResult` |
| A disposed `RustMemoryManager` could still be pinned | `Pin` throws `ObjectDisposedException` | — |
