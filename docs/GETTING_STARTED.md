# Getting started: your own crate in five minutes

This walks through a new Rust crate exported to a new .NET console app. You need Rust (stable, 1.85 or
newer) and the .NET 8 or 9 SDK. For the sample that ships with the repository, see the README's quick start.

```text
my-engine/        Rust cdylib with #[dotnet_export]
MyApp/            .NET console app that calls it
```

## 1. The Rust crate

```sh
cargo new --lib my-engine
```

`my-engine/Cargo.toml`:

```toml
[package]
name = "my-engine"
version = "0.1.0"
edition = "2021"

[lib]
# A C-ABI dynamic library (.so / .dylib / .dll) that .NET loads.
crate-type = ["cdylib"]

[dependencies]
taskferry-core = "0.1"
taskferry-macros = "0.1"
```

The facade crate `taskferry` re-exports both, but the code `#[dotnet_export]` generates refers to
`::taskferry_core`, so `taskferry-core` must be a direct dependency either way. Before the crates are on crates.io,
use git dependencies instead: `taskferry-core = { git = "https://github.com/redd34/taskferry" }` (same for
`taskferry-macros`).

`my-engine/src/lib.rs`:

```rust
use taskferry_core::RustResult;
use taskferry_macros::dotnet_export;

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

    /// Becomes `Task<IMemoryOwner<uint>> ScaleAsync(ReadOnlyMemory<uint> input, CancellationToken ct = default)`.
    /// Runs on Tokio. `input` is pinned .NET memory (not copied); the returned Vec is handed over without a copy.
    pub async fn scale_async(&self, input: &[u32]) -> RustResult<Vec<u32>> {
        Ok(input.iter().map(|x| x * self.factor).collect())
    }

    /// Becomes `string Describe()`. The string is copied into a .NET string.
    pub fn describe(&self) -> String {
        format!("multiplies by {}", self.factor)
    }
}
```

Exported structs must be `Send + Sync + 'static`. The supported parameter and return types are listed in the
[README](../README.md#supported-types).

```sh
cd my-engine && cargo build --release
```

This writes the native library and the bindings manifest (`taskferry-bindings.json`) under `my-engine/target`.

## 2. The .NET app

```sh
dotnet new console -o MyApp
```

`MyApp/MyApp.csproj`:

```xml
<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <TargetFramework>net9.0</TargetFramework>
    <ImplicitUsings>enable</ImplicitUsings>
    <Nullable>enable</Nullable>
    <!-- The cargo target directory of my-engine. This one property wires everything up. -->
    <TaskferryCargoTargetDir>../my-engine/target</TaskferryCargoTargetDir>
  </PropertyGroup>
  <ItemGroup>
    <!-- Brings Taskferry.Generator (the source generator and its MSBuild targets) with it. -->
    <PackageReference Include="Taskferry.Runtime" Version="0.1.0" />
  </ItemGroup>
</Project>
```

MSBuild properties you can set:

| Property | Default | Meaning |
|---|---|---|
| `TaskferryCargoTargetDir` | (required) | Cargo target directory, absolute or relative to the project |
| `TaskferryCargoProfile` | `release` | Cargo profile directory holding the cdylib (`debug`, `release`, or `<triple>/release` when cross-compiling) |
| `TaskferryLibrary` | from the manifest | cdylib name(s), semicolon-separated |
| `TaskferryPackRids` | (none) | Pack native libraries into your own NuGet package; see [PACKAGING.md](PACKAGING.md) |

`AllowUnsafeBlocks` is turned on for you (the generated code uses function pointers).

`MyApp/Program.cs`:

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
```

```sh
cd MyApp && dotnet run
```

The build copies the native library next to the app; `dotnet publish -p:PublishAot=true -r <rid>` works too.

## 3. Your responsibilities

- **Dispose every `IMemoryOwner<T>`.** It wraps Rust's own buffer; `Dispose` frees it. There is deliberately no
  finalizer (a `Span<T>` would not keep it alive), so a forgotten owner leaks native memory.
  `NativeMethods.Library.LiveBuffers` (generated, internal) reports how many are outstanding.
- **Do not use a `Span` or `Memory` from an owner after disposing it.**
- **Dispose the exported object** (`using var`) when done. In-flight async calls keep their own reference, so
  disposing early is safe.
- **Rebuild Rust first.** After changing exports, run `cargo build` before `dotnet build`, so the manifest and the
  native library match. See [TROUBLESHOOTING.md](TROUBLESHOOTING.md) if they get out of step.

## Next

- Ship it to people without a Rust toolchain: [PACKAGING.md](PACKAGING.md).
- Something does not work: [TROUBLESHOOTING.md](TROUBLESHOOTING.md).
