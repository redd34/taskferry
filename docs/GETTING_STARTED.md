# Getting started: your own crate in five minutes

The quickest start is the template: `dotnet new install Taskferry.Templates`, then `dotnet new taskferry -n Hello`.
This page builds the same kind of project by hand, which also shows how to add a crate to an app you already have. You
need Rust (stable, 1.85 or newer) and the .NET 8 SDK or newer. The example and the templates target `net10.0`: on an
older SDK write `net8.0` or `net9.0` in the project file (for a template: `--Framework net8.0` or `--Framework net9.0`).
.NET Framework and `netstandard2.0` are not supported.

```text
my-engine/        Rust cdylib with #[dotnet_export]
MyApp/            .NET console app that calls it
```

## 1. The Rust crate

Start in an empty folder, outside the taskferry repository and any other Cargo workspace: inside one, `cargo new` adds
the crate to that workspace and builds into its `target` folder.

```sh
cargo new --lib my-engine
cd my-engine
cargo add taskferry futures
```

Add this to `my-engine/Cargo.toml`, so that cargo builds a C-ABI dynamic library (`.so` / `.dylib` / `.dll`)
that .NET can load:

<!-- docs-check: my-engine/Cargo.toml -->
```toml
[lib]
crate-type = ["cdylib"]
```

Replace `my-engine/src/lib.rs` with:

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

A stream must own its data: copy or clone what it needs out of `self`, as `multiples` does with `factor`.
If the compiler reports a lifetime error, see [TROUBLESHOOTING.md](TROUBLESHOOTING.md#an-exported-stream-borrows-self).
Exported structs must be `Send + Sync + 'static`. The supported parameter and return types are listed in the
[reference](REFERENCE.md#supported-types).

## 2. The .NET app

```sh
cd ..
dotnet new console -o MyApp
```

`MyApp/MyApp.csproj` (with the .NET 11 SDK, write `net11.0` instead of `net10.0`, unless you also have the .NET 10
runtime):

<!-- docs-check: MyApp/MyApp.csproj -->
```xml
<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <TargetFramework>net10.0</TargetFramework>
    <ImplicitUsings>enable</ImplicitUsings>
    <Nullable>enable</Nullable>
    <!-- The Rust crate. The build runs cargo on it and generates the C# API. -->
    <TaskferryCrate>../my-engine</TaskferryCrate>
  </PropertyGroup>
  <ItemGroup>
    <!-- Brings Taskferry.Generator (the source generator and its MSBuild targets) with it. -->
    <PackageReference Include="Taskferry.Runtime" Version="0.2.0" />
  </ItemGroup>
</Project>
```

MSBuild properties you can set:

| Property | Default | Meaning |
|---|---|---|
| `TaskferryCrate` | (none) | Directory of the crate, relative to the project. `dotnet build` runs `cargo build` on it |
| `TaskferryCargoTargetDir` | `<crate>/target` | Cargo target directory, e.g. a workspace's. Set it **instead of** `TaskferryCrate` if you run cargo yourself |
| `TaskferryCargoArgs` | (none) | More `cargo build` arguments, e.g. `--locked --features simd` |
| `TaskferryBuildCrate` | `true` | `false` uses what cargo already built |
| `TaskferryCargoProfile` | `release` | Cargo profile directory holding the cdylib: `release`, `debug`, or `<triple>/release` for a target of your choice |
| `TaskferryLibrary` | from the manifest | cdylib name(s), semicolon-separated; only their exports are bound |
| `TaskferryNamespace` | PascalCase library name | C# namespace of the bindings (`#[dotnet_export(namespace = "..")]` overrides it per item) |
| `TaskferryVisibility` | `public` | `internal` keeps the generated types out of your library's public API |
| `TaskferryManifest` | `<target>/<profile>/taskferry-bindings.json` | Manifest path; set it only when cargo's `build-dir` is configured apart from the target dir |
| `TaskferryPackRids` | (none) | Pack native libraries into your own NuGet package; see [PACKAGING.md](PACKAGING.md) |

With `TaskferryCrate`, cargo builds the `release` profile unless you set another, `dotnet publish -r <rid>` builds for that
platform's target triple, and `dotnet watch` rebuilds when a `.rs` file changes. `AllowUnsafeBlocks` is turned on for you (the generated code uses function pointers).

In a fresh clone, an IDE shows CS0246 (type or namespace not found) for the generated types until the first
`dotnet build`: the IDE's design-time builds do not run cargo, so there is no bindings manifest yet.

`MyApp/Program.cs`:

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

```sh
cd MyApp
dotnet run
```

It prints:

<!-- docs-check: expected-output -->
```text
multiplies by 3
3, 6, 9
3
6
9
```

The build copies the native library next to the app; `dotnet publish -p:PublishAot=true -r <rid>` works too.

## 3. Your responsibilities

- **Dispose every `IMemoryOwner<T>`.** It wraps Rust's own buffer; `Dispose` frees it. There is deliberately no
  finalizer (a `Span<T>` would not keep it alive), so a forgotten owner leaks native memory.
  `RustDiagnostics.LiveBuffers` reports how many are outstanding, and `RustDiagnostics.TrackLeaks` reports where
  each undisposed one was created ([CONFIGURATION.md](CONFIGURATION.md)).
- **Do not use a `Span` or `Memory` from an owner after disposing it.**
- **Await each returned `ValueTask` once.** The contexts behind them are pooled; awaiting twice throws. Call
  `.AsTask()` if you need to await a result more than once.
- **Dispose the exported object** (`using var`) when done. In-flight async calls keep their own reference, so
  disposing early is safe.
- **If you run cargo yourself** (`TaskferryCargoTargetDir` without `TaskferryCrate`), run `cargo build --release` before
  `dotnet build` after changing exports. `cargo check`, `clippy` and `cargo test` do not write the bindings manifest.

## Next

- Everything you can export: [REFERENCE.md](REFERENCE.md).
- Ship it to people without a Rust toolchain: [PACKAGING.md](PACKAGING.md).
- Something does not work: [TROUBLESHOOTING.md](TROUBLESHOOTING.md).
