# CLAUDE.md — Master Engineering Blueprint: `taskferry`

## 1. Executive Vision & Problem Statement
Build **`taskferry`**, an open-source, zero-copy, NativeAOT-compatible FFI bridge between **Async Rust (`Tokio` / `futures::Stream`)** and **Modern C# (.NET 8/9+ `Task<T>` / `IAsyncEnumerable<T>` / `Span<T>`)**.

### The Industry Gap
While `PyO3` + `maturin` solved Rust-to-Python interop, .NET teams adopting high-performance Rust engines (for vector search, cryptography, local LLM tokenization, or streaming parsers) are still forced to hand-roll fragile `GCHandle` + `TaskCompletionSource` state machines or pay heavy serialization penalties. `taskferry` eliminates this friction with a single `#[dotnet_export]` attribute in Rust and a C# Roslyn Incremental Source Generator (`Taskferry.Generator`) that emits safe, zero-allocation bindings at compile time.

---

## 2. Target Developer Experience (The "North Star" API)

### Rust Side (`crates/taskferry-example/src/lib.rs`)
```rust
use taskferry_core::{FfiSlice, RustResult};
use taskferry_macros::dotnet_export;
use futures::Stream;

#[dotnet_export]
pub struct TokenizerEngine {
    // Internal state safely owned on Rust heap
}

#[dotnet_export]
impl TokenizerEngine {
    pub fn new(vocab_json: &[u8]) -> RustResult<Self> { ... }

    /// Runs on Tokio once it awaits something pending (the synchronous prefix runs on the
    /// caller's thread; CPU-heavy bodies use `#[taskferry(blocking)]`).
    /// Input `text` is pinned zero-copy from C# `ReadOnlyMemory<byte>`.
    /// Output `Vec<u32>` is transferred zero-copy to C# as `Memory<uint>`.
    pub async fn encode_async(&self, text: &[u8]) -> RustResult<Vec<u32>> { ... }

    /// Streams tokens back to C# as `IAsyncEnumerable<uint>` with backpressure.
    pub fn stream_tokens(&self, prompt: String) -> impl Stream<Item = RustResult<u32>> { ... }
}
Generated C# Side (Consumed by .NET Developers)C#using var engine = TokenizerEngine.Create(vocabBytes.Span);

// 1. Non-blocking async call with zero-copy Memory<uint> return and CancellationToken support
using IMemoryOwner<uint> tokenOwner = await engine.EncodeAsync(inputMemory, cancellationToken);
ReadOnlySpan<uint> tokens = tokenOwner.Memory.Span;

// 2. Native async streaming with early-break cleanup
await foreach (uint token in engine.StreamTokens("Hello world", cancellationToken))
{
    Console.WriteLine(token);
}
3. Workspace ArchitectureMaintain this exact monorepo layout:Plaintexttaskferry/
├── CLAUDE.md                                # This master specification
├── Cargo.toml                               # Rust workspace (resolver = "2")
├── crates/
│   ├── taskferry-core/                   # FFI ABI structs, Tokio runtime, PanicCatcher, GCHandle bridge
│   │   └── src/
│   │       ├── lib.rs
│   │       ├── runtime.rs                   # Global multi-thread Tokio runtime + CancellationToken registry
│   │       ├── memory.rs                    # FfiSlice<T>, FfiBytes, FfiString, DropCallback
│   │       ├── task_bridge.rs               # TaskCallback<T>, AtomicBool single-resolution guard
│   │       ├── stream_bridge.rs             # Pull-based async stream cursor for IAsyncEnumerable<T>
│   │       └── panic.rs                     # catch_unwind / FutureExt::catch_unwind -> FfiError
│   ├── taskferry-macros/                 # #[dotnet_export] proc-macro
│   │   └── src/
│   │       ├── lib.rs
│   │       ├── parser.rs                    # Parses structs, impl blocks, async fn, Stream return types
│   │       ├── codegen_rust.rs              # Generates extern "C" shims & C-ABI type conversions
│   │       └── codegen_meta.rs              # Emits deterministic JSON/binary FFI schema for C# generator
│   └── taskferry-example/                # Reference cdylib crate
│       └── src/
│           ├── lib.rs
│           ├── stress_ops.rs                # Deliberate panics, delays, large buffers, cancellations
│           └── hf_tokenizer.rs              # Real-world wrapper around Hugging Face `tokenizers` crate
├── dotnet/
│   ├── Taskferry.slnx                     # .NET solution file
│   ├── Taskferry.Runtime/                 # Core runtime library (net8.0;net9.0;net10.0, AllowUnsafeBlocks=true)
│   │   ├── RustSafeHandle.cs                # SafeHandleZeroOrMinusOneIsInvalid base class
│   │   ├── RustMemoryManager.cs             # MemoryManager<T> wrapping Rust-owned FfiSlice<T>
│   │   ├── RustTaskBridge.cs                # pooled IValueTaskSource contexts + GCHandle + [UnmanagedCallersOnly]
│   │   ├── RustAsyncEnumerable.cs           # IAsyncEnumerable<T> / IAsyncEnumerator<T> cursor wrapper
│   │   ├── RustCancellationHandle.cs        # RustLibrary: shared exports, ABI check, CancelCell bridge
│   │   └── RustFfiException.cs              # Marshaled Rust error & panic stack trace exception
│   ├── Taskferry.Generator/               # Roslyn IIncrementalGenerator (netstandard2.0)
│   │   └── BindingGenerator.cs              # Reads emitted FFI schema JSON and generates partial C# classes
│   └── Taskferry.Tests/                   # xUnit + BenchmarkDotNet verification suite
│       ├── ConcurrencyAndGcTests.cs         # 10k concurrent tasks + aggressive GC.Collect() torture tests
│       ├── ZeroCopyMemoryTests.cs           # Verifies pointer identity & destructor firing on Dispose()
│       ├── StreamingAndCancelTests.cs       # Early `await foreach` break & CancellationToken propagation
│       ├── PanicSafetyTests.cs              # Verifies Rust panic!() becomes RustFfiException cleanly
│       └── FfiBenchmarks.cs                 # BenchmarkDotNet: zero-copy Memory<T> vs byte[] P/Invoke
└── scripts/
    ├── verify.sh                            # Full Rust + C# build, artifact copy, and test runner
    └── bench.sh                             # Runs BenchmarkDotNet in Release mode
