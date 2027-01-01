# Troubleshooting

Most problems come from the three build outputs getting out of step: the Rust native library, the bindings
manifest it writes, and the C# bindings generated from that manifest. With `TaskferryCrate` set, `dotnet build` builds all
three. If you run cargo yourself: `cargo build` (with the profile you use), then `dotnet build`.

## Build warnings and errors

### TASKFERRY001: bindings manifest not found

`dotnet build` did not find `taskferry-bindings.json`, so no bindings are generated (the next errors are usually
`CS0246: The type or namespace name ... could not be found`).

- Run `cargo build --release` (or the profile named by `TaskferryCargoProfile`) on the `#[dotnet_export]` crate
  first. The manifest is written during compilation of that crate, next to the library, at
  `<target>/<profile>/taskferry-bindings.json`. `cargo check`, `cargo clippy`, `cargo test` and rust-analyzer never
  write it.
- Check `TaskferryCargoTargetDir`: it is the cargo **target** directory (often `<crate>/target`, or the workspace's
  `target`, or `$CARGO_TARGET_DIR`), relative to the `.csproj`. The warning prints the path it looked at.
- When the Rust output is cross-compiled (`cargo build --target <triple>`), set `TaskferryCargoProfile` to
  `<triple>/release`.
- If cargo's `build-dir` is configured apart from the target directory, the manifest is in the build dir; point
  `TaskferryManifest` at it.

### TASKFERRY002: native library not found / no library name

- "not found": the manifest exists but `lib<name>.so` / `lib<name>.dylib` / `<name>.dll` is not in
  `<target>/<profile>/`. Build the same profile you point at, and make sure the crate has
  `crate-type = ["cdylib"]`.
- "no native library name": the crate builds no cdylib. Add `[lib] crate-type = ["cdylib"]` to its `Cargo.toml` and
  rebuild (`cargo clean -p <package>` if the warning persists). If the cdylib is another crate of the workspace, set
  `TaskferryLibrary` to its name (the `[lib] name`, or the package name with `-` replaced by `_`).

The app still builds, but it will fail at run time with `DllNotFoundException` (below).

### TASKFERRY003: cannot pack a native library

Only with `TaskferryPackRids` or `TaskferryNativeAsset` items (see [PACKAGING.md](PACKAGING.md)): a listed file
does not exist, or a RID is not one `TaskferryPackRids` knows. Build that target, or list the file explicitly with
a `RuntimeIdentifier`.

### TASKFERRY004, 005, 006, 007: building the crate failed

Only with `TaskferryCrate`:

- **TASKFERRY004**: the directory has no `Cargo.toml`. The path is relative to the `.csproj`.
- **TASKFERRY005**: cargo was not found on `PATH` or in `~/.cargo/bin`. Install Rust from https://rustup.rs, or set
  `TaskferryCargo` to the executable.
- **TASKFERRY006**: `cargo build` failed. The message is one line with the exit code and the first compiler error;
  the full compiler output is in the build log (`dotnet build -v normal` or `--tl:off` shows it). For a `RuntimeIdentifier` other than your own
  platform's, cargo needs that target (`rustup target add <triple>`) and a linker for it.
- **TASKFERRY007**: the `RuntimeIdentifier` is not one of the platforms in [PACKAGING.md](PACKAGING.md). Set
  `TaskferryCargoProfile` to `<triple>/release` with the cargo target you want.

### TFY001: invalid taskferry manifest

The source generator could not read the manifest; the message says why. Usually the manifest was written by a
newer or older `taskferry-macros` than the `Taskferry.Generator` you reference: keep the crate and package
versions equal. A half-written file (build interrupted) is fixed by rebuilding the crate.

### CS0246 on the generated namespace although `TaskferryCrate` is set

`Taskferry.Runtime` / `Taskferry.Generator` older than 0.2.0 ignore `TaskferryCrate` (cargo is not run and no
manifest is found). Update both packages to 0.2.0 or newer. In an IDE on a fresh clone the same error shows until
the first `dotnet build`, because design-time builds do not run cargo.

