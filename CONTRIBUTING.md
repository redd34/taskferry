# Contributing

Thanks for helping. Bug reports with a minimal reproduction are as valuable as code. For security issues, see
[SECURITY.md](SECURITY.md) instead of opening an issue.

## Prerequisites

- Rust stable (the published crates must keep building on the MSRV in `Cargo.toml`, `rust-version`).
- .NET 11 SDK and the .NET 8, 9 and 10 runtimes (the tests run on all four).
- For NativeAOT: the platform's native toolchain (Xcode command-line tools, `clang` on Linux, or the MSVC C++
  build tools on Windows).

## Build and test

```sh
./scripts/verify.sh            # cargo build + test, dotnet build + test, sample, NativeAOT (net8.0 to net11.0)
SKIP_AOT=1 ./scripts/verify.sh # skip the slow NativeAOT publish
./scripts/check-docs.sh        # builds and runs the README / GETTING_STARTED example from scratch
./scripts/check-templates.sh   # creates and runs a project from each `dotnet new` template
./scripts/bench.sh             # BenchmarkDotNet suite (Release); extra args go to BenchmarkDotNet
./scripts/miri.sh              # Miri over taskferry-core (needs: rustup toolchain install nightly --component miri)
./scripts/asan.sh              # .NET suite against an AddressSanitizer build (nightly; Linux / macOS)
```

The last two are described in [docs/ASSURANCE.md](docs/ASSURANCE.md); CI runs them in
`.github/workflows/assurance.yml` on pull requests.

`verify.sh` must pass before a pull request is merged; CI runs it on Linux (x64, arm64), macOS (arm64, x64) and
Windows (x64). CI also runs:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo +1.85 check --locked -p taskferry-core -p taskferry-macros -p taskferry   # MSRV, libraries only
cargo +1.85 test --locked -p taskferry-core
cargo +1.85 build --locked -p taskferry-example                                 # an exporting cdylib on the MSRV
```

and builds `samples/QuickStart` from the packed NuGet packages:

```sh
dotnet pack dotnet/Taskferry.Generator -c Release -o artifacts/nuget
dotnet pack dotnet/Taskferry.Runtime -c Release -o artifacts/nuget    # pack this project on its own
dotnet build samples/QuickStart -c Release -p:TaskferryUsePackages=true \
  -p:RestoreAdditionalProjectSources=$PWD/artifacts/nuget -p:RestorePackagesPath=$PWD/artifacts/packages
```

(Use a separate `RestorePackagesPath`, so a previously cached package of the same version is not reused, and
delete `samples/QuickStart/obj` before switching back to project references.)

## Guidelines

- The example in `README.md` and `docs/GETTING_STARTED.md` is the same code in both files, and `check-docs.sh`
  runs it. Keep the `<!-- docs-check: .. -->` comment directly above each tested block.
- Every `unsafe` block, in Rust and C#, has a `// SAFETY:` comment that argues pointer validity, alignment and
  lifetime.
- A struct crossing the boundary is `#[repr(C)]` in Rust and `[StructLayout(LayoutKind.Sequential)]` in C#, with
  size and offset assertions on both sides.
- A bug fix comes with a regression test where one is feasible, and a row in [docs/BUGS.md](docs/BUGS.md).
- User-visible changes get a line in [CHANGELOG.md](CHANGELOG.md) under "Unreleased".

## Releasing (maintainers)

The version lives in two places that must agree: `[workspace.package] version` (and the internal
`[workspace.dependencies]` versions) in `Cargo.toml`, and `<Version>` in `Directory.Build.props`.

1. Bump both, and the versions that `check-docs.sh` and `check-templates.sh` then complain about: `Taskferry.Runtime` in
   `README.md`, `docs/GETTING_STARTED.md`, `docs/PACKAGING.md`, `dotnet/PACKAGE_README.md` and the templates, and the
   `taskferry` crate in the templates. Refresh the three lock files that contain the version: `Cargo.lock`,
   `tests/edition2024/Cargo.lock` and `samples/HtmlRewriter/native/Cargo.lock` (`cargo check`, and again with
   `--manifest-path tests/edition2024/Cargo.toml` and `--manifest-path samples/HtmlRewriter/native/Cargo.toml`). Move
   the CHANGELOG "Unreleased" entries under a `## [x.y.z] - date` heading and add its link reference at the bottom of
   the file (`[x.y.z]: https://github.com/redd34/taskferry/releases/tag/vx.y.z`). Merge to `main`. The release
   workflow refuses a tag without that heading and uses its section as the GitHub Release notes.
2. Wait until CI is green for that commit on `main`, then tag that commit and push the tag:
   `git tag vX.Y.Z <commit> && git push origin vX.Y.Z`. The release workflow refuses a tag whose commit is not on
   `main`, but it does not wait for CI.
3. `.github/workflows/release.yml` checks the tag against both versions, runs `verify.sh`, `check-docs.sh` and
   `check-templates.sh`, and packs. Then it waits: the two publish jobs use the `release` environment, so a maintainer
   approves them in the run's page in the Actions UI ("Review deployments"). Nothing is published before that.
4. After the approval it publishes `taskferry-core`, `taskferry-macros`, `taskferry` to crates.io and
   `Taskferry.Generator`, `Taskferry.Runtime`, `Taskferry.Templates` (in that order; with the symbol package) to
   nuget.org, then creates the GitHub Release with the `.nupkg` / `.snupkg` files. Anything already published is
   skipped and an existing GitHub Release gets its notes updated, so a failed run can be re-run.
5. The last job, "verify the published packages", waits until nuget.org lists the three packages, installs
   `Taskferry.Templates` from there and runs a new `dotnet new taskferry` project against the published crates and
   packages. Nothing depends on it: if it fails, the release is already out, so find out why and fix it with a patch
   release (and unlist or yank what is broken). Re-running it for an older release fails once a newer 0.x.y of the
   crates exists, because the template asks for the newest compatible crate.

One-time setup:

- **GitHub environment** `release` (Settings, Environments) with required reviewers, and a deployment rule
  limiting it to `v*` tags. Only the two publish jobs use it and only they get an OIDC token.
- **crates.io trusted publishing**: for each crate, Settings, Trusted Publishing, add GitHub repository
  `redd34/taskferry`, workflow `release.yml`, environment `release`. crates.io only allows this once a crate
  exists, so for the very first release set the repository variable `CRATES_IO_TRUSTED_PUBLISHING=false` and add
  an environment secret `CARGO_REGISTRY_TOKEN` (scopes publish-new, publish-update); remove both afterwards.
- **nuget.org trusted publishing**: Account, Trusted Publishing, add a policy for repository
  `redd34/taskferry`, workflow `release.yml`, environment `release`; set the repository variable `NUGET_USER` to
  the nuget.org account name. Fallback: `NUGET_TRUSTED_PUBLISHING=false` plus an environment secret
  `NUGET_API_KEY`.
