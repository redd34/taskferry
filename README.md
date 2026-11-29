# Taskferry

[![CI](https://github.com/redd34/taskferry/actions/workflows/ci.yml/badge.svg)](https://github.com/redd34/taskferry/actions/workflows/ci.yml)

**Call async Rust from C#.** A NativeAOT-compatible Rust/.NET interop bridge that turns Tokio
futures into `Task<T>` and a Rust `Stream` into `IAsyncEnumerable<T>`, with `CancellationToken`
support. Slice inputs (`&[T]`) are pinned rather than copied, and `Vec<T>` results are handed to
.NET as an `IMemoryOwner<T>` over Rust's own buffer.

Annotate Rust with `#[dotnet_export]`; a Roslyn source generator emits the C# bindings at
compile time. No hand-written P/Invoke, no serialization, no runtime reflection.

> **Status:** experimental (0.x). CI runs the full suite, on .NET 8 and .NET 9, on Linux x64 and arm64,
> macOS arm64 and x64, and Windows x64, and builds the sample from the packed NuGet packages.
> See [docs/BUGS.md](docs/BUGS.md) and [docs/OPEN_ITEMS.md](docs/OPEN_ITEMS.md).

## Quick start

Requires Rust 1.85 or newer and the .NET 9 SDK (the libraries also support .NET 8).

```sh
git clone https://github.com/redd34/taskferry && cd taskferry
cargo build --release
dotnet run --project samples/QuickStart
```

```text
EncodeAsync:  [1, 2, 3, 4, 5]
StreamTokens: 1 3
Rust error:   expected ident at line 1 column 2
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

    /// Runs on Tokio. `text` is pinned .NET memory (not copied); the Vec is handed over without a copy.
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

    CS->>RT: EncodeAsync(memory, ct)
    RT->>RT: pin memory, alloc GCHandle, register ct
    RT->>Shim: shim(this, slice, cancel, state, callback)
    Shim->>Shim: clone Arc of the object
    Shim->>Tokio: spawn future
    Shim-->>CS: returns Task immediately
    Tokio->>Tokio: run future (or abort on cancel)
    Tokio->>Tokio: drop future
    Tokio->>RT: callback(state, outcome) exactly once
    RT->>RT: unpin, free GCHandle
    RT-->>CS: Task completes on the thread pool
```

Key guarantees, each with the test that covers it (details in [docs/TESTING.md](docs/TESTING.md)):

- **No copy for slices and vectors:** `&[T]` parameters are pinned .NET memory that Rust reads in place
  (`ZeroCopyMemoryTests.Input_IsPassedWithoutCopy`), and `Vec<T>` returns are Rust's buffer wrapped in a
  `MemoryManager<T>` and freed on `Dispose` (`ZeroCopyMemoryTests.Output_IsTheRustBuffer_AndDisposeFreesIt`).
  `String` and `Vec<T>` *parameters* and `String` *returns* are copied.
- **No use-after-free on early dispose:** every async call holds its own `Arc` of the Rust object
  (`ConcurrencyAndGcTests.MidFlightDispose_500TasksStillComplete`).
- **Exactly one completion callback**, even if the Rust task is dropped
  (`task_bridge::tests::dropped_guard_fires_cancelled_once`, Rust side only; .NET-side coverage is being extended).
- **Panics never cross the boundary:** they become `RustFfiException`
  (`PanicSafetyTests.AsyncPanic_BecomesRustFfiException_AndRuntimeSurvives`, `SyncPanic_BecomesRustFfiException`).
- **Cancellation aborts the Rust future** rather than just abandoning the `Task`
  (`StreamingAndCancelTests.TaskCancellation_AbortsRustFutureImmediately`).
- **Backpressure:** streams are pulled one item per `MoveNextAsync`, and leaving `await foreach` drops the Rust
  stream (`StreamingAndCancelTests.EarlyBreak_DropsRustStreamWithin50ms`; a test that Rust never runs ahead of the
  consumer is being added).

## How it compares

Several tools already bridge Rust and C#, and some already map `async fn` to `Task`. This table
is from each project's own documentation as read on 2026-11-26; corrections are welcome.

| | async → `Task` | Stream → `IAsyncEnumerable` | Cancellation | Owned Rust buffer without a copy | Bindings generated by |
|---|---|---|---|---|---|
| **Taskferry** | Yes | Yes, pull-based (backpressure) | Yes, aborts the Rust future | Yes (`IMemoryOwner<T>`), inputs pinned across the async call | Proc-macro + Roslyn source generator |
| [Interoptopus](https://interoptopus.rs/backends/csharp) | Yes | Not documented | Yes | Borrowed slices | Proc-macro + a Rust test that writes C# |
| [BoltFFI](https://boltffi.dev/docs/streaming) | Yes | Yes, push-based ring buffer (drops when full) | Yes, cooperative | Primitives and primitive structs | Attribute macros + CLI |
| [WeaveFFI](https://github.com/weavefoundry/weaveffi) | Yes | No (sync `IEnumerable<T>`) | Yes, for functions marked cancellable | Input spans; results copied once | Proc-macro or IDL + CLI |
| [uniffi-bindgen-cs](https://github.com/NordSecurity/uniffi-bindgen-cs) | Yes | No | Not from C# to Rust | `&[u8]` arguments, sync calls only | CLI over UDL or library |
| [csbindgen](https://github.com/Cysharp/csbindgen) | No | No | No | Manual (raw pointers) | `build.rs` |

Those projects are more mature, support more types, and several target other languages too.
Choose this one if you specifically need Rust streams with backpressure, zero-copy owned buffers
from async calls, or bindings produced entirely inside the normal `cargo build` + `dotnet build`.

## Supported types

| Rust | C# (sync method) | C# (async / stream method) |
|---|---|---|
| `u8`…`u64`, `i8`…`i64`, `usize`, `isize`, `f32`, `f64` | matching primitive | same |
| `bool` | `bool` | same |
| `&[T]` | `ReadOnlySpan<T>` | `ReadOnlyMemory<T>` (pinned until completion; not allowed on streams) |
| `&str` | `string` | `string` (not allowed on streams) |
| `String`, `Vec<T>` parameters (copied into Rust) | `string`, `ReadOnlySpan<T>` | `string`, `ReadOnlyMemory<T>` |
| `Vec<T>` return (not copied) | `IMemoryOwner<T>` | `Task<IMemoryOwner<T>>` |
| `String` return (copied into a .NET string) | `string` | `Task<string>` |
| `Vec<String>` return (copied) | `string[]` | `Task<string[]>` |
| `Option<T>` (`T`: primitive, `bool`, `String`, `Vec<T>`, record, enum) | `T?` (`int?`, `string?`, `ReadOnlyMemory<T>?` / `IMemoryOwner<T>?`, …) | same |
| `#[repr(C)] #[derive(Clone, Copy)]` record | `struct` with the same layout (by value; in `&[T]` / `Vec<T>`) | same |
| fieldless enum with `#[repr(u8 / i32 / …)]` | `enum` with the same underlying type and values (out-of-range values are an error) | same |
| `RustResult<T>` | throws `RustFfiException` on `Err` | faulted `Task` |
| `Self` / `RustResult<Self>` (no receiver) | static factory (`new` → `Create`) | — |
| `impl Stream<Item = RustResult<T>>` | — | `IAsyncEnumerable<T>` |

Methods take `&self`, `self: Arc<Self>` (e.g. a stream that keeps the object alive) or no
receiver; free `#[dotnet_export] fn`s become static methods of `<Library>Functions` (or
`#[dotnet_export(class = "..")]`). `T` in slices and vectors is a numeric primitive or a record.
`#[taskferry(skip)]` leaves a `pub` method out; `#[taskferry(blocking)]` runs an `async fn` on
Tokio's blocking pool.

## Building and verifying

```sh
./scripts/verify.sh            # everything below; SKIP_AOT=1 skips the NativeAOT step
./scripts/bench.sh             # BenchmarkDotNet suite
```

```mermaid
flowchart LR
    A["cargo build --release<br/>(emits bindings manifest)"] --> B["cargo test"]
    B --> C["dotnet build<br/>(runs the generator)"]
    C --> D["copy cdylib<br/>next to tests"]
    D --> E["dotnet test<br/>net8.0 + net9.0"]
    E --> F["dotnet publish<br/>PublishAot=true<br/>net8.0 + net9.0"]
    F --> G["run AOT smoke binary"]
```

## Test results

Last full run: 2026-11-29, macOS arm64, .NET SDK 9.0.303 with the .NET 8 runtime. Details for every
test are in [docs/TESTING.md](docs/TESTING.md).

| Suite | Tests | Passed | Failed |
|---|---:|---:|---:|
| Rust unit tests (`taskferry-core`) | 3 | 3 | 0 |
| .NET `Taskferry.Tests` on net8.0 | 22 | 22 | 0 |
| .NET `Taskferry.Tests` on net9.0 | 22 | 22 | 0 |
| NativeAOT smoke test (publish + run, net8.0 and net9.0) | 2 | 2 | 0 |

### Benchmarks

An earlier version of this README showed a 1 MB round trip against a baseline that *simulated*
`byte[]` marshalling (copy to native, call, copy back) inside the benchmark rather than calling a
real marshalled P/Invoke, so it overstated the difference. A fair matrix (real marshalled P/Invoke,
pinned spans, sync and async, several buffer sizes) is being added; run it yourself with
`./scripts/bench.sh`.

| Method | Buffer | Mean | Allocated |
|---|---:|---:|---:|
| *Results pending re-run* | | | |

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
| `docs/` | Getting started, packaging, troubleshooting, test report, open work items, known bugs |

## Using it in your own project

- [docs/GETTING_STARTED.md](docs/GETTING_STARTED.md): a new crate and a new .NET app, from `cargo new` to
  `dotnet run`. In short: depend on `taskferry-core` and `taskferry-macros`, build the crate as a `cdylib`,
  add a `PackageReference` to `Taskferry.Runtime` (it brings `Taskferry.Generator`), and set
  `<TaskferryCargoTargetDir>` to the cargo target directory. That one property adds the bindings manifest
  to the build and copies the native library next to your output, including for
  `dotnet publish -p:PublishAot=true`. The generated namespace is the cdylib name in PascalCase.
- [docs/PACKAGING.md](docs/PACKAGING.md): ship your library as a NuGet package with the native library for
  each platform, so its users need no Rust toolchain.
- [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md): build warnings (TASKFERRY001/002/003, TFY001),
  `DllNotFoundException`, stale bindings.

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