### TFY002–TFY010: generator diagnostics

| Code | Severity | Meaning |
|---|---|---|
| TFY002 | error | A Rust method maps to a C# member that already exists or would hide a `SafeHandle` / `object` member (`dispose`, `to_string`, `release_handle`, two methods with the same C# name, ...). Rename it in Rust; overloads are not generated ([BUGS.md](BUGS.md), B7) |
| TFY003 | warning | A `#[dotnet_export] impl` block has no exported object, so its functions are not bound: the struct has no `#[dotnet_export]`, or is a record or `data` struct. With a method taking `self` or a constructor in the block, the crate does not compile instead ("needs `..` to be an exported object") |
| TFY004 | warning | The manifest has no exports for the `TaskferryLibrary` you set (the message lists the libraries it has) |
| TFY005 | warning | A generated type is named like a segment of its namespace (`tokenizer::Tokenizer`); set `TaskferryNamespace` or `#[dotnet_export(namespace = "..")]` |
| TFY006 | error | A member uses a type that is not a `#[dotnet_export]` type of the same library; only that member is skipped |
| TFY007 | error | Two exports map to the same C# type; rename one or move it with `namespace = ".."` |
| TFY008 | error | An exported object (`#[dotnet_export]` struct) is used by value where only records / enums / primitives work: a by-value or `Option<T>` parameter, a by-value slice / `Vec` parameter element, a record or data struct field, a callback argument or return value; or a data struct is used as a record field, callback argument or callback return value. Objects are passed as `&T` / `Arc<T>` / `Option<&T>` / `Option<Arc<T>>` / `&[Arc<T>]` / `Vec<Arc<T>>` / `Option<Vec<Arc<T>>>` and returned (also as stream items) as `T` / `Arc<T>` / `Option<Arc<T>>` / `Vec<Arc<T>>` / `Option<Vec<Arc<T>>>`. Only that member (or record) is skipped. Most of these also fail to compile in Rust first |
| TFY009 | error | Two records / enums / structs of one native library share a name, even in different crates or namespaces (the message names each). Signatures name types by their bare Rust name, so neither type and no member using it is generated; rename all but one in Rust. Within one crate the macro already rejects this: "another #[dotnet_export] item in this crate is already named .." ([BUGS.md](BUGS.md), B21) |
| TFY010 | error | The project's C# language version is below 11 (`LangVersion`). No bindings are generated; remove the `LangVersion` setting or raise it to 11 or later |

### An exported stream borrows `self`

The compiler reports "lifetime may not live long enough" (or E0700, E0716, E0597) on a method that returns
`impl Stream`. An exported stream must own its data, because .NET may still be reading it after the object is disposed;
the macro adds `+ 'static` to the return type to say so. Clone or copy what the stream needs out of `self` before
building it, and remove `+ '_` from the return type if you wrote it: the macro keeps a lifetime you wrote. Do not apply
the compiler's suggestions to add `'_` or a `'static` reference.

If the method returns the stream of a helper that owns its data, the helper needs `+ 'static` on edition 2024, where
`impl Stream` otherwise borrows `&self`:

```rust
fn helper(&self) -> impl Stream<Item = RustResult<u32>> + 'static { /* ... */ }
```

## Run-time errors

### You must install or update .NET to run this application

The app targets an older .NET than the one installed, for example `net10.0` with only the .NET 11 SDK. Set
`<TargetFramework>` to the version you have (`dotnet --list-runtimes`), or install the missing runtime.

### DllNotFoundException

The native library is not where .NET looks for it, or the system's loader rejected it. The first use of a binding
loads the library, so the exception arrives wrapped in a `TypeInitializationException`. From 0.2.1 its message
names the library, the process's runtime identifier and architecture and the application directory, and lists the
causes below; the loader's own text (one line per path it tried) is the inner exception. A file that is not a
library for this architecture is a `BadImageFormatException` on Windows, with the same message.

