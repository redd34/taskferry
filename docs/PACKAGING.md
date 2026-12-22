# Shipping a taskferry library as a NuGet package

If you build a .NET library on top of your `#[dotnet_export]` crate (say `MyEngine`), your users should be able
to `dotnet add package MyEngine` without installing Rust. That means your package must contain the native library
for every platform you support, under `runtimes/<rid>/native/`. NuGet and the .NET host pick the right one at run
time (`RustLibrary.Load` calls `NativeLibrary.Load(name, assembly, null)`, which searches those paths), and
`dotnet publish -r <rid>`, including NativeAOT, copies it next to the app.

Taskferry.Generator's MSBuild targets do this for you, opt-in. Verified on macOS arm64: a package packed this way
was consumed from a local feed by a console app with no Rust toolchain configured, under `dotnet run` (no RID) and
under a NativeAOT `dotnet publish`. CI covers the in-repo packages on Linux, macOS and Windows; the multi-RID recipe
below is not run by this repository's CI.

## The library project

```xml
<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <TargetFrameworks>net8.0;net9.0;net10.0</TargetFrameworks>
    <PackageId>MyEngine</PackageId>
    <Version>1.0.0</Version>
    <TaskferryCargoTargetDir>../my-engine/target</TaskferryCargoTargetDir>
    <!-- RIDs to pack; each is read from <target>/<triple>/release (a cargo build for that target triple). -->
    <TaskferryPackRids>linux-x64;linux-arm64;osx-x64;osx-arm64;win-x64</TaskferryPackRids>
  </PropertyGroup>
  <ItemGroup>
    <PackageReference Include="Taskferry.Runtime" Version="0.1.1" />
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

## Multi-RID CI recipe (GitHub Actions)

Build the cdylib once per RID on a matching runner, collect the outputs into one cargo target directory, and pack
once. Pin the actions to commit SHAs in real use, as this repository's workflows do.

```yaml
jobs:
  native:
    strategy:
      matrix:
        include:
          - { os: ubuntu-latest,    triple: x86_64-unknown-linux-gnu }
          - { os: ubuntu-24.04-arm, triple: aarch64-unknown-linux-gnu }
          - { os: macos-latest,     triple: aarch64-apple-darwin }
          - { os: macos-latest,     triple: x86_64-apple-darwin }      # cross-compiled on Apple silicon
          - { os: windows-latest,   triple: x86_64-pc-windows-msvc }
    runs-on: ${{ matrix.os }}
    steps:
      - uses: actions/checkout@v7
      - uses: dtolnay/rust-toolchain@stable
        with:
          targets: ${{ matrix.triple }}
      - run: cargo build --release --locked --target ${{ matrix.triple }}
        working-directory: my-engine
      - uses: actions/upload-artifact@v7
        with:
          name: native-${{ matrix.triple }}
          # The native library plus the bindings manifest, keeping their paths under target/.
          path: |
            my-engine/target/${{ matrix.triple }}/release/*my_engine.so
            my-engine/target/${{ matrix.triple }}/release/*my_engine.dylib
            my-engine/target/${{ matrix.triple }}/release/my_engine.dll
            my-engine/target/**/taskferry-bindings.json

  pack:
    needs: native
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v7
      - uses: actions/setup-dotnet@v6
        with:
          dotnet-version: 10.0.x
      - uses: actions/download-artifact@v8
        with:
          pattern: native-*
          path: my-engine/target
          merge-multiple: true
      - run: find my-engine/target -type f   # check the layout: target/<triple>/release/<lib>
      # The build half (bindings + output copy) reads the host's cross-compiled output.
      - run: >
          dotnet pack MyEngine -c Release -o artifacts
          -p:TaskferryCargoProfile=x86_64-unknown-linux-gnu/release
      - uses: actions/upload-artifact@v7
        with:
          name: nupkg
          path: artifacts/*.nupkg
```

Notes:

- All RIDs must be built from the same commit: the bindings are generated from one manifest, and every library
  must export the symbols it lists.
- `upload-artifact` keeps paths relative to the deepest common directory of the matched files. Run the `find` step
  once and adjust `path:` (or the download `path:`) until the libraries land in
  `my-engine/target/<triple>/release/`.
- Each `cargo build --target <triple>` writes its bindings manifest next to the library, in
  `target/<triple>/release/taskferry-bindings.json`. The pack job reads the one under `TaskferryCargoProfile`
  (above: the Linux x64 build) and reports **TASKFERRY001** if it is not there. The symbols carry a signature
  hash, so a library built from a different commit fails loudly (`EntryPointNotFoundException`) instead of
  being called with the wrong ABI.
- Linux `-gnu` libraries link against the build machine's glibc. Build on the oldest distribution you support
  (or use `cargo zigbuild`, or the `-musl` triples) for wide compatibility.
- macOS libraries are unsigned. If your users need notarized binaries, sign them in the `native` job.
