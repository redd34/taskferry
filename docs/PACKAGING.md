# Shipping a taskferry library as a NuGet package

If you build a .NET library on top of your `#[dotnet_export]` crate (say `MyEngine`), your users should be able
to `dotnet add package MyEngine` without installing Rust. That means your package must contain the native library
for every platform you support, under `runtimes/<rid>/native/`. NuGet and the .NET host pick the right one at run
time (`RustLibrary.Load` calls `NativeLibrary.Load(name, assembly, null)`, which searches those paths), and
`dotnet publish -r <rid>`, including NativeAOT, copies it next to the app.

The quickest way is the template. It sets up what this page describes; unlike the examples below, its library targets
one framework (`net10.0`, or the one passed as `--Framework`), its crate is in `native/`
(`<TaskferryCrate>../../native</TaskferryCrate>`), and it packs all platforms only when `AllPlatforms=true`:

```sh
dotnet new install Taskferry.Templates
dotnet new taskferry-lib -n MyEngine
```

| Path | Contents |
|---|---|
| `native/` | The Rust crate |
| `src/MyEngine/` | The .NET library that becomes the package |
| `demo/` | A console app that uses it, from the project or from the packed package |
| `.github/workflows/build.yml` | Builds the native library for seven platforms, packs one package, runs the demo from it on Linux, Alpine, macOS and Windows, and publishes on a `v*` tag |

`scripts/check-templates.sh` in this repository creates that project, packs it for the machine it runs on and runs the
demo from the package with no cargo available.

## The library project

```xml
<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <TargetFrameworks>net8.0;net9.0;net10.0</TargetFrameworks>
    <PackageId>MyEngine</PackageId>
    <Version>1.0.0</Version>
    <TaskferryCrate>../my-engine</TaskferryCrate>
    <!-- RIDs to pack; each is read from <target>/<triple>/release (a cargo build for that target triple). -->
    <TaskferryPackRids>linux-x64;linux-arm64;osx-x64;osx-arm64;win-x64</TaskferryPackRids>
  </PropertyGroup>
  <ItemGroup>
    <PackageReference Include="Taskferry.Runtime" Version="0.2.0" />
  </ItemGroup>
</Project>
```

The generated bindings are compiled into `MyEngine.dll`, so consumers of `MyEngine` get them as ordinary public
types. Their dependency on `Taskferry.Runtime` excludes the generator's build and analyzer assets, so nothing
taskferry-specific runs in their builds.

`TaskferryPackRids` knows these RIDs and their cargo triples:

| RID | Cargo target triple |
|---|---|
| `linux-x64` / `linux-arm64` | `x86_64-unknown-linux-gnu` / `aarch64-unknown-linux-gnu` |
| `linux-musl-x64` / `linux-musl-arm64` | `x86_64-unknown-linux-musl` / `aarch64-unknown-linux-musl` |
| `osx-x64` / `osx-arm64` | `x86_64-apple-darwin` / `aarch64-apple-darwin` |
| `win-x64` / `win-arm64` / `win-x86` | `x86_64-pc-windows-msvc` / `aarch64-pc-windows-msvc` / `i686-pc-windows-msvc` |

Related properties:

- `TaskferryPackCargoProfile` (default `release`): the profile directory under each `<triple>/`.
- With `TaskferryCrate`, `dotnet pack` runs cargo for one platform: the triple in `TaskferryCargoProfile` if there is one,
  else the `RuntimeIdentifier`, else the machine's own. That library is packed from where cargo put it, so with
  `TaskferryCargoProfile=debug` it is a debug build; the others must already be in `<triple>/release/`.
- `TaskferryLibrary` must name exactly one cdylib when `TaskferryPackRids` is used.

For other layouts or RIDs, list the files yourself (this works with or without `TaskferryPackRids`):

```xml
<ItemGroup>
  <TaskferryNativeAsset Include="native/linux-x64/libmy_engine.so" RuntimeIdentifier="linux-x64" />
  <TaskferryNativeAsset Include="native/win-x64/my_engine.dll" RuntimeIdentifier="win-x64" />
</ItemGroup>
```

`dotnet pack` stops with **TASKFERRY003** if a listed file is missing or a RID is unknown, so you cannot publish a
package that silently lacks a platform. Check the result with `unzip -l MyEngine.1.0.0.nupkg`:

```text
lib/net8.0/MyEngine.dll
lib/net9.0/MyEngine.dll
lib/net10.0/MyEngine.dll
runtimes/linux-x64/native/libmy_engine.so
runtimes/osx-arm64/native/libmy_engine.dylib
runtimes/win-x64/native/my_engine.dll
...
```

The machine that packs rarely has every library, so local packs usually list only its own platform; the template does
this with an `AllPlatforms` property that its workflow sets.

## Building every platform in CI

Use the template's
[build.yml](https://github.com/redd34/taskferry/blob/main/dotnet/Taskferry.Templates/content/lib/.github/workflows/build.yml),
also for an existing project. It has four jobs:

1. **native** builds the crate with `cargo build --release --target <triple>` on a matching runner. The Linux builds run
   in containers: manylinux_2_28 for glibc, so the library loads on distributions with glibc 2.28 or newer, and Alpine
   for musl. Each job uploads `<triple>/release/` with the library and the bindings manifest.
2. **pack** downloads them all into `native/target/` and packs once, with `TaskferryBuildCrate=false` (cargo does not run
   again) and `TaskferryCargoProfile=x86_64-unknown-linux-gnu/release` (the manifest the C# is generated from).
3. **test** runs the demo from the package on Linux, Alpine, macOS and Windows.
4. **publish** pushes the package on a `v*` tag, with nuget.org trusted publishing instead of a stored key.

Notes:

- All libraries must be built from the same commit. Symbols carry a hash of their signature, so a library built from
  another one fails with an `EntryPointNotFoundException` instead of being called wrongly.
- Without `TaskferryCrate`, or with another layout, make sure each library lands in `<target>/<triple>/release/`, or list
  the files with `TaskferryNativeAsset`.
- macOS libraries are unsigned. If your users need notarized binaries, sign them in the `native` job.
- To keep the generated classes out of your public API and write your own, set
  `<TaskferryVisibility>internal</TaskferryVisibility>`.