- Building in this repository or with `TaskferryCargoTargetDir`: look for TASKFERRY002 in the build output, and
  check the library sits next to your app (`bin/<config>/<tfm>/`).
- Consuming a package that ships native libraries: the package needs a `runtimes/<rid>/native/` entry for your
  platform (`unzip -l` the `.nupkg`). Apple silicon and Intel Macs are different RIDs (`osx-arm64`, `osx-x64`),
  as are glibc and musl Linux.
- Architecture mismatch: an x64 .NET process cannot load an arm64 library, and the reverse. `dotnet --info` shows
  the runtime's RID.
- On Linux, `ldd lib<name>.so` shows missing system libraries (for example a newer glibc than the machine has).

### EntryPointNotFoundException at a call

The C# bindings ask for an exported symbol the loaded library does not have: the bindings and the library come
from different builds. Exports are resolved lazily, one per method, so only the calls whose symbol is missing
fail; the message names the library and the symbol (`tfy_<crate>__<Struct>__<fn>_<hash>`). The hash covers the
Rust signature, so a changed signature shows up here rather than as a call into the wrong ABI.

- Rebuild both: `cargo build --release && dotnet build`. If a stale library was copied, delete `bin/` and `obj/`.
- In a package: all RIDs must be built from the same commit as the manifest.

### TypeInitializationException: ABI mismatch or record layout mismatch

The first use of a library checks two things and throws `InvalidOperationException` (wrapped in a
`TypeInitializationException`) if either fails:

- **"Taskferry ABI mismatch: the native library has ABI version 2, but Taskferry.Runtime expects ABI version 3"**:
  the native library's `taskferry_abi_version` differs from what `Taskferry.Runtime` expects (or the export is
  missing: a `taskferry-core` from before the handshake). The current ABI is 3 (it changed the `FfiError` layout
  and added the aborted outcome), so a library built against an older `taskferry-core` fails here. Use the same
  version of the crates and the packages, and rebuild the cdylib.
- **"the C# mirror of record '...' does not match the Rust struct"**: a `#[repr(C)]` record changed in Rust but
  the bindings were not regenerated. Rebuild the crate, then the project.

### InvalidOperationException from an await

- "awaited more than once": generated async methods return `ValueTask`, backed by pooled contexts. Await each one
  once, or call `.AsTask()` first.
- "MoveNextAsync was called while a previous call is still in progress": an enumerator from a generated stream
  method was pulled concurrently. `await foreach` never does this; manual `MoveNextAsync` callers must await each
  pull before the next.

### Stale bindings after removing exports

rust-analyzer, `cargo check`, `clippy` and `cargo test` no longer write the manifest (that was B1, fixed). One
case remains ([BUGS.md](BUGS.md), B13): if a crate's last `#[dotnet_export]` is removed, or the crate is renamed or
removed, its manifest fragment in `<target>/<profile>/taskferry-bindings/` stays, and the old bindings fail only
when used (`EntryPointNotFoundException` at the call; for a stale record, data struct or enum, a
`TypeInitializationException` at the first use of the library, see above). To reset:

1. Delete `<target>/<profile>/taskferry-bindings/`.
2. Make cargo recompile every crate that has exports: `cargo clean -p <crate>` for each, with the flags of your build
   (`cargo clean --release -p <crate>`; without `--release` only the dev profile is cleaned; add `--target <triple>`
   for a cross build).
3. `cargo build` (same flags), then `dotnet build`.

`cargo clean` followed by a build does all of it. Deleting the directory or the manifest alone does **not** work:
cargo does not know these files, so a crate it has cached is not recompiled, and the manifest comes back without
that crate's exports or not at all (TASKFERRY001).

### Bindings from another build configuration

