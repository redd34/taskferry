# Taskferry

[![crates.io](https://img.shields.io/crates/v/taskferry.svg)](https://crates.io/crates/taskferry)
[![NuGet](https://img.shields.io/nuget/v/Taskferry.Runtime.svg)](https://www.nuget.org/packages/Taskferry.Runtime)
[![docs.rs](https://img.shields.io/docsrs/taskferry)](https://docs.rs/taskferry)
[![CI](https://github.com/redd34/taskferry/actions/workflows/ci.yml/badge.svg)](https://github.com/redd34/taskferry/actions/workflows/ci.yml)
[![Assurance](https://github.com/redd34/taskferry/actions/workflows/assurance.yml/badge.svg)](https://github.com/redd34/taskferry/actions/workflows/assurance.yml)
[![License](https://img.shields.io/crates/l/taskferry.svg)](#license)

**Async Rust, native in C#.** One attribute in Rust, and your Tokio futures are `ValueTask<T>`, your
`Stream`s are `IAsyncEnumerable<T>`, and your `Vec<T>` lands in .NET as an `IMemoryOwner<T>` over Rust's own
buffer. `CancellationToken` aborts the Rust future. Rust can call back into .NET through `Action<..>` and
`Func<.., R>`, and await .NET async delegates. NativeAOT-ready.

Annotate Rust with `#[dotnet_export]`; a Roslyn source generator emits the C# bindings at
compile time. No hand-written P/Invoke, no serialization, no runtime reflection.

```sh
cargo add taskferry                     # Rust side
dotnet add package Taskferry.Runtime    # .NET side
```

## Why Taskferry

- **Async that costs nanoseconds.** An async call whose future is ready completes in about 130 ns with zero
  allocations, managed or native: over 11x faster than wrapping a P/Invoke in `Task.Run`.
- **Real zero-copy.** A 1 MB buffer round-trips in 29.8 µs with 64 B of managed allocation, 4x faster than a
  marshalled `byte[]` and level with the fastest hand-written pinned-span binding.
- **Streams with backpressure.** `await foreach` pulls from a Rust `Stream` at about 43 ns per item; `break`
  drops the Rust stream immediately.
- **Cancellation that cancels.** A cancelled `CancellationToken` aborts the in-flight Rust future.
- **Panics become exceptions.** A Rust `panic!` surfaces as `RustFfiException` with `file:line:col`, and the
  runtime keeps going.
- **Objects, records, enums, callbacks.** Rust structs become disposable C# classes; `#[repr(C)]` records and
  enums cross by value; delegates cross as `Callback<A>`, `Func<A, R>` and `AsyncFunc<A, R>` (awaited by Rust).
- **Built to be trusted.** 10,000 calls pending through compacting GCs, Miri (Tree and Stacked Borrows),
  AddressSanitizer, 32-bit targets and NativeAOT publish, all in CI.

> **0.1.0 is out.** CI runs the full suite on .NET 8 and .NET 9 across Linux x64 and arm64, macOS arm64 and
> x64, and Windows x64, and builds the sample from the packed NuGet packages. The assurance workflow adds
> Miri, Linux ASan and win-x86.

## Quick start

Requires Rust 1.85 or newer and the .NET 9 SDK (the libraries also support .NET 8).

```sh
git clone https://github.com/redd34/taskferry && cd taskferry
cargo build --release
dotnet run --project samples/QuickStart -f net9.0   # or -f net8.0 with the .NET 8 runtime
```

```text
EncodeAsync:  [1, 2, 3, 4, 5]
StreamTokens: 1 3
Rust error (expected, invalid tokenizer JSON): expected ident at line 1 column 2
```

## Example

Rust:

```rust
use futures::Stream;
use taskferry_core::RustResult;
use taskferry_macros::dotnet_export;

#[dotnet_export]
pub struct TokenizerEngine { /* state owned on the Rust heap */ }

#[dotnet_export]
impl TokenizerEngine {
    pub fn new(vocab_json: &[u8]) -> RustResult<Self> { /* ... */ }

    /// Tokenizing is CPU-bound, so it runs on Tokio's blocking pool (and `text` is copied once).
    /// Without `blocking`, `text` would be pinned .NET memory, not copied. The Vec is handed over without a copy.
    #[taskferry(blocking)]
    pub async fn encode_async(&self, text: &[u8]) -> RustResult<Vec<u32>> { /* ... */ }

    /// Pulled one item at a time by `await foreach`. (`prompt` is copied: owned parameters always are.)
    pub fn stream_tokens(&self, prompt: String) -> impl Stream<Item = RustResult<u32>> { /* ... */ }
}
```

Generated C# API:

```csharp
using var engine = TokenizerEngine.Create(vocabBytes);

using IMemoryOwner<uint> tokens = await engine.EncodeAsync(inputMemory, cancellationToken);
ReadOnlySpan<uint> ids = tokens.Memory.Span;       // Rust's buffer, not a copy

await foreach (uint token in engine.StreamTokens("Hello world", cancellationToken))
    Console.WriteLine(token);                       // breaking out drops the Rust stream
```

## How it works

```mermaid
flowchart LR
    subgraph Rust
        A["#[dotnet_export]<br/>struct + impl"] --> B["taskferry-macros"]
        B --> C["extern C shims<br/>in your cdylib"]
        B --> D["bindings manifest<br/>taskferry-bindings.json"]
        C --> E["taskferry-core<br/>runtime, task + stream bridges"]
    end
    subgraph .NET
        D --> F["Taskferry.Generator<br/>(Roslyn)"]
        F --> G["Generated C# classes"]
        G --> H["Taskferry.Runtime"]
    end
    H <-- "function pointers" --> C
```

An async call, end to end:

```mermaid
sequenceDiagram
    participant CS as C# caller
    participant RT as Taskferry.Runtime
    participant Shim as Rust shim
    participant Tokio as Tokio worker

    CS->>RT: TransformAsync(memory, ct)
    RT->>RT: rent pooled context, pin memory
    RT->>Shim: shim(this, slice, cancel slot, state, callback)
    Shim->>Shim: clone Arc of the object
    Shim->>Shim: poll future once, on the caller's thread
    alt already ready
        Shim->>RT: callback(state, outcome)
        RT-->>CS: ValueTask already completed
    else pending
        Shim->>Tokio: spawn future
        Shim-->>CS: returns pending ValueTask
        Tokio->>Tokio: run future (or abort on cancel)
        Tokio->>Tokio: drop future
        Tokio->>RT: callback(state, outcome) exactly once
        RT->>RT: unpin, return context to pool
        RT-->>CS: continuation runs on the thread pool
    end
```

Key guarantees, each with the test that covers it (details in [docs/TESTING.md](docs/TESTING.md)):

- **No copy for slices and vectors:** `&[T]` parameters are pinned .NET memory that Rust reads in place
  (`ZeroCopyMemoryTests.Input_IsPassedWithoutCopy`), and `Vec<T>` returns are Rust's buffer wrapped in a
  `MemoryManager<T>` and freed on `Dispose` (`ZeroCopyMemoryTests.Output_IsTheRustBuffer_AndDisposeFreesIt`).
  `String` and `Vec<T>` *parameters* and `String` *returns* are copied.
  The exception is misaligned input: 32-bit .NET only guarantees 4-byte alignment for arrays of
  structs Rust aligns to 8 (records holding `f64`/`i64`), and `MemoryMarshal.Cast` over an offset buffer can
  misalign on any platform. Such slices are copied once into an aligned buffer (and validated there) instead
  of being rejected.
- **Pinned input survives compacting GCs:** 10,000 calls are held pending in Rust while at least 25 compacting
  gen-2 collections run; every checksum is verified afterwards
  (`ConcurrencyAndGcTests.GcCompactionTorture_10kCallsPendingAtOnce`).
- **No use-after-free on early dispose:** every async call holds its own `Arc` of the Rust object
  (`ConcurrencyAndGcTests.MidFlightDispose_500PendingCalls_KeepRustStateAlive`).
- **Exactly one completion callback**, even if the Rust task is dropped or cancellation races completion
  (`task_bridge::tests::dropped_guard_fires_aborted_once`, `HotPathTests.CancellationRacingCompletion_10k_NoCrashNoLeak`).
- **Panics never cross the boundary:** they become `RustFfiException` with the panic's `file:line:col`
  (`PanicSafetyTests.AsyncPanic_BecomesRustFfiException_AndRuntimeSurvives`, `SyncPanic_BecomesRustFfiException`,
  `ErrorReportingTests.*Panic_CarriesLocation`).
- **Every callback delegate is released exactly once**, also when the call fails or never starts
  (`CallbackTests.CallsThatFailOrNeverStart_StillReleaseTheCallback`, `callback::tests::clones_share_one_release_and_calls_cross_threads`).
- **Cancellation aborts the Rust future** rather than just abandoning the `Task`
  (`StreamingAndCancelTests.TaskCancellation_AbortsRustFutureImmediately`).
- **Backpressure:** streams are pulled by `MoveNextAsync`, and leaving `await foreach` drops the Rust stream
  (`StreamingAndCancelTests.EarlyBreak_DropsRustStreamWithin50ms`, measured about 0.1 ms). Streams read ahead
  only items that are already ready, up to 64 per native call (16 for strings and vectors)
  ([BUGS.md](docs/BUGS.md), B10).

Where the code runs: an async body is polled once on the calling thread before anything is spawned, so a future
that is already complete returns a completed `ValueTask` without touching Tokio. Everything before the first
pending `.await` therefore runs on the caller's thread, like a C# `async` method before its first `await`. Mark
CPU-heavy methods `#[taskferry(blocking)]` to run them on Tokio's blocking pool ([BUGS.md](docs/BUGS.md), B8, B9).
Returned `ValueTask`s are backed by pooled contexts and must be awaited once.

## How it compares

Taskferry is the one that gives you pull-based Rust streams, owned zero-copy buffers from async calls, and
bindings generated entirely inside the normal `cargo build` + `dotnet build`. This table is from each
project's own documentation as read on 2026-11-26; corrections are welcome.

| | async → `Task` | Stream → `IAsyncEnumerable` | Cancellation | Owned Rust buffer without a copy | Bindings generated by |
|---|---|---|---|---|---|
| **Taskferry** | Yes | Yes, pull-based (backpressure) | Yes, aborts the Rust future | Yes (`IMemoryOwner<T>`), inputs pinned across the async call | Proc-macro + Roslyn source generator |
| [Interoptopus](https://interoptopus.rs/backends/csharp) | Yes | Not documented | Yes | Borrowed slices | Proc-macro + a Rust test that writes C# |
| [BoltFFI](https://boltffi.dev/docs/streaming) | Yes | Yes, push-based ring buffer (drops when full) | Yes, cooperative | Primitives and primitive structs | Attribute macros + CLI |
| [WeaveFFI](https://github.com/weavefoundry/weaveffi) | Yes | No (sync `IEnumerable<T>`) | Yes, for functions marked cancellable | Input spans; results copied once | Proc-macro or IDL + CLI |
| [uniffi-bindgen-cs](https://github.com/NordSecurity/uniffi-bindgen-cs) | Yes | No | Not from C# to Rust | `&[u8]` arguments, sync calls only | CLI over UDL or library |
| [csbindgen](https://github.com/Cysharp/csbindgen) | No | No | No | Manual (raw pointers) | `build.rs` |

Choose Taskferry for Rust streams with backpressure, zero-copy owned buffers from async calls, and a build
with no extra CLI step: `cargo build`, `dotnet build`, done.

## Supported types

| Rust | C# (sync method) | C# (async / stream method) |
|---|---|---|
| `u8`…`u64`, `i8`…`i64`, `usize`, `isize`, `f32`, `f64` | matching primitive | same |
| `bool` | `bool` | same |
| `&[T]` | `ReadOnlySpan<T>` | `ReadOnlyMemory<T>` (pinned until completion; not allowed on streams) |
| `&str` | `string` | `string` (not allowed on streams) |
| `String`, `Vec<T>` parameters (copied into Rust) | `string`, `ReadOnlySpan<T>` | `string`, `ReadOnlyMemory<T>` |
| `&[&str]`, `Vec<String>` parameters (copied into Rust during the call) | `ReadOnlySpan<string>` | `ReadOnlySpan<string>` (async), `string[]` (stream; `&[&str]` not allowed on streams) |
| `Vec<T>` return (not copied) | `IMemoryOwner<T>` | `ValueTask<IMemoryOwner<T>>` |
| `String` return (copied into a .NET string) | `string` | `ValueTask<string>` |
| `Vec<String>` return (copied) | `string[]` | `ValueTask<string[]>` |
| `Option<T>` (`T`: primitive, `bool`, `String`, `Vec<T>`, record, enum) | `T?` (`int?`, `string?`, `ReadOnlyMemory<T>?` / `IMemoryOwner<T>?`, …) | same |
| `#[repr(C)] #[derive(Clone, Copy)]` record | `struct` with the same layout (by value; in `&[T]` / `Vec<T>`) | same |
| fieldless enum with `#[repr(u8 / i32 / …)]` | `enum` with the same underlying type and values (out-of-range values are an error) | same |
| `RustResult<T>` | throws `RustFfiException` on `Err` | faulted `ValueTask` |
| `Self` / `RustResult<Self>` (no receiver) | static factory (`new` → `Create`) | `async fn` → `static ValueTask<T>` (`new` → `CreateAsync`, `open` → `OpenAsync`) |
| `#[dotnet_export]` struct `T` / `Arc<T>` return (also in `Option` / `RustResult`) | the generated class (the caller disposes it) | `ValueTask<T>` |
| `Vec<Arc<T>>` return (`T` a `#[dotnet_export]` struct; also in `Option`: `T[]?`) | `T[]` (the caller disposes each element) | `ValueTask<T[]>` |
| `&T` / `Arc<T>` parameter (`T` a `#[dotnet_export]` struct) | the generated class (disposed → `ObjectDisposedException`) | same; async calls take their own reference, so the argument may be disposed mid-flight (`&T` not allowed on streams) |
| `Option<&T>` / `Option<Arc<T>>` parameter | `T?` (`null` → `None`; disposed → `ObjectDisposedException`) | same (`Option<&T>` not allowed on streams) |
| `&[Arc<T>]` / `Vec<Arc<T>>` parameter | `ReadOnlySpan<T>` (a null element → `ArgumentNullException`, a disposed one → `ObjectDisposedException`) | same; `T[]` on streams (`&[Arc<T>]` not allowed on streams). Rust takes its own reference to each object before the call returns |
| `Option<Vec<Arc<T>>>` parameter | `T[]?` (`null` → `None`, empty → `Some(vec![])`) | same |
| `impl Stream<Item = RustResult<T>>` | — | `IAsyncEnumerable<T>`; `T` may be an exported object (`T` / `Arc<T>`, also in `Option` / `Vec<Arc<T>>`): the consumer disposes each item, items prefetched but not consumed are released on break / dispose / cancellation |
| `Callback<A>` parameter | `Action<..>` (`Action` for `Callback<()>`) | same |
| `Func<A, R>` parameter | `Func<.., R>` (`Func<R>` for `A = ()`, `Action<..>` for `R = ()`) | same |
| `AsyncFunc<A, R>` parameter | `Func<.., CancellationToken, ValueTask<R>>` (`ValueTask` for `R = ()`) | same |

Methods take `&self`, `self: Arc<Self>` (e.g. a stream that keeps the object alive) or no
receiver; `&mut self` needs `#[dotnet_export(mutable)]` on the struct, which keeps the object behind a lock that
every exported method holds for its whole call (async ones across their awaits; such objects cannot be `&T` /
`Arc<T>` parameters or `Arc<T>` returns); free `#[dotnet_export] fn`s become static methods of `<Library>Functions` (or
`#[dotnet_export(class = "..")]`). `T` in slices and vectors is a numeric primitive, `bool`, a record or a
`#[dotnet_export]` enum (enum and `bool` values coming from .NET are validated); records may contain enum fields.
`#[taskferry(skip)]` leaves a `pub` method out; `#[taskferry(blocking)]` runs an `async fn` on
Tokio's blocking pool. Borrowed parameters must use elided lifetimes (`&[u8]`, not `&'static [u8]`); stream
methods cannot take borrowed parameters. Exported objects cannot be record fields, by-value slice / `Vec` elements
(take `&[Arc<T>]` / `Vec<Arc<T>>`) or callback arguments (TFY008). Not supported yet: `Option` of borrowed types
other than objects, `&[&T]`,
overloads (TFY002), `Func` / `AsyncFunc` returning objects,
`Option<Vec<String>>` or nested `Option`s, and callbacks inside records, `Option` or return types.

## Callbacks

```rust
use taskferry_core::{Callback, RustResult};

#[dotnet_export]
impl Ops {
    /// Calls `cb` with every value in 0..total from `workers` Tokio tasks.
    pub async fn fan_out_async(&self, cb: Callback<u32>, total: u32, workers: u32) -> RustResult<u32> { /* cb.call(i) */ }
}
```

```csharp
uint total = await ops.FanOutAsync(v => Interlocked.Increment(ref seen), 10_000, 8);
```

`A` is `()`, a primitive, `bool`, `String`, a `#[dotnet_export]` record or `Copy` enum, or a 2- or 3-tuple of
those. A `String` argument is lent to .NET as UTF-8 for the duration of the call. Rust may store, clone and call
a `Callback` from any thread; the .NET delegate is released when the last clone is dropped.

- A callback runs synchronously on the Rust thread that calls it: a Tokio worker, a blocking-pool thread, or
  the .NET caller's thread for a call made during a synchronous method. The delegate must be thread-safe and
  quick; a slow one stalls that Tokio worker ([BUGS.md](docs/BUGS.md), B15).
- An exception thrown by the delegate does not reach Rust. It is raised on the static event
  `RustCallbacks.UnhandledException` (written to stderr if nothing is subscribed), and Rust continues.
- `RustCallbacks.LiveCallbacks` counts the delegates Rust currently holds.

### Callbacks that return a value: `Func<A, R>`

```rust
use taskferry_core::{Func, RustResult};

#[dotnet_export]
impl Ops {
    /// `f(0) + .. + f(n - 1)`; `?` turns a delegate exception into this method's error.
    pub fn sum_mapped(&self, n: u32, f: Func<u32, i32>) -> RustResult<i64> {
        (0..n).try_fold(0i64, |sum, i| Ok(sum + i64::from(f.call(i)?)))
    }
}
```

```csharp
long sum = ops.SumMapped(10, i => (int)i * 2);
```

`R` is `()`, a primitive, `bool`, `String`, or a `#[dotnet_export]` record or `Copy` enum, an `Option` of one of
those (C# `T?` / `string?`), `Vec<T>` / `Option<Vec<T>>` of a primitive, record or enum (C# `ReadOnlyMemory<T>` /
`ReadOnlyMemory<T>?`, so an array, a slice of one or pooled memory all work), or `Vec<String>` (`string[]`);
arguments, threads, cloning and release are as for `Callback<A>`. `call` returns `Result<R, CallbackError>`:

- If the delegate throws, Rust gets `Err` with `kind: Exception` and the message `"<exception type>: <message>"`.
  The exception is *not* raised on `RustCallbacks.UnhandledException` (Rust handles it).
- An enum value with no Rust variant (also inside a record) is `Err` with `kind: InvalidReturn`. A `null`
  string is reported as an exception.
- A returned `string` is copied into a Rust `String` during the call (lone surrogates become U+FFFD); no buffer
  crosses allocators. Returned memory is likewise copied into a Rust `Vec` during the call (enum elements
  validated), so the delegate may reuse it afterwards. A `null` `string[]` (or element) is an exception.

### Async callbacks: `AsyncFunc<A, R>`

```rust
use taskferry_core::{AsyncFunc, RustResult};

#[dotnet_export]
impl Ops {
    /// Awaits a .NET async delegate; dropping the call (cancellation) cancels the delegate's token.
    pub async fn lookup_async(&self, key: String, fetch: AsyncFunc<String, Option<String>>) -> RustResult<String> {
        Ok(fetch.call(key).await?.unwrap_or_default())
    }
}
```

```csharp
string value = await ops.LookupAsync("k", async (key, ct) => await cache.GetAsync(key, ct), cancellationToken);
```

Arguments and `R` are as for `Func<A, R>`; the delegate also gets a `CancellationToken` and returns a `ValueTask<R>`
(`ValueTask` for `R = ()`). `call` invokes the delegate at once (its synchronous part runs on the calling Rust
thread, as for any callback) and returns a future (`AsyncFuncCall<R>`, `Send + 'static`) of
`Result<R, CallbackError>`:

- The task may finish on any .NET thread; that thread only hands the result to Rust and wakes the awaiting task.
  A delegate that finished synchronously completes the call without allocating on the .NET side.
- An exception (thrown synchronously or by the task) is `Err` with `kind: Exception`; a cancelled task (any
  `OperationCanceledException`) is `kind: Cancelled`; invalid values are `InvalidReturn`, as for `Func`.
- Dropping the future before it resolves (the exported call was cancelled, the stream was dropped, a `select!`
  lost) cancels the delegate's `CancellationToken`; its late result is discarded.
- Don't keep the token after the task finishes: the token of a call that finished synchronously is reused
  ([BUGS.md](docs/BUGS.md), B30).
- `RustCallbacks.PendingAsyncCalls` and `RustCallbacks.LiveCancellationSources` count calls in flight.

## Errors and panics

A method that returns `RustResult<T>` throws `RustFfiException` on `Err`. A plain `?` works for any error that
implements `Display` (`ErrorCode` 0). To give .NET a code to switch on:

```rust
return Err(RustError::with_code(404, "not found"));
// or: impl ErrorCode for MyError { fn error_code(&self) -> i32 { .. } }, then
lookup(key).map_err(RustError::from_coded)?;
```

How outcomes reach .NET:

| Rust | .NET |
|---|---|
| `Err(e)` | `RustFfiException { Code = Error, ErrorCode }` |
| `panic!` | `RustFfiException { Code = Panic, RustLocation, RustBacktrace }`; the process keeps running |
| future dropped by cancellation | `OperationCanceledException` / `TaskCanceledException` |
| task dropped without completing, nobody cancelled (abort, runtime shutdown) | `RustFfiException { Code = Aborted, IsAborted = true }` |

`RustLocation` is the panic's `file:line:col`. `RustBacktrace` is set only when capture is on:
`RUST_BACKTRACE` / `RUST_LIB_BACKTRACE`, overridden by `TASKFERRY_BACKTRACE` (`0` disables), overridden by
`NativeMethods.Library.SetBacktraceCapture(bool)` (or `taskferry_core::panic::set_backtrace_capture`).
`ToString()` appends both. Caught panics are not printed to stderr; `TASKFERRY_PANIC_STDERR=1` prints them as
well. The environment variables must be set before the process starts: .NET's
`Environment.SetEnvironmentVariable` does not reach the native environment on Linux and macOS.

## Configuration and diagnostics

The Tokio runtime can be sized before the first call, from .NET with
`NativeMethods.Library.ConfigureRuntime(new RustRuntimeOptions { WorkerThreads = 4 })`, from Rust with
`taskferry_core::runtime::configure(|builder| ..)`, or with `TASKFERRY_WORKER_THREADS` /
`TASKFERRY_MAX_BLOCKING_THREADS`. `RustDiagnostics` reports live handles, buffers and cancel cells, the call
context pool (`PoolStats`, sized by `RustTaskBridge.MaxPooledContexts` or `TASKFERRY_MAX_POOLED_CONTEXTS`), and,
when `TrackLeaks` (or `TASKFERRY_TRACK_LEAKS=1`) is on, raises `LeakDetected` with the creation stack trace of
every `IMemoryOwner<T>` that was garbage collected without `Dispose`. Details:
[docs/CONFIGURATION.md](docs/CONFIGURATION.md).

## Building and verifying

```sh
./scripts/verify.sh            # everything below; SKIP_AOT=1 skips the NativeAOT step
./scripts/bench.sh             # BenchmarkDotNet suite
```

Deeper checks, run in CI by `.github/workflows/assurance.yml` and locally by `./scripts/miri.sh` and
`./scripts/asan.sh`: Miri over `taskferry-core`'s tests (also as 32-bit targets), the .NET suite against an
AddressSanitizer build of the example library, and a win-x86 job. See [docs/ASSURANCE.md](docs/ASSURANCE.md).

```mermaid
flowchart LR
    A["cargo build --release<br/>(emits bindings manifest)"] --> B["cargo test<br/>(unit + trybuild)"]
    B --> C["dotnet build<br/>(runs the generator)"]
    C --> D["copy cdylib<br/>next to tests"]
    D --> E["dotnet test<br/>runtime net8.0 + net9.0,<br/>generator tests"]
    E --> F["dotnet publish<br/>PublishAot=true<br/>net8.0 + net9.0"]
    F --> G["run AOT smoke binary"]
```

## Test results

Last full run: 2026-12-18, macOS arm64, rustc 1.100.0, .NET SDK 9.0.303 with the .NET 8 runtime. Details for
every test are in [docs/TESTING.md](docs/TESTING.md).

| Suite | Tests | Passed | Failed |
|---|---:|---:|---:|
| Rust unit tests (core 66, macros 12, example 11; 1 is a child-process helper, ignored) | 89 | 88 | 0 |
| Rust integration tests (`taskferry-core/tests`, runtime configuration) | 3 | 3 | 0 |
| Macro `trybuild` harness (53 compile-fail + 9 run-pass cases) | 1 | 1 | 0 |
| .NET `Taskferry.Tests` on net8.0 | 168 | 168 | 0 |
| .NET `Taskferry.Tests` on net9.0 | 168 | 168 | 0 |
| .NET `Taskferry.Generator.Tests` | 73 | 73 | 0 |
| Quick-start sample (net8.0 and net9.0) | 2 | 2 | 0 |
| NativeAOT smoke test (publish + run, net8.0 and net9.0) | 2 | 2 | 0 |

Locally on macOS arm64: `./scripts/miri.sh` (all passes, 2026-12-18) and, on 2026-12-11, `./scripts/asan.sh`
(`Taskferry.Tests` 129/129 under AddressSanitizer). All of these, plus the win-x86 job, run in CI (`.github/workflows/assurance.yml`).

### Benchmarks

Run on 2026-12-11 with `./scripts/bench.sh` (BenchmarkDotNet 0.14.0 default job, in-process; `HotPathBenchmarks`
uses a short job), Apple M1 Pro (8 cores), macOS 15.7.4, .NET 9.0.7 (SDK 9.0.303), Rust 1.100.0 release build,
branch `wave4`, ABI 3. The machine was not idle (load average 4–11 from other applications), so treat small
differences as noise; the 64 B `Taskferry_Async` row was re-run after a warm-up outlier.
"Native Allocated" is what the Rust library allocated per operation (its counting allocator).
Full tables, including `HotPathBenchmarks`, are in [docs/TESTING.md](docs/TESTING.md#benchmarks).

Baselines are hand-written `[LibraryImport]` calls to plain `extern "C"` functions in the same library:
`RawLibraryImport_Sync` (a no-op), `TaskRun_RawLibraryImport` (the same no-op inside `Task.Run`, the usual way to make
a blocking native call awaitable), `PinnedSpanIn_CallerSpanOut` (input pinned, output written into a caller-provided
span: no copies, no allocation; the fastest shape a hand-written binding can have) and
`MarshalledByteArray_Copying` (a real marshalled `byte[]` parameter; the native result is copied into a new
`byte[]`).

| Method | Mean | Managed allocated | Native allocated |
|---|---:|---:|---:|
| `RawLibraryImport_Sync` (baseline) | 3.98 ns | 0 B | 0 B |
| `Taskferry_Sync` (no-op) | 22.6 ns | 0 B | 0 B |
| `TaskRun_RawLibraryImport` | 1,462 ns | 64 B | 0 B |
| `Taskferry_Async` (no-op, completes inline) | 127.4 ns | 0 B | 0 B |
| `Taskferry_Async_WithToken` (cancellable token) | 218.2 ns | 0 B | 48 B |

| Size | `PinnedSpanIn_CallerSpanOut` (baseline) | `MarshalledByteArray_Copying` | `Taskferry_Sync` | `Taskferry_Async` (pending, Tokio hop) |
|---:|---:|---:|---:|---:|
| 64 B | 7.44 ns | 52.1 ns (88 B) | 79.3 ns (64 B) | 17.1 µs (185 B) |
| 4 KB | 96.7 ns | 457 ns (4,120 B) | 183 ns (64 B) | 15.8 µs (185 B) |
| 64 KB | 1,254 ns | 5,461 ns (65,560 B) | 1,261 ns (64 B) | 16.6 µs (187 B) |
| 1 MB | 27.8 µs | 125.3 µs (1,049,023 B) | 29.8 µs (64 B) | 45.9 µs (242 B) |

Values in parentheses are managed bytes allocated per call. Every taskferry row also allocates the output buffer
in Rust (`Size` bytes; the async rows about 1.1 KB more for the pending task, its pinned input and the Tokio task
cell); the copying baseline's output buffer is managed. The output is XOR of the input. `transform_async` does
`tokio::task::yield_now().await` before the work, so it is always genuinely pending: these rows include the Tokio
wake-up and the .NET thread-pool hop, which an async call whose future is already ready avoids (see the no-op row
above).

Hot paths (`HotPathBenchmarks`, no managed allocation unless noted):

| Benchmark | Mean |
|---|---:|
| `SyncNoop` / `SyncStr` (32-byte `&str`) | 22.6 / 38.0 ns |
| `AsyncNoop` / `AsyncStr` (complete inline) | 129.6 / 158.4 ns |
| `AsyncNoopWithToken` | 237.2 ns |
| `AsyncNoopPipelined` (1,000 calls in flight) | 157.4 ns |
| Stream of ready `u32` items, per item | 42.5 ns |
| Stream of ready `String` / 16-byte `Vec<u8>` / `Option<String>` items, per item | 144.8 / 103.6 / 119.3 ns (32 / 64 / 21 B: the item itself) |

How to read this: the synchronous bridge costs about 19 ns over a raw P/Invoke for a no-op. An async call whose
Rust future is already complete costs about 130 ns and allocates nothing, managed or native, because it is polled
inline and never reaches Tokio. An async call that is genuinely pending costs about 15–18 µs, almost all of it the
Tokio wake-up and the .NET thread-pool hop; that is the case to plan for with real async work. For large buffers the synchronous zero-copy path is close to the hand-written pinned-span
baseline (29.8 vs 27.8 µs at 1 MB), and both are well ahead of a marshalled `byte[]` that copies its result
(125.3 µs and a 1 MB managed allocation).

Run it yourself with `./scripts/bench.sh`.

### Tokenizer showcase

The Hugging Face `tokenizers` crate, called from C# through taskferry, on a real corpus: with 8 or more
concurrent callers it delivers about 2x the total throughput of Microsoft.ML.Tokenizers on gpt2. Full
results and the method are in [docs/SHOWCASE.md](docs/SHOWCASE.md); run it with `./scripts/showcase.sh`.

## Repository layout

| Path | Contents |
|---|---|
| `crates/taskferry` | Facade re-exporting `taskferry-core` and `#[dotnet_export]` |
| `crates/taskferry-core` | C-ABI types, global Tokio runtime, task and stream bridges, panic containment |
| `crates/taskferry-macros` | `#[dotnet_export]`: shim generation and the bindings manifest |
| `crates/taskferry-example` | Reference cdylib: stress operations and a Hugging Face `tokenizers` wrapper |
| `dotnet/Taskferry.Runtime` | Safe handles, `RustMemoryManager<T>`, task bridge, async enumerator |
| `dotnet/Taskferry.Generator` | Roslyn incremental generator that reads the manifest |
| `dotnet/Taskferry.Tests` | xUnit tests and BenchmarkDotNet benchmarks |
| `dotnet/Taskferry.AotSmoke` | Console app published with NativeAOT by `verify.sh` |
| `samples/QuickStart` | Minimal console app calling the Rust tokenizer |
| `samples/TokenizerShowcase` | taskferry + HF `tokenizers` vs Microsoft.ML.Tokenizers on a real corpus ([docs/SHOWCASE.md](docs/SHOWCASE.md), `scripts/showcase.sh`) |
| `docs/` | Getting started, packaging, configuration, troubleshooting, test report, assurance, showcase, open work items, known bugs |

## Using it in your own project

- [docs/GETTING_STARTED.md](docs/GETTING_STARTED.md): a new crate and a new .NET app, from `cargo new` to
  `dotnet run`. In short: depend on `taskferry` (or `taskferry-core` and `taskferry-macros`), build the crate as a `cdylib`,
  add a `PackageReference` to `Taskferry.Runtime` (it brings `Taskferry.Generator`), and set
  `<TaskferryCargoTargetDir>` to the cargo target directory. That one property adds the bindings manifest
  to the build and copies the native library next to your output, including for
  `dotnet publish -p:PublishAot=true`. The generated namespace is the cdylib name in PascalCase.
- [docs/PACKAGING.md](docs/PACKAGING.md): ship your library as a NuGet package with the native library for
  each platform, so its users need no Rust toolchain.
- [docs/CONFIGURATION.md](docs/CONFIGURATION.md): Tokio runtime settings, the call context pool, diagnostics
  and leak tracking.
- [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md): build warnings (TASKFERRY001/002/003, TFY001–TFY007),
  `DllNotFoundException`, `EntryPointNotFoundException`, ABI mismatches, stale bindings.

Versions: the crates and the NuGet packages share one version number; use the same version of each.
Changes are listed in [CHANGELOG.md](CHANGELOG.md). [`samples/QuickStart`](samples/QuickStart) is a working
template (it uses project references inside this repository; `-p:TaskferryUsePackages=true` switches it to
the packages).

The generated namespace is the cdylib name in PascalCase; set `<TaskferryNamespace>` (or
`#[dotnet_export(namespace = "..")]` per item) to change it, e.g. when a type is named like its crate
(`tokenizer::Tokenizer`, reported as warning TFY005).

## Contributing and security

See [CONTRIBUTING.md](CONTRIBUTING.md) (building, tests, benchmarks, releasing) and
[SECURITY.md](SECURITY.md) (report vulnerabilities privately).

## License

This is an independent project and is not affiliated with or endorsed by the Tokio project or Microsoft.

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.