4. Exact C-ABI Data Structures & Memory ContractsEvery struct crossing the FFI boundary must use #[repr(C)] in Rust and [StructLayout(LayoutKind.Sequential)] in C#. Never pass Rust String, Vec<T>, &[T], Result<T, E>, Option<T>, or bool directly across extern "C".4.1 Primitive Mapping RulesRust TypeC-ABI RepresentationC# RepresentationNotesboolu8 (0 = false, 1 = true)byte (converted to bool)Avoids C# 4-byte BOOL vs Rust 1-byte bool UB&[T] (C# → Rust)FfiReadOnlySlice<T>FfiReadOnlySlice<T>Pinned via MemoryHandle until future completesVec<T> (Rust → C#)FfiOwnedSlice<T>RustMemoryManager<T>Zero-copy; Rust frees on SafeHandle.ReleaseHandle()String (Rust → C#)FfiOwnedSlice<u8>Encoding.UTF8.GetStringDecoded & immediately freed in C# callbackResult<T, E>FfiOutcome<T>TaskCompletionSource<T>Tagged union (is_ok: u8, value: T, err: FfiError)&OpaqueStruct*const c_voidRustSafeHandleReference-counted (Arc<T>) for async methods!4.2 Critical Lifetime Invariant: Arc<T> for Async Methods on Opaque StructsTRAP TO AVOID: If C# calls var task = engine.EncodeAsync(data); engine.Dispose(); await task;, a raw *const Engine pointer would dangle while Tokio is still executing!Mandatory Rule: Every #[dotnet_export] struct must internally wrap its state in Arc<InnerState>.Synchronous methods borrow &InnerState while C# holds DangerousAddRef on RustSafeHandle.async fn methods clone the Arc<InnerState> synchronously inside the extern "C" shim before spawning onto Tokio. That way, even if C# disposes the SafeHandle 1 nanosecond after starting the Task, the Rust struct stays alive until the Tokio task finishes, then drops cleanly.4.3 FfiOwnedSlice<T> (Zero-Copy Rust → C#)Rust#[repr(C)]
pub struct FfiOwnedSlice<T> {
    pub ptr: *mut T,
    pub len: usize,
    pub cap: usize,
    /// Type-erased destructor: `unsafe extern "C" fn(ptr: *mut T, len: usize, cap: usize)`
    pub drop_fn: unsafe extern "C" fn(*mut T, usize, usize),
}
In C#, RustMemoryManager<T> extends MemoryManager<T>, returns new Span<T>(slice.ptr, (int)slice.len) from GetSpan(), and invokes slice.drop_fn(slice.ptr, slice.len, slice.cap) inside Dispose(bool disposing).Zero heap allocations for buffer data on the .NET GC heap.4.4 Async Task<T> Completion State MachineC# Caller:Creates var tcs = new TaskCompletionSource<T>(TaskCreationOptions.RunContinuationsAsynchronously); (CRITICAL: RunContinuationsAsynchronously prevents Tokio worker threads from being hijacked by C# synchronous await continuations!)Pins input ReadOnlyMemory<T> arguments via MemoryHandle and stores them alongside tcs in a TaskCallContext<T> object.Allocates GCHandle handle = GCHandle.Alloc(context, GCHandleType.Normal);.Passes GCHandle.ToIntPtr(handle) and a static [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])] callback pointer to Rust.Rust Shim:Wraps (state_ptr, callback_fn) in a CompletionGuard containing completed: AtomicBool.If the CompletionGuard is dropped without complete() being called (e.g., Tokio runtime shutdown or task abort), its Drop impl automatically invokes callback_fn(state_ptr, FfiOutcome::cancelled()) so C# never leaks a GCHandle or hangs a Task.C# Callback ([UnmanagedCallersOnly]):Reconstructs GCHandle.FromIntPtr(statePtr), extracts TaskCallContext<T>, disposes all pinned input MemoryHandles, calls handle.Free(), and resolves tcs.TrySetResult(...) or tcs.TrySetException(...).4.5 Pull-Based IAsyncEnumerable<T> Streaming ProtocolInstead of Rust pushing unconstrained callbacks (which causes unbounded memory growth if C# consumes slowly), implement a pull-based async cursor:Rust boxes the Pin<Box<dyn Stream<Item = RustResult<T>> + Send>> behind an opaque *mut FfiStreamCursor.C# RustAsyncEnumerator<T>.MoveNextAsync() calls extern "C" fn stream_poll_next(cursor_ptr, state_ptr, on_item_callback).Rust spawns cursor.next().await onto Tokio and resolves the single-item TaskCompletionSource<FfiStreamItem<T>> (HasItem(T) | EndOfStream | Error(FfiError)).When C# exits await foreach (normally, via exception, or via CancellationToken), DisposeAsync() calls extern "C" fn stream_free(cursor_ptr), immediately dropping the Rust stream and aborting upstream work.5. Phased Execution Plan & Acceptance CriteriaExecute sequentially. Run ./scripts/verify.sh at the end of every phase and verify 100% pass rate before moving to the next phase.Phase 1: Workspace Bootstrap & Core FFI RuntimeVerify toolchains (rustc --version, cargo --version, dotnet --version).Create the workspace structure (Cargo.toml, crates/*, dotnet/*, scripts/verify.sh).Implement taskferry-core:Global multi-threaded tokio::runtime::Runtime via OnceLock.FfiOwnedSlice<T>, FfiReadOnlySlice<T>, FfiError, FfiOutcome<T>.CompletionGuard with AtomicBool single-fire guarantee and Drop-based leak prevention.catch_unwind + FutureExt::catch_unwind panic wrapper.Implement Taskferry.Runtime (RustSafeHandle, RustMemoryManager<T>, RustTaskBridge, RustFfiException).Acceptance Gate: A hand-wired test function in taskferry-example passes a buffer from C# to Rust, transforms it asynchronously on Tokio, returns a zero-copy IMemoryOwner<byte>, and passes dotnet test.Phase 2: Procedural Macro (#[dotnet_export]) & C# Source GeneratorImplement taskferry-macros:Parse #[dotnet_export] on struct and impl blocks.Generate extern "C" constructors, destructors (free_<Struct>), sync methods, and async fn shims with automatic Arc<T> cloning.Emit a clean JSON metadata manifest (target/taskferry-bindings.json) during build describing every exported struct, method signature, and repr(C) layout.Implement Taskferry.Generator (Roslyn IIncrementalGenerator):Consume the JSON manifest as AdditionalFiles in .csproj and emit idiomatic, XML-documented C# partial classes with LibraryImport (NativeAOT-ready, zero runtime reflection).Wire C# CancellationToken to tokio_util::sync::CancellationToken so cancelling in C# aborts the in-flight Rust future immediately.Acceptance Gate: taskferry-example compiles with zero manual DllImport declarations in C#; dotnet publish -p:PublishAot=true succeeds cleanly.Phase 3: IAsyncEnumerable<T> Streaming SupportExtend #[dotnet_export] to support methods returning impl Stream<Item = RustResult<T>> + Send + 'static.Implement FfiStreamCursor in taskferry-core and RustAsyncEnumerable<T> in Taskferry.Runtime.Update Taskferry.Generator to emit IAsyncEnumerable<T> methods accepting [EnumeratorCancellation] CancellationToken cancellationToken = default.Acceptance Gate: C# await foreach consumes a 10,000-item async stream from Rust, and breaking out at item #5 triggers the Rust stream's Drop counter within 50ms.Phase 4: Real-World Showcase (hf_tokenizer) & Torture BenchmarksAdd Hugging Face tokenizers (with onig or fancy-regex pure-Rust backend so cross-platform linking is frictionless) to taskferry-example wrapped via #[dotnet_export].Build the full xUnit adversarial test suite in Taskferry.Tests:GC Compaction Torture Test: Spawn 10,000 concurrent EncodeAsync calls with randomized payloads while a dedicated background thread runs GC.Collect(2, GCCollectionMode.Aggressive, true, true); GC.WaitForPendingFinalizers(); continuously. Assert 0 crashes, 0 corrupted bytes, and 0 leaked GCHandles.Panic Resilience Test: Invoke an async fn that executes panic!("boom") mid-await; verify C# receives RustFfiException with "boom" in the message and subsequent calls continue normally.Mid-Flight Dispose Test: Dispose TokenizerEngine immediately after firing 500 async tasks; verify all 500 tasks complete cleanly without use-after-free.Build FfiBenchmarks.cs (BenchmarkDotNet) comparing 1MB buffer round-trips via taskferry zero-copy Memory<byte> vs. standard byte[] P/Invoke marshaling (measuring throughput and Allocated bytes).6. Autonomous Engineering & Debugging ProtocolVerify Every Change: Never assume FFI code compiles or runs cleanly. Run ./scripts/verify.sh after every module implementation.Platform-Aware Dynamic Library Handling: scripts/verify.sh must detect OS (Darwin -> lib*.dylib, Linux -> lib*.so, Windows -> *.dll) and copy the compiled artifact into dotnet/Taskferry.Tests/bin/... automatically.Zero-Tolerance for UB:Never use DllImport in generated C# code—always use [LibraryImport] (source-generated P/Invoke) for NativeAOT compatibility.Every unsafe block in Rust and C# must have a // SAFETY: comment proving pointer validity, alignment, and lifetime bounds.If a native crash (SIGSEGV / SIGABRT) occurs during dotnet test, immediately run cargo test and inspect struct alignment (size_of / offset_of parity assertions between Rust and C#) before writing more features.Progress Tracking: After completing each phase, update a ## Status checklist at the bottom of this file so session state stays accurate.Begin now by inspecting the environment (rustc --version, dotnet --version), creating scripts/verify.sh, and executing Phase 1.
```

---

### Optional: `.claude/settings.json` for Hands-Free Execution
To prevent Claude Code from stopping to ask permission every time it runs `cargo`, `dotnet`, or `./scripts/verify.sh`, create `.claude/settings.json` alongside `CLAUDE.md`:

```json
{
  "permissions": {
    "allow": [
      "Bash(cargo *)",
      "Bash(rustc *)",
      "Bash(dotnet *)",
      "Bash(./scripts/verify.sh)",
      "Bash(./scripts/bench.sh)",
      "Bash(mkdir *)",
      "Bash(cp *)",
      "Bash(ls *)"
    ]
  },
  "hooks": {
    "PostToolUse": [
      {
        "matcher": "Edit|Write",
        "hooks": [
          {
            "type": "command",
            "command": "if [ -f Cargo.toml ]; then cargo check --workspace --quiet 2>&1 | head -n 30; fi"
          }
        ]
      }
    ]
  }
}
```

---

## Status

Last full `./scripts/verify.sh` pass: 2026-12-24, branch `feature/0.2.0-wave5` (macOS arm64, rustc 1.100.0, .NET SDK
11.0.101 + .NET 8, 9 and 10 runtimes): Rust workspace tests (102 unit tests, 1 of them an ignored child-process helper;
3 runtime integration tests; 1 trybuild harness with 59 compile-fail and 11 run-pass cases), the edition 2024
fixture (`tests/edition2024`), `Taskferry.Tests` 209/209 on each of net8.0, net9.0, net10.0 and net11.0,
`Taskferry.Generator.Tests` 93/93, quick-start sample and NativeAOT publish + run on the same four; `./scripts/check-docs.sh`,
`./scripts/check-templates.sh`, `cargo clippy -D warnings` and `cargo fmt --check` clean. Same day:
`./scripts/miri.sh` passes (Tree Borrows on
aarch64-apple-darwin, i686-unknown-linux-gnu and i686-pc-windows-msvc: core 73 passed, 3 ignored; Stacked Borrows on
the host with three `futures::stream::unfold` false positives skipped) and `./scripts/asan.sh` passes (net10.0, 208/208
under ASan). Miri and ASan passed in CI on PR #27, with data structs but without wave 5.
The Linux ASan and win-x86 CI jobs in `.github/workflows/assurance.yml` were green on GitHub for PR #2.

- [x] Phase 1 — core FFI runtime + `Taskferry.Runtime`; hand-wired gate: `ZeroCopyMemoryTests.HandWired_AsyncTransform_ReturnsZeroCopyMemoryOwner`
- [x] Phase 2 — `#[dotnet_export]` + `Taskferry.Generator` + cancellation; NativeAOT gate: `dotnet/Taskferry.AotSmoke` (published and run by `verify.sh`)
- [x] Phase 3 — `IAsyncEnumerable<T>` streaming; gate: `StreamingAndCancelTests.EarlyBreak_DropsRustStreamWithin50ms`
- [x] Phase 4 — `hf_tokenizer` showcase, torture tests (`GcCompactionTorture_10kCallsPendingAtOnce`,
  `MidFlightDispose_500PendingCalls_KeepRustStateAlive`), `FfiBenchmarks` (`./scripts/bench.sh`)
