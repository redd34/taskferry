# TaskferryLib1

TODO: say what the package does. This file is also the package's page on nuget.org.

```sh
dotnet add package TaskferryLib1
```

```csharp
using TemplateNamespace;

using var greeter = Greeter.Create("C#");
Console.WriteLine(await greeter.GreetAsync());
```

## Developing

| Path | Contents |
|---|---|
| `native/` | The Rust crate. `#[dotnet_export]` items become the C# API |
| `src/TaskferryLib1/` | The .NET package. Add hand-written C# here |
| `demo/` | A console app that uses it: `dotnet run --project demo` |
| `.github/workflows/build.yml` | Builds every platform, packs one package, runs the demo from it on Linux, Alpine, macOS and Windows |

To release: set `<Version>` in `src/TaskferryLib1/TaskferryLib1.csproj`, add a `NUGET_API_KEY` repository secret, and
push a tag `v<version>`. Users of the package do not need Rust.

Built with [Taskferry](https://github.com/redd34/taskferry).
