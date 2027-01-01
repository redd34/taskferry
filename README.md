# Taskferry

[![crates.io](https://img.shields.io/crates/v/taskferry.svg)](https://crates.io/crates/taskferry)
[![NuGet](https://img.shields.io/nuget/v/Taskferry.Runtime.svg)](https://www.nuget.org/packages/Taskferry.Runtime)
[![docs.rs](https://img.shields.io/docsrs/taskferry)](https://docs.rs/taskferry)
[![CI](https://github.com/redd34/taskferry/actions/workflows/ci.yml/badge.svg)](https://github.com/redd34/taskferry/actions/workflows/ci.yml)
[![Assurance](https://github.com/redd34/taskferry/actions/workflows/assurance.yml/badge.svg)](https://github.com/redd34/taskferry/actions/workflows/assurance.yml)
[![License](https://img.shields.io/crates/l/taskferry.svg)](#license)

**Call async Rust from C#.** Put `#[dotnet_export]` on your Rust code and `dotnet build` gives you a C# API:
a Tokio `async fn` is a `ValueTask<T>`, a `Stream` is an `IAsyncEnumerable<T>`, and a `Vec<T>` arrives as an
`IMemoryOwner<T>` over Rust's own buffer.

- **One build.** `dotnet build` runs cargo and generates the C# with a source generator. No CLI step, no
  hand-written P/Invoke, no reflection; NativeAOT works.
- **Async that behaves like .NET.** A `CancellationToken` drops the Rust future, `await foreach` applies
  backpressure, `break` drops the stream, and a Rust `panic!` is an exception with `file:line:col`.
- **No copies for bulk data.** Slices are read in place and vectors are handed over. For everything else, structs with
  strings, lists and maps are copied into C# records.
- **Ships as a normal NuGet package.** The library template's workflow builds the native library for Linux (glibc and
  musl), macOS and Windows in GitHub Actions; your users do not need Rust. What this project itself tests is under
  [Supported platforms](#supported-platforms).

## Quick start

You need [Rust](https://rustup.rs) 1.85 or newer and the .NET 8 SDK or newer. The templates target `net10.0` by
default: on an older SDK pass `--Framework net8.0` or `--Framework net9.0` to `dotnet new`.

```sh
dotnet new install Taskferry.Templates
dotnet new taskferry -n Hello
cd Hello
dotnet run
```

This creates a console app with a Rust crate in `native/`. The first `dotnet run` compiles the Rust dependencies and
can print nothing for about a minute. Edit `native/src/lib.rs`, run again, and the C# API has
changed with it. To start a NuGet package instead, use `dotnet new taskferry-lib -n MyLibrary`.

For an existing project, two lines in the `.csproj` are enough:

```xml
<TaskferryCrate>../my-engine</TaskferryCrate>                           <!-- your cdylib crate -->
<PackageReference Include="Taskferry.Runtime" Version="0.2.0" />
```

[Getting started](docs/GETTING_STARTED.md) goes through it step by step.

## Example

Rust:

<!-- docs-check: my-engine/src/lib.rs -->
```rust
use futures::{stream, Stream};
use taskferry::{dotnet_export, RustResult};

#[dotnet_export]
pub struct Scaler {
    factor: u32,
}

#[dotnet_export]
impl Scaler {
    /// Becomes the static factory `Scaler.Create(uint factor)`.
    pub fn new(factor: u32) -> Self {
        Scaler { factor }
    }

    /// Becomes `ValueTask<IMemoryOwner<uint>> ScaleAsync(ReadOnlyMemory<uint> input, CancellationToken cancellationToken = default)`.
    /// `input` is pinned .NET memory (not copied); the returned Vec is handed over without a copy.
    /// This body never awaits, so it completes inline on the calling thread; a body that awaits pending work
    /// continues on Tokio, and a CPU-heavy one should be marked `#[taskferry(blocking)]`.
    pub async fn scale_async(&self, input: &[u32]) -> RustResult<Vec<u32>> {
        Ok(input.iter().map(|x| x * self.factor).collect())
    }

    /// Becomes `IAsyncEnumerable<uint> Multiples(uint count, CancellationToken cancellationToken = default)`.
    pub fn multiples(&self, count: u32) -> impl Stream<Item = RustResult<u32>> {
        let factor = self.factor;
        stream::iter((1..=count).map(move |i| Ok(i * factor)))
    }

    /// Becomes `string Describe()`. The string is copied into a .NET string.
    pub fn describe(&self) -> String {
        format!("multiplies by {}", self.factor)
    }
}
```

C# (`Program.cs`), calling the generated `Scaler` class:

<!-- docs-check: MyApp/Program.cs -->
```csharp
using System.Buffers;
using MyEngine;   // the cdylib name, in PascalCase

using var scaler = Scaler.Create(3);
Console.WriteLine(scaler.Describe());

uint[] input = [1, 2, 3];
using (IMemoryOwner<uint> result = await scaler.ScaleAsync(input))
{
    Console.WriteLine(string.Join(", ", result.Memory.ToArray()));   // 3, 6, 9
}

await foreach (uint m in scaler.Multiples(3))
    Console.WriteLine(m);
```

The code above is built and run in CI. [Reference](docs/REFERENCE.md) lists every supported type, including objects,
records, [structs with strings and lists](docs/REFERENCE.md#data-structs), callbacks (Rust can also
[await a C# `async` delegate](docs/REFERENCE.md#async-callbacks-asyncfunca-r)) and typed errors.

## A real example: rewriting HTML as it streams

[`samples/HtmlRewriter`](samples/HtmlRewriter/README.md) puts Cloudflare's
[`lol_html`](https://github.com/cloudflare/lol-html) behind a small C# API, with 176 lines of Rust and no hand-written
interop. It includes an ASP.NET Core demo.

```csharp
using var rules = HtmlRules.Create();
rules.SetAttribute("img", "loading", "lazy");
rules.RewriteAttribute("a[href]", "href", href => "https://proxy.example" + href);
await rules.RewriteAsync(source, destination, cancellationToken);   // Stream to Stream
```

The same change to a 1.8 MB page, on one thread of an Apple M4 Max with .NET 10:

| Set two attributes | ms | Managed memory | Peak process memory |
|---|---:|---:|---:|
| `lol_html` through Taskferry | 4.9 | 7 KB | 43 MB |
| AngleSharp 1.11.3 | 42 | 16 MB | 139 MB |
| HtmlAgilityPack 1.13.2 | 66 | 46 MB | 158 MB |

This compares a streaming rewriter with two DOM libraries. If you need to query or restructure a document, you need the
DOM. The gap also shrinks on small input: on a 101-byte document it is 1.2 to 2.8 times faster, and with a C# delegate per
link on a 181 KB page 2.6 times faster than AngleSharp. [All results](samples/HtmlRewriter/README.md#benchmark).

## How it compares

From each project's own documentation, as read on 2026-11-26. Corrections are welcome.

| | async → `Task` | Stream → `IAsyncEnumerable` | Cancellation | Owned Rust buffer without a copy | Bindings generated by |
|---|---|---|---|---|---|
| **Taskferry** | Yes | Yes, pull-based (backpressure) | Yes, aborts the Rust future | Yes (`IMemoryOwner<T>`), inputs pinned across the async call | Proc-macro + Roslyn source generator |
| [Interoptopus](https://interoptopus.rs/backends/csharp) | Yes | Not documented | Yes | Borrowed slices | Proc-macro + a Rust test that writes C# |
| [BoltFFI](https://boltffi.dev/docs/streaming) | Yes | Yes, push-based ring buffer (drops when full) | Yes, cooperative | Primitives and primitive structs | Attribute macros + CLI |
| [WeaveFFI](https://github.com/weavefoundry/weaveffi) | Yes | No (sync `IEnumerable<T>`) | Yes, for functions marked cancellable | Input spans; results copied once | Proc-macro or IDL + CLI |
| [uniffi-bindgen-cs](https://github.com/NordSecurity/uniffi-bindgen-cs) | Yes | No | Not from C# to Rust | `&[u8]` arguments, sync calls only | CLI over UDL or library |
| [csbindgen](https://github.com/Cysharp/csbindgen) | No | No | No | Manual (raw pointers) | `build.rs` |

Choose something else if you need .NET Framework or `netstandard2.0` (Taskferry needs .NET 8), bindings for more
languages than C# (UniFFI), or only synchronous calls to a C API (csbindgen is simpler).

## Performance

BenchmarkDotNet, Apple M1 Pro, .NET 9, Taskferry 0.1.0. The machine was not idle, so treat small differences as noise.

| Call | Mean | Managed allocation |
|---|---:|---:|
| Hand-written P/Invoke, no-op | 4.0 ns | 0 B |
| Taskferry, sync no-op | 22.6 ns | 0 B |
| Taskferry, async, already complete | 127 ns | 0 B |
| The same P/Invoke inside `Task.Run` | 1,462 ns | 64 B |
| Taskferry, async, waits on Tokio (64 B buffer) | 17.1 µs | 185 B |
| 1 MB in and out, Taskferry sync | 29.8 µs | 64 B |
| 1 MB in and out, hand-written pinned spans | 27.8 µs | 0 B |
| 1 MB in and out, marshalled `byte[]` | 125 µs | 1 MB |
| Stream item (`u32`, ready) | 43 ns | 0 B |

A call that really waits pays about 15 µs for the Tokio wake-up and the thread-pool hop, so export work that is worth
that: a query, a request, a batch, not a single addition. Methods, baselines and full tables are in
[TESTING.md](docs/TESTING.md#benchmarks); run them with `./scripts/bench.sh`.

## Status

Experimental (0.x): minor versions may break the API, and there are few users so far. What stands behind it:

- The test suite runs on .NET 8, 9, 10 and 11, on Linux (x64, arm64), macOS (arm64, x64) and Windows (x64), including a
  NativeAOT publish ([Supported platforms](#supported-platforms)). It holds 10,000 calls pending through compacting garbage collections, races cancellation against
  completion, and disposes objects mid-call.
- The core runs under Miri and AddressSanitizer, and on 32-bit targets ([ASSURANCE.md](docs/ASSURANCE.md)).
- Known problems are listed in [BUGS.md](docs/BUGS.md).

## Supported platforms

`Taskferry.Runtime` targets `net8.0`, `net9.0` and `net10.0` (.NET 11 uses the `net10.0` build); the crates need Rust
1.85. By how much this repository's CI tests each platform:

| Tier | Platforms (.NET RID) | What runs |
|---|---|---|
| Tested on every pull request and push to `main` | `linux-x64` (glibc), `linux-arm64` (glibc), `osx-arm64`, `osx-x64`, `win-x64` | The Rust and .NET test suites and a NativeAOT publish, on .NET 8, 9, 10 and 11. On `linux-x64`, `osx-arm64` and `win-x64` also the packed NuGet packages and the templates |
| Tested by the [assurance workflow](.github/workflows/assurance.yml) (pull requests and weekly) | `win-x86` | The Rust and .NET test suites on .NET 8 to 11, and a NativeAOT publish on .NET 9 to 11 |
| Not tested in CI | `linux-musl-x64`, `linux-musl-arm64` (Alpine), `win-arm64` | Nothing. `TaskferryPackRids` maps these to cargo targets ([PACKAGING.md](docs/PACKAGING.md)) and the library template's workflow builds the two musl ones, but no build for them runs in this repository's CI |

Please report what you find on the last tier. .NET Framework and `netstandard2.0` are not supported.

## Versioning and compatibility

The three crates and the three NuGet packages share one version number. Use the same version of each.

- **Patch releases** (0.2.x) do not change the ABI version (now 3), the bindings manifest version (now 6) or how
  symbols are named. So `taskferry` 0.2.x and `Taskferry.Runtime` / `Taskferry.Generator` 0.2.y work together, and an
  update of only one side is safe. This is a promise from 0.2.0 on; CI does not test mixed versions yet
  ([OPEN_ITEMS.md](docs/OPEN_ITEMS.md)).
- **Minor releases** (0.x) may change any of them, and the API. Update the crates and the packages together.

A mismatch is reported, never called into:

- Another manifest version is the build error `TFY001` ("manifest version 5 is not supported (expected 6)").
- Another ABI version throws when the library is first used: a `TypeInitializationException` around "Taskferry ABI
  mismatch: the native library has ABI version 2, but Taskferry.Runtime expects ABI version 3".
- A function whose signature differs from the bindings has another symbol name, so the call throws
  `EntryPointNotFoundException`.

[TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md) covers each of these.

## Documentation

| | |
|---|---|
| [Getting started](docs/GETTING_STARTED.md) | A crate and an app from scratch, build properties, your responsibilities |
| [Reference](docs/REFERENCE.md) | Types, data structs, callbacks, errors, Arrow, how it works |
| [Packaging](docs/PACKAGING.md) | A NuGet package with native libraries for every platform |
| [Configuration](docs/CONFIGURATION.md) | Tokio runtime, context pool, leak tracking |
| [Troubleshooting](docs/TROUBLESHOOTING.md) | Every build error and warning, and load errors |
| [Changelog](CHANGELOG.md) | Crates and NuGet packages share one version number ([Versioning and compatibility](#versioning-and-compatibility)) |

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
| `samples/HtmlRewriter` | Streaming HTML rewriting with `lol_html`, an ASP.NET Core demo and a benchmark |
| `samples/TokenizerShowcase` | Taskferry + HF `tokenizers` vs Microsoft.ML.Tokenizers on a real corpus ([docs/SHOWCASE.md](docs/SHOWCASE.md), `scripts/showcase.sh`) |
| `dotnet/Taskferry.Templates` | The `dotnet new` templates |
| `docs/` | Guides, reference, test report, known bugs |

## Contributing and security

See [CONTRIBUTING.md](CONTRIBUTING.md) (building, tests, benchmarks, releasing) and
[SECURITY.md](SECURITY.md) (report vulnerabilities privately).

## License

This is an independent project and is not affiliated with or endorsed by the Tokio project or Microsoft.

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.