- [x] Pre-release audit (branch `audit-fixes`): soundness, runtime hardening, ABI handshake, manifest pipeline,
  broader type surface, hot-path performance; record in `docs/BUGS.md`
- [x] Next wave (branch `next-wave`): panic location / backtrace and typed error codes, `CODE_ABORTED` (ABI 3);
  `Callback<A>` parameters, `&[&str]` / `Vec<String>` parameters, enums in records and slices (manifest 4);
  configurable Tokio runtime, `RustDiagnostics` with opt-in leak tracking, growable context pool; Miri / ASan /
  32-bit assurance (`docs/ASSURANCE.md`); tokenizer showcase vs Microsoft.ML.Tokenizers (`docs/SHOWCASE.md`)
- [x] Wave 3 (branch `wave3`):
  objects (`wave3-objects`): exported objects as returns and `&T` / `Arc<T>` parameters, async constructors
  (manifest 5); gate: `ObjectSurfaceTests`
- [x] `Func<A, R>` value-returning callbacks (`wave3-func-callbacks`, manifest 5); gate: `FuncCallbackTests`
- [x] Edge fixes (`wave3-edges`): `bool` record fields, callback release skipped after `ProcessExit` (B17),
  collision-free callback shape names, capped backtrace in `RustFfiException.ToString()` and
  `ResetBacktraceCapture` (B16)
