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

Keep the `taskferry` crate (`native/Cargo.toml`) and the `Taskferry.Runtime` package at the same version. Dependabot
proposes them in two pull requests; for a new minor version (0.x) merge the two together, since one without the other
does not build or load.

### Releasing

Once:

1. On GitHub, create the environment `release` (Settings, Environments) with required reviewers and a rule that allows
   only `v*` tags, and the repository variable `NUGET_USER` with your nuget.org user name.
2. On nuget.org, add a trusted publishing policy for this repository, workflow `build.yml`, environment `release`.

Then, for each release, set `<Version>` in `src/TaskferryLib1/TaskferryLib1.csproj` and push a tag `v<version>`.
Users of the package do not need Rust.

Built with [Taskferry](https://github.com/redd34/taskferry).
