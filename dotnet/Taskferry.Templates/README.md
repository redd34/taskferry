# Taskferry templates

Call async Rust from C#. Needs [Rust](https://rustup.rs) 1.85 or newer and the .NET 10 SDK or newer.

```sh
dotnet new install Taskferry.Templates

dotnet new taskferry -n Hello       # a console app with a Rust crate in native/
cd Hello
dotnet run                          # builds the Rust crate too
```

| Template | Creates |
|---|---|
| `taskferry` | A console app that calls a Rust crate: an async method and a stream |
| `taskferry-lib` | A NuGet package around a Rust crate, a demo app, and a GitHub Actions workflow that builds the native library for Linux (glibc and musl), macOS and Windows, packs one package and tests it on each |

Edit `native/src/lib.rs`, then `dotnet run` again: the build runs cargo, and the C# API follows.
`dotnet watch` rebuilds on Rust changes as well.

Documentation: https://github.com/redd34/taskferry