- [x] Perf (`wave3-perf`): batched pulls for every stream item type (F5), context pool default 1024
  (B18) and `ResetPoolStats`, one-time Tokio context entry per thread, outcomes read in place (`docs/TESTING.md`)
- [x] Wave 4 objects (branch `wave4-objects`, on `wave3`): objects as stream items (also `Arc<T>`,
  `Option<Arc<T>>`, `Vec<Arc<T>>`; prefetched items disposed on break / dispose / cancel), `Option<&T>` /
  `Option<Arc<T>>` parameters, `Vec<Arc<T>>` returns, TFY008 for objects by value; AotSmoke covers objects.
- [x] Wave 5 object collections (branch `wave5-object-collections`, manifest 6): `&[Arc<T>]` / `Vec<Arc<T>>` /
  `Option<Vec<Arc<T>>>` parameters (`ReadOnlySpan<T>` / `T[]` on streams / `T[]?`; every element AddRef'd by
  `ObjectArrayArg<T>`, Rust clones each `Arc` before the shim returns), `Option<Vec<Arc<T>>>` returns and stream
  items (`T[]?`); gate: `ObjectSurfaceTests.ObjectArrayParameters_*`, `OptionalObjectArrays_*`
- [x] B21 (`wave3-b21`): same-named exported types are a compile error (macro) / TFY009 (generator) instead of
  binding the wrong C# type