The manifest is written while the crates compile. When cargo reuses a cached build (for example switching
`--features` back and forth, or `RUSTFLAGS`, between configurations it has already built), nothing is compiled and
the manifest still describes the configuration that was *compiled* last, while the library is the one built last
([BUGS.md](BUGS.md), B32). Symptoms: generated members that throw `EntryPointNotFoundException`, a
`TypeInitializationException` ("does not match the Rust type in the loaded library"), or exports missing from the
bindings. Recompile the exporting crates in the configuration you want (steps 2 and 3 above), and prefer one
configuration per target directory (`--target-dir`) when you switch often.

### The build waits for the manifest lock, or cannot replace the manifest

- `note: taskferry: waiting for the bindings manifest lock ...`: another compiler is writing the manifest, or an
  interrupted build left `<target>/<profile>/taskferry-bindings/.lock` behind. A lock whose process is gone is
  removed after a second on Linux and macOS; elsewhere it is ignored once it is 30 seconds old. Deleting the file is
  safe when no other build is running.
- `warning: taskferry: could not replace ...taskferry-bindings.json`: the file could not be overwritten (on Windows,
  usually a program that holds it open). The build goes on with the old manifest. Close that program and rebuild
  the crate (`cargo clean -p <crate>`, then build).

### An async call blocks the caller

Async bodies are polled once on the calling thread before anything is spawned ([BUGS.md](BUGS.md), B8). Work
before the first pending `.await` runs synchronously in the caller. For CPU-bound methods add
`#[taskferry(blocking)]`, which runs the body on Tokio's blocking pool.

### Finding where a Rust panic happened

A Rust `panic!` inside an exported method becomes a `RustFfiException` with `Code == RustErrorCode.Panic`, and the
process keeps running. `RustLocation` holds the panic's `file:line:col`. For a backtrace, turn capture on, then
read `RustBacktrace` (or log the exception: `ToString()` appends the location and the backtrace):

```csharp
NativeMethods.Library.SetBacktraceCapture(true);   // process-wide; overrides the environment variables
try { engine.Encode(text); }
catch (RustFfiException e) when (e.IsPanic)
{
    logger.LogError("Rust panic at {Location}\n{Backtrace}", e.RustLocation, e.RustBacktrace);
}
```

Without code changes, start the process with `RUST_BACKTRACE=1` or `TASKFERRY_BACKTRACE=1`
(`TASKFERRY_BACKTRACE=0` turns capture off). Setting them from .NET with `Environment.SetEnvironmentVariable`
does not work on Linux and macOS: the native side reads the process environment it started with.

### Panic messages on stderr

Panics caught inside exported calls are not printed: taskferry's panic hook records them silently. Set
`TASKFERRY_PANIC_STDERR=1` to print them as well. If they print anyway and `RustLocation` is null, the application
installed its own panic hook after taskferry's first call, which replaced taskferry's. Keep the hook that
`std::panic::take_hook()` returns and call it from yours. Installing yours first also works (taskferry chains to it),
but not from a `#[dotnet_export]` function: taskferry's hook is installed before its body runs
([BUGS.md](BUGS.md), B16). Panics outside exported calls go to the previous hook as before.

### RustFfiException with Code == Aborted

The Rust task was dropped before it completed (task abort, Tokio runtime shutdown), and the caller's token was not
cancelled. It is not a cancellation, so it is not reported as `OperationCanceledException`. `IsAborted` is true.

### Forgotten `Dispose` and growing memory

Every `IMemoryOwner<T>` returned by an exported method owns a Rust buffer and must be disposed; there is no
finalizer. `RustDiagnostics.LiveBuffers` counts the buffers not yet freed, across all loaded libraries. To find
the code that forgot to dispose, turn on leak tracking and log the creation stack of each leaked owner:

```csharp
RustDiagnostics.TrackLeaks = true;   // or TASKFERRY_TRACK_LEAKS=1, or the AppContext switch Taskferry.TrackLeaks
RustDiagnostics.LeakDetected += (_, leak) => Console.Error.WriteLine(leak);   // type, length, creation stack
```

