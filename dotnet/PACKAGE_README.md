# Taskferry

**Call async Rust from C#.** Taskferry turns a Tokio `async fn` into a `ValueTask<T>` and a Rust `Stream` into an
`IAsyncEnumerable<T>`, with `CancellationToken` support, and is NativeAOT-compatible. Annotate Rust with
`#[dotnet_export]`; the source generator in this package family writes the C# bindings at compile time.

- **Taskferry.Runtime**: safe handles, task and stream bridges, callbacks (`Action<..>`, `Func<..>` and
  async delegates), `RustFfiException` (with the Rust panic location and optional backtrace), runtime configuration
  and `RustDiagnostics`. It depends on Taskferry.Generator, so one `PackageReference` is enough.
- **Taskferry.Generator**: Roslyn source generator plus MSBuild targets that run cargo, add the bindings manifest to the build,
  copy the native library to the output (including NativeAOT publish), and can pack native libraries per RID.

Status: experimental (0.x). The API may change between minor versions.

## Use

```xml
<ItemGroup>
  <PackageReference Include="Taskferry.Runtime" Version="0.2.0" />
</ItemGroup>
<PropertyGroup>
  <!-- Your #[dotnet_export] cdylib crate: `dotnet build` runs cargo on it. -->
  <TaskferryCrate>../my-engine</TaskferryCrate>
</PropertyGroup>
```

Or start from a template: `dotnet new install Taskferry.Templates`, then `dotnet new taskferry -n Hello` (a console app)
or `dotnet new taskferry-lib -n MyLibrary` (a NuGet package with native libraries for every platform). Needs Rust 1.85 or
newer and the .NET 8 SDK or newer; the templates target `net10.0` by default, so on an older SDK pass
`--Framework net8.0` or `--Framework net9.0`.

What crosses the boundary without a copy: `&[T]` parameters of async methods (the .NET memory is pinned until
the call completes) and `Vec<T>` return values (handed over as an `IMemoryOwner<T>` over Rust's buffer, which you
must `Dispose`). `String` and `Vec<T>` parameters, `String` returns and the inputs of `#[taskferry(blocking)]`
methods are copied.

An async body is polled once on the calling thread first: if it is already complete, the `ValueTask` completes
synchronously; otherwise the rest runs on Tokio. Mark CPU-heavy async methods `#[taskferry(blocking)]`. Each
returned `ValueTask` must be awaited once.

## Links

- Getting started (your own crate in five minutes): https://github.com/redd34/taskferry/blob/main/docs/GETTING_STARTED.md
- Shipping the native library in your own NuGet package: https://github.com/redd34/taskferry/blob/main/docs/PACKAGING.md
- Runtime configuration, diagnostics and leak tracking: https://github.com/redd34/taskferry/blob/main/docs/CONFIGURATION.md
- Troubleshooting (TASKFERRY001–007, TFY001–TFY009, DllNotFoundException, ...): https://github.com/redd34/taskferry/blob/main/docs/TROUBLESHOOTING.md
- Supported types, callbacks and errors: https://github.com/redd34/taskferry/blob/main/docs/REFERENCE.md
- Changelog: https://github.com/redd34/taskferry/blob/main/CHANGELOG.md
- Known issues: https://github.com/redd34/taskferry/blob/main/docs/BUGS.md

Licensed under MIT or Apache-2.0, at your option. Not affiliated with or endorsed by the Tokio project or Microsoft.