- [x] Wave 4 .NET side (branch `wave4-dotnet`): sync shims skip zeroing (H3), one-item `RustAsyncEnumerator`
  removed (H7), shared callback / func argument lowering (F7), `bool` element error (F9), no delegate calls after
  `ProcessExit` (B23), pool trim on lowering `MaxPooledContexts` (B25), types named `Func` / `Callback` (B27),
  `samples/QuickStart` on net8.0 and net9.0 (W2)
- [x] Wave 4 hot path (branch `wave4-hotpath`): no allocation for async calls that complete inline (H1), one panic
  catch per stream batch (H2), error part of success outcomes left uninitialised (H4), B24
- [x] Release prep for 0.1.0 (branch `wave4`): CHANGELOG rewritten as the 0.1.0 release notes (the release
  workflow publishes that section), license files in each published crate, yanked lockfile entries updated,
  full benchmark suite re-run, a cancelled stream stops serving buffered items
- [x] 0.1.0 released 2026-12-15 (tag `v0.1.0` on `main`): crates.io (`taskferry`, `taskferry-core`,
  `taskferry-macros`), nuget.org (`Taskferry.Runtime`, `Taskferry.Generator`), GitHub Release
- [x] 0.1.1 prepared (branch `release/0.1.1`, not published yet): exported streams compile on edition 2024 (B29), one
  tested README / getting-started example (`scripts/check-docs.sh`), .NET 10 and 11 in the test matrix, `net10.0`
  build of `Taskferry.Runtime`

- [x] 0.1.1 released 2026-12-23 and 0.2.0 released 2027-01-01 (tags `v0.1.1`, `v0.2.0`): crates.io, nuget.org (with
  `Taskferry.Templates` from 0.2.0), GitHub Releases
- [x] 0.2.1 released 2027-01-01 (tag `v0.2.1`; crates.io, nuget.org, GitHub Release; hardening, ABI 3 and manifest 6 unchanged): spanned macro errors for
  `#[cfg]` inside exported items and `unsafe fn`, path impl targets, `macro_rules!` types; manifest lock / replace /
  renamed-crate fixes and B32; musl builds through `TaskferryCrate`, actionable native-library load errors, CS1591,
  one-line TASKFERRY006, TFY010, Runtime XML docs and hidden plumbing types, package validation against 0.2.0; release
  workflow pushes NuGet in dependency order and verifies the published packages. Locally verified on macOS arm64
  with the Rust suite and the .NET suites on net10.0 only (no .NET 11 SDK on the machine); CI is the full gate.
- [x] 0.2.0 prepared (branch `release/0.2.0`, on `release/0.1.1`, not pushed or published): `dotnet build` runs cargo
  (`TaskferryCrate`), `Taskferry.Templates` (`scripts/check-templates.sh`), data structs, `TaskferryVisibility`, README
  split into README + `docs/REFERENCE.md`, `samples/HtmlRewriter` (`lol_html`, run in CI on Linux). Open: the library template's workflow has never run on GitHub.
- [x] Wave 5 (branch `wave5`, merged into 0.2.0 on `feature/0.2.0-wave5`; manifest 6, ABI 3): `&[bool]` / `Vec<bool>` elements (issue #6;
  gate: `BoolElementTests`), `Func` returning `Option<R>` / `Vec<T>` / `Vec<String>` (issue #8; gate:
  `FuncCallbackTests`), W5 regression tests
