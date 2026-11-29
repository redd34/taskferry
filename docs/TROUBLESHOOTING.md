# Troubleshooting

Most problems come from the three build outputs getting out of step: the Rust native library, the bindings
manifest it writes, and the C# bindings generated from that manifest. When in doubt: `cargo build` (with the
profile you use), then `dotnet build`.

## Build warnings and errors

### TASKFERRY001: bindings manifest not found

`dotnet build` did not find `taskferry-bindings.json`, so no bindings are generated (the next errors are usually
`CS0246: The type or namespace name ... could not be found`).

- Run `cargo build --release` (or the profile named by `TaskferryCargoProfile`) on the `#[dotnet_export]` crate
  first. The manifest is written during compilation of that crate.
- Check `TaskferryCargoTargetDir`: it is the cargo **target** directory (often `<crate>/target`, or the workspace's
  `target`, or `$CARGO_TARGET_DIR`), relative to the `.csproj`. The warning prints the path it looked at.
- When the Rust output is cross-compiled (`cargo build --target <triple>`), set `TaskferryCargoProfile` to
  `<triple>/release`.

### TASKFERRY002: native library not found / no library name

- "not found": the manifest exists but `lib<name>.so` / `lib<name>.dylib` / `<name>.dll` is not in
  `<target>/<profile>/`. Build the same profile you point at, and make sure the crate has
  `crate-type = ["cdylib"]`.
- "no native library name": set `TaskferryLibrary` to the cdylib name (the `[lib] name`, or the package name with
  `-` replaced by `_`).

The app still builds, but it will fail at run time with `DllNotFoundException` (below).

### TASKFERRY003: cannot pack a native library

Only with `TaskferryPackRids` or `TaskferryNativeAsset` items (see [PACKAGING.md](PACKAGING.md)): a listed file
does not exist, or a RID is not one `TaskferryPackRids` knows. Build that target, or list the file explicitly with
a `RuntimeIdentifier`.

### TFY001: invalid taskferry manifest

The source generator could not read the manifest; the message says why. Usually the manifest was written by a
newer or older `taskferry-macros` than the `Taskferry.Generator` you reference: keep the crate and package
versions equal. A half-written file (build interrupted) is fixed by rebuilding the crate.

## Run-time errors

### DllNotFoundException

The native library is not where .NET looks for it.

- Building in this repository or with `TaskferryCargoTargetDir`: look for TASKFERRY002 in the build output, and
  check the library sits next to your app (`bin/<config>/<tfm>/`).
- Consuming a package that ships native libraries: the package needs a `runtimes/<rid>/native/` entry for your
  platform (`unzip -l` the `.nupkg`). Apple silicon and Intel Macs are different RIDs (`osx-arm64`, `osx-x64`),
  as are glibc and musl Linux.
- Architecture mismatch: an x64 .NET process cannot load an arm64 library, and the reverse. `dotnet --info` shows
  the runtime's RID.
- On Linux, `ldd lib<name>.so` shows missing system libraries (for example a newer glibc than the machine has).

### EntryPointNotFoundException or TypeInitializationException at first use

The C# bindings ask for an exported symbol the loaded library does not have: the bindings and the library come
from different builds.

- Rebuild both: `cargo build --release && dotnet build`. If a stale library was copied, delete `bin/` and `obj/`.
- If the bindings came from an editor session, see the next section.
- In a package: all RIDs must be built from the same commit as the manifest.

### rust-analyzer and stale bindings

rust-analyzer runs proc-macros in a long-lived process. It can write a manifest that still lists exports you have
renamed or deleted ([BUGS.md](BUGS.md), B1), which then produces bindings for symbols that do not exist. Run a
real `cargo build` before `dotnet build`. If it keeps happening, point rust-analyzer at a separate target directory
(`"rust-analyzer.cargo.targetDir": true` in the editor settings), so it never writes into the directory
`TaskferryCargoTargetDir` reads.

### Panic messages on stderr

A Rust `panic!` inside an exported method becomes a `RustFfiException` in .NET, and the process keeps running.
Rust's default panic hook still prints `thread '...' panicked at ...` to stderr first ([BUGS.md](BUGS.md), B4).
That output is expected noise, not a crash. To silence it, install your own hook in the Rust crate
(`std::panic::set_hook`), for example from the constructor of your exported type.

### Forgotten `Dispose` and growing memory

Every `IMemoryOwner<T>` returned by an exported method owns a Rust buffer and must be disposed; there is no
finalizer. `NativeMethods.Library.LiveBuffers` (an internal class in the generated namespace) counts the buffers
not yet freed.

## Platform and toolchain

### .NET 8 vs .NET 9

`Taskferry.Runtime` targets `net8.0` and `net9.0`, and the test suite and the NativeAOT smoke test run on both.
Use the .NET 8 SDK or newer; the generated code needs C# 11 or later, which both SDKs use by default. NativeAOT on
.NET 8 needs the NativeAOT prerequisites for your platform (a C toolchain / linker, as for any NativeAOT app).

### Rust version

The published crates need Rust 1.85 or newer (`rust-version` in `Cargo.toml`, checked in CI).

### NuGet audit warning NU1903 on Microsoft.DotNet.ILCompiler

Comes from the NativeAOT compiler package pinned by an older .NET SDK; update the SDK ([BUGS.md](BUGS.md), B5).