The event fires on the finalizer thread when an undisposed owner is garbage collected; the buffer is still not
freed. Tracking allocates a stack trace per owner, so use it for debugging and tests. See
[CONFIGURATION.md](CONFIGURATION.md#finding-undisposed-imemoryownerts).

### Callback delegates not released, or an exception in a callback

`RustCallbacks.LiveCallbacks` counts the .NET delegates Rust still holds; Rust releases one when the last clone of
its `Callback` is dropped (for a stored callback: when the Rust object is freed or clears it). An exception thrown
by a delegate is raised on `RustCallbacks.UnhandledException`, or written to stderr if nothing is subscribed; it
never reaches Rust. A `Func<A, R>` delegate's exception is different: it comes back to Rust as `Err(CallbackError)` (and
usually surfaces as the method's `RustFfiException`), not as an `UnhandledException` event. To see where it was thrown,
turn backtrace capture on (as for a [Rust panic](#finding-where-a-rust-panic-happened)) and log
`CallbackError::stack_trace()` in Rust.

### Async calls allocate under high concurrency

More concurrent calls of one async signature than the context pool holds allocate a context each (about 190 B).
Raise `RustTaskBridge.MaxPooledContexts` or set `TASKFERRY_MAX_POOLED_CONTEXTS` ([CONFIGURATION.md](CONFIGURATION.md)).

## Platform and toolchain

### .NET versions

`Taskferry.Runtime` targets `net8.0`, `net9.0` and `net10.0`; .NET 11 apps use the `net10.0` build. The test suite
and the NativeAOT smoke test run on .NET 8, 9, 10 and 11. Microsoft's support for .NET 8 and 9 ended on 2026-11-10,
so prefer .NET 10 or 11 for new apps. Use the .NET 8 SDK or newer; the generated code needs C# 11 or later, which
these SDKs use by default. The `dotnet new` templates target `net10.0` unless you pass `--Framework net8.0` or
`--Framework net9.0`; without it an older SDK stops with NETSDK1045. NativeAOT needs the prerequisites for your platform (a C toolchain / linker, as for any
NativeAOT app).

### Rust version

The published crates need Rust 1.85 or newer (`rust-version` in `Cargo.toml`, checked in CI).

### musl Linux (Alpine): `cannot produce cdylib`

Rust links the C runtime statically on musl targets by default (`crt-static`), and a cdylib cannot be built that
way: `error: cannot produce cdylib for ... as the target x86_64-unknown-linux-musl does not support these crate
types`. From 0.2.1, a `TaskferryCrate` build for a musl target (`-r linux-musl-x64`, `-r linux-musl-arm64`, a musl
triple in `TaskferryCargoProfile`, or a .NET SDK for musl building for its own platform) passes
`CARGO_TARGET_<TRIPLE>_RUSTFLAGS=-C target-feature=-crt-static` to cargo, for example
`CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS`.

- If `RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS` or that `CARGO_TARGET_<TRIPLE>_RUSTFLAGS` variable is set in the
  environment, the build leaves the flags alone: add `-C target-feature=-crt-static` to yours.
- cargo uses the variable in place of `[build] rustflags` in `.cargo/config.toml`. If you keep flags there, add
  the flag there too and set one of the variables above to all of your flags.
- When you run cargo yourself (`TaskferryCargoTargetDir`, or a CI job that builds the libraries), set the flag
  yourself: `RUSTFLAGS="-C target-feature=-crt-static" cargo build --release --target x86_64-unknown-linux-musl`.
- The build also needs the Rust target (`rustup target add <triple>`) and a musl C toolchain (`apk add musl-dev`
  on Alpine; a musl cross linker elsewhere). Building inside an Alpine container is the simplest way.
- A library built for glibc (`linux-x64`) does not load on Alpine, and the reverse: see
  [DllNotFoundException](#dllnotfoundexception).

### NuGet audit warning NU1903 on Microsoft.DotNet.ILCompiler

Comes from the NativeAOT compiler package pinned by an older .NET SDK; update the SDK ([BUGS.md](BUGS.md), B5).