- [x] Wave 5 `&mut self` (branch `wave5-mut-self`, issue #10): `#[dotnet_export(mutable)]` structs behind a Tokio
  mutex (`taskferry_core::object`); gate: `MutableObjectTests`, trybuild `mutable.rs`
- [x] Wave 5 async callbacks (branch `wave5-async-callbacks`, issue #9, manifest 6, ABI 3): `AsyncFunc<A, R>` as
  `Func<.., CancellationToken, ValueTask<R>>` (`taskferry_core::callback::async_func`,
  `RustCallbacks.CompleteAsyncCall`); gate: `AsyncCallbackTests`, `callback::async_func` tests under Miri, trybuild
  `async_funcs.rs`
- [x] After wave 5, also in 0.2.0 (on `feature/0.2.0-wave5`; manifest 6, ABI 3): `Option<&str>` / `Option<&[T]>`
  parameters (issue #17; gate: `OptionBorrowedTests`), `Option` of `Callback` / `Func` / `AsyncFunc` parameters (first
  step of issue #19) and `CallbackError::stack_trace` (issue #20), tests of the 0.2.0 features together
  (`CrossFeatureTests`; two process aborts with data structs fixed, see `docs/BUGS.md`). Open: the win-x86 NativeAOT step
  in `assurance.yml` (issue #25) has never run.

### Deviations from this spec (deliberate)

- **No `[LibraryImport]` in generated code.** A Roslyn source generator cannot feed another one, so emitted
  `[LibraryImport]` partials would never get implemented. Generated bindings call blittable
  `delegate* unmanaged[Cdecl]` function pointers, each resolved lazily on first use via `NativeLibrary` (a missing
  export throws `EntryPointNotFoundException` naming the symbol, for that call only; no `DllImport`, no
  marshalling stubs, NativeAOT-verified).
- **Async methods return `ValueTask` / `ValueTask<T>`, not `Task<T>`.** They are backed by pooled
  `IValueTaskSource` contexts (`ManualResetValueTaskSourceCore` with `RunContinuationsAsynchronously`), each owning
  one reused `GCHandle`, instead of a `TaskCompletionSource` and a `GCHandle` per call. Awaiting one twice throws.
- **Async bodies are polled once inline.** The shim polls the future on the calling thread inside the Tokio
  context; a future that is already ready completes synchronously without a Tokio task, otherwise it is spawned.
  The synchronous prefix of an async body therefore runs on the caller's thread (like a C# `async` method before
  its first `await`); CPU-heavy bodies should use `#[taskferry(blocking)]` (Tokio's blocking pool).
- **Cancellation uses a one-shot Rust `CancelCell`** handed to .NET through an out-parameter, only when the token
  can be cancelled, instead of a per-call `tokio_util` token wrapped in a finalizable `RustCancellationHandle`.
  An already-cancelled token returns `ValueTask.FromCanceled` without native work. Streams still use a
  `tokio_util` `CancellationToken` per cursor.
- **`CompletionGuard` has no `AtomicBool`.** `complete` consumes the guard and suppresses `Drop`, so single-fire is
  enforced by ownership.
- **`FfiOutcome::err` is `MaybeUninit<FfiError>`**, written only on failure (read it with `FfiOutcome::error()`);
  .NET interprets `Err` only when `IsOk == 0`. The inline first poll of an async call runs in a per-thread recycled
  task allocation (`task_bridge::TaskBox`), not a fresh `Box`.
- **`FfiError` carries more than a message.** It is `{ code: i32, error_code: i32, message, location, backtrace }`
  (three `FfiString`s; size 8 + 12P, 104 B on 64-bit); the receiver frees all three (`FfiError.Free()`). Codes:
  1 error, 2 panic, 3 cancelled, 4 end of stream, 5 aborted. A `CompletionGuard` dropped without completing reports
  aborted (5), not cancelled; .NET maps aborted to a cancellation only when the caller's token was cancelled,
  otherwise to `RustFfiException { Code = Aborted }`.
- **Threads stay inside the Tokio context.** `Runtime::enter` costs about 15 ns per call (a mutex shared by all
  threads plus an `Arc` clone), so `runtime::enter` enters a thread outside any Tokio context (a .NET thread) once and
  never leaves; Tokio worker / blocking threads still enter per call.
- **A process-wide panic hook** (installed on the first exported call, chained to the previous hook) records the
  location and optional backtrace of panics inside shims and keeps them off stderr (`TASKFERRY_PANIC_STDERR=1`
  prints them). A hook the application installs later replaces it.
- **No `FfiStreamItem<T>`.** A stream pull resolves an `FfiOutcome<T>`; end-of-stream is error code 4. Every stream
  is pulled in batches (`taskferry_stream_next_batch`: up to 64 ready items per call, 16 for items that own Rust
  memory); buffered items stay native until `MoveNextAsync` converts them, and an early break frees the rest.
- **Completion callbacks take `*const FfiOutcome<T>`** (type-erased pointer) so a single non-generic
  `[UnmanagedCallersOnly]` method serves every `T` (such methods cannot be generic).
- **C# mirrors `FfiOwnedSlice` / `FfiReadOnlySlice` are non-generic** (their layout does not depend on `T`).
- **`RustMemoryManager<T>` has no finalizer** (CA2015: a `Span<T>` does not keep it alive). Undisposed owners leak;
  opt-in `RustDiagnostics.TrackLeaks` reports them with their creation stack but does not free them.
  Pins are ref-counted, so disposing an owner that an async call still has pinned defers the free.
- **The manifest is not `target/taskferry-bindings.json`.** It is written only by real builds, next to the
  artifact at `<target>/[<triple>/]<profile>/taskferry-bindings.json` (manifest version 6), merged from
  per-crate fragments. Symbols are `tfy_<crate>__<Struct>__<fn>_<sighash8>`.
- **ABI handshake:** `taskferry_abi_version` (ABI 3) is checked when `RustLibrary` loads a library.
- **Callbacks** (not in the spec): a `Callback<A>` parameter lowers to `(state, call, release)`: a `GCHandle` to the
  delegate, a generated `[UnmanagedCallersOnly]` trampoline per argument shape, and a release function Rust calls
  exactly once when the last clone drops. Arguments cross as a pointer to their C form (tuples as `FfiTuple2/3`,
  strings as borrowed UTF-8). Delegate exceptions go to the static `RustCallbacks.UnhandledException`, not to an
  event on `RustLibrary`. `Func<A, R>` (a separate type, so `Callback<A>` is unchanged) lowers the same way with a
  `FuncCallFn` trampoline per argument + return shape: `call(state, args, ret, error) -> u8` writes `R` through
  `ret` (a `u8` for `bool`, an `FfiStringSink` for `String`) and returns 0, or writes `"<type>: <message>"` into the
  `error` sink and returns 1; Rust validates the value (enums) and returns `Result<R, CallbackError>`. While backtrace
  capture is on (B16), Rust sets bit 0 of the `error` sink's `target` and .NET writes the stack trace with a second
  `write` (`CallbackError::stack_trace`); no ABI bump, because a side that predates the bit ignores it or never sets it. `Func`
  exceptions are *not* raised on `RustCallbacks.UnhandledException`. `FfiStringSink` = `{ target, write }` (2P):
  .NET calls Rust's `write(target, utf16, len)` and Rust copies into a `String` it owns. `Option<R>` (manifest 6)
  is written as an `FfiOption<R>` (`FfiOption<byte>` for `bool?`); `Option<String>` is a string sink .NET writes only
  for a non-null `string?`. `Vec<T>` / `Option<Vec<T>>` use an `FfiSliceSink` = `{ target, write }` (2P): .NET pins its
  `ReadOnlyMemory<T>` for `write(target, items, len)` and Rust copies and validates the elements (`copy_valid`,
  misaligned input included) into a `Vec` it owns, so no .NET memory outlives the call; `Vec<String>` is a string sink whose
  `write` appends, called once per `string[]` element. Return wrappers appear in trampoline names as letters
  (`__tfy_fn_3u32OV3u32` = `Func<u32, Option<Vec<u32>>>`), which length-prefixed names never start with. After
  `AppDomain.ProcessExit` releases are skipped and trampolines no longer call delegates (`Func` returns an error).
  `AsyncFunc<A, R>` (C# `Func<.., CancellationToken, ValueTask<R>>`) lowers to `(state, start, release)`:
  `start(state, args, ctx, complete, token)` invokes the delegate; .NET calls Rust's `complete(ctx, write, source)`
  exactly once (inside `start` if the task finished synchronously, else from the thread finishing it), and
  `complete` calls the generated writer `write(source, ret, error) -> u8` exactly once (0 ok, 1 faulted, 2
  cancelled; `ret` as for `Func`). `ctx` is a boxed oneshot sender owned by .NET until `complete`; `token`
  (`FfiCancelToken` = `{ state, release }`, 2P) is filled only for a pending task and owned by Rust, which calls
  `release(state, cancel)` once: uncancelled when the result arrives, cancelled when the `AsyncFuncCall` is
  dropped first (`CancelAsync`). A synchronously finished call recycles its `CancellationTokenSource` per thread
  (B30); a pending one costs a `GCHandle` and an async state machine. After `ProcessExit` `start` completes with
  an error without calling the delegate.
- **Records implement `FfiField`** (validated field by field, so they can hold enums) instead of `FfiPrimitive`;
  by-value records cross as `MaybeUninit<Record>` with the same ABI.
- **Runtime configuration** (not in the spec): `taskferry_core::runtime::configure`, `TASKFERRY_WORKER_THREADS` /
  `TASKFERRY_MAX_BLOCKING_THREADS`, and `RustLibrary.ConfigureRuntime` through the `taskferry_runtime_configure`
  export. A `#[dotnet_export]` function cannot configure its own runtime (every export starts it). See
  `docs/CONFIGURATION.md`.
- **Mutable objects** (not in the spec): `#[dotnet_export(mutable)]` makes the handle
  `Arc::into_raw(Arc<tokio::sync::Mutex<T>>)` instead of `Arc<T>` (`taskferry_core::object`). Every method, `&self`
  included, holds the lock for the whole call; async calls request it in their inline first poll (so in call
  order) and hold it across awaits, blocking ones take it before moving to the blocking pool. Sync calls park
  their thread until it is free (never `blocking_lock`, which panics in the runtime context; a Tokio worker hands its
  tasks and timers over with `block_in_place` first), and fail instead of
  deadlocking when the lock is held further up their own thread's stack (a thread-local list of running holders,
  set during each poll of an async holder and while a cancelled one is dropped). Impl shims reach `&self` through the `FfiReceiver` trait (`Shared`:
  the plain, lock-free path; `Locked`), since the impl's macro cannot see the struct's `mutable`; `&mut self` shims
  require `FfiMutable`, `self: Arc<Self>` and object params / `Arc<T>` returns `FfiObject`, which `mutable`
  structs lack. No manifest or ABI change.
- **Extra projects:** `dotnet/Taskferry.AotSmoke` (the AOT gate needs an executable), `dotnet/Taskferry.Generator.Tests`,
  the facade crate `crates/taskferry`, the edition 2024 fixture `tests/edition2024` and `scripts/check-docs.sh`.
- **`TokenizerEngine` lives in `hf_tokenizer.rs`**, `StressOps` in `stress_ops.rs`; `lib.rs` holds the hand-wired
  export. `TokenizerEngine::encode_async` is `#[taskferry(blocking)]`, so its input is copied, not pinned.
- **`RustCancellationHandle.cs` holds `RustLibrary`** (the class `RustCancellationHandle` no longer exists).

### Supported `#[dotnet_export]` surface

Params: integer/float primitives, `bool`, `&[T]`, `&str`, `String`, `Vec<T>` (T primitive, `bool`, record or enum;
`bool` elements are C# `bool`, one byte, and bytes other than 0 / 1 from .NET are rejected),
`&[&str]` / `Vec<String>` (`ReadOnlySpan<string>`; `string[]` on streams, where `&[&str]` is rejected), `Option<T>`
(T: primitive, `bool`, `String`, `Vec<T>`, record, enum), `Option<&str>` / `Option<&[T]>` (`string?` /
`ReadOnlyMemory<T>?`; T primitive, `bool`, record, enum; a `u8` flag, then the slice, read in place; not on streams),
`#[dotnet_export]` records and enums by value,
`Callback<A>` (`Action<..>`; A: `()`, primitive, `bool`, `String`, record, `Copy` enum, or a 2-/3-tuple of those),
`&T` / `Arc<T>` / `&Self` of a `#[dotnet_export]` struct (the generated class; AddRef'd for the call, a disposed
one throws `ObjectDisposedException`; async shims clone the `Arc` synchronously; `&T` not on streams),
`Option<&T>` / `Option<Arc<T>>` of such a struct (`T?`: one handle argument, null = `None`; `Option<&T>` not on streams),
`&[Arc<T>]` / `Vec<Arc<T>>` / `&[Arc<Self>]` of such a struct (`ReadOnlySpan<T>`; `T[]` on streams, where `&[Arc<T>]` is
rejected; an `FfiReadOnlySlice` of handles, each AddRef'd for the call by `ObjectArrayArg<T>`, a null element throws
`ArgumentNullException` and a disposed one `ObjectDisposedException` before the native call; the shim clones every
`Arc` before it returns, also for sync calls), `Option<Vec<Arc<T>>>` (`T[]?`: a `u8` flag, then the handles),
`Func<A, R>` (`Func<.., R>`; A as for `Callback`, R: `()`, primitive, `bool`, `String`, record, `Copy` enum,
`Option` of those (`T?` / `string?`), `Vec<T>` / `Option<Vec<T>>` of a primitive, record or enum (`ReadOnlyMemory<T>` /
`ReadOnlyMemory<T>?`, copied into Rust during the call), `Vec<String>` (`string[]`)),
`AsyncFunc<A, R>` (`Func<.., CancellationToken, ValueTask<R>>`, `ValueTask` for `()`; A and R as for `Func`; awaited
by Rust, dropping the call cancels the token; BUGS B30),
`Option` of each of these three (a nullable delegate; null = handle 0 = `None`, nothing registered).
Returns:
the same owned types plus `Vec<String>` (`string[]`), `()`, `Self` (sync constructors), a `#[dotnet_export]` struct
`T` / `Arc<T>` / `Self` (also in `Option`; the generated class owns a new strong reference), `Vec<Arc<T>>` (`T[]`;
an owned slice of handles whose drop function releases the ones .NET did not take over; also in `Option`: `T[]?`), each optionally in
`RustResult<_>`; `impl Stream<Item = RustResult<T>>` (also of objects `T` / `Arc<T>` / `Option<Arc<T>>` /
`Vec<Arc<T>>` / `Option<Vec<Arc<T>>>`: the consumer disposes each item; prefetched items not consumed are disposed by the enumerator). Async constructors: an `async fn`
without receiver returning `Self` is `static ValueTask<T> <Name>Async` (`new` → `CreateAsync`). Manifest version 6. Data structs (`#[dotnet_export(data)]`): named-field structs of primitives, `bool`, `String`,
`Option`, `Vec`, `HashMap` / `BTreeMap`, records, enums and other data structs, copied through one byte buffer (format in
`taskferry-core/src/data.rs`, mirrored by `RustData.cs`) to a C# `sealed record`; by value, in `Option`, `&[T]`, `Vec<T>`,
returns and stream items; encoding must not panic (return values are converted outside the panic guard). Records: `#[repr(C)] #[derive(Clone, Copy)]` structs of
primitives/`bool`/records/enums (C# sequential struct, layout checked at load; a `bool` field is a C# `byte` behind
a `bool` property, and bytes other than 0 / 1 from .NET are rejected). Enums: fieldless with explicit
`#[repr(u8..i64)]`; incoming values validated. Methods take `&self`, `self: Arc<Self>` or no receiver, and `&mut self`
on a `#[dotnet_export(mutable)]` struct (sync, async, blocking, stream; `mutable` objects need only `Send` (`Sync` too
for async `&self` methods, whose future holds `&T`), are
locked by every method for the whole call, and cannot be `&T` / `Arc<T>` params, `self: Arc<Self>` receivers or
`Arc<T>` / `Vec<Arc<T>>` returns: return them by value; BUGS B31); module-level
fns bind to `<Library>Functions` (`class = ..`). `#[taskferry(skip)]` omits a method, `#[taskferry(blocking)]` runs
an async fn on the blocking pool. Namespace: `namespace = ..` > `TaskferryNamespace` > PascalCase library. Borrowed
params must use elided lifetimes. Stream methods cannot take borrowed params. Unsupported: `Option` of
`&[&str]` / `&[Arc<T>]` / a slice of data structs, objects by value / in records / callbacks / as by-value slice or `Vec`
elements (TFY008), `&[&T]` (take `&[Arc<T>]`), `&Callback`, `Callback<&str>`, callbacks with more than 3 arguments, `Func` / `AsyncFunc` returning borrowed types,
objects, data structs, `Option<Option<..>>` or `Option<Vec<String>>`, callbacks inside records / returns. Errors: `RustError::with_code` and the `ErrorCode` trait
(`RustError::from_coded`) set `RustFfiException.ErrorCode`. The Tokio runtime is configurable
(`docs/CONFIGURATION.md`).

Open work items and known bugs are tracked in `docs/OPEN_ITEMS.md` and `docs/BUGS.md`.
