# Taskferry templates

Call async Rust from C#. Needs [Rust](https://rustup.rs) 1.85 or newer and the .NET 8 SDK or newer. The templates
target `net10.0` by default: on an older SDK add `--Framework net8.0` or `--Framework net9.0` to `dotnet new`.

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
