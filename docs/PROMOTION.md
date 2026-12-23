# Promotion and discoverability plan

How people find a library like this: package registries, GitHub search, and a handful of
community channels. The order below matters: announcing before the project is installable and
cross-platform spends the one launch on something most visitors cannot use.

Legend: ✅ done · 🟡 prepared, waiting on a decision or credential · ⬜ not started

## 1. Remove what blocks adoption

| # | Step | Status | Notes |
|---|---|---|---|
| 1.1 | CI on Linux, Windows, macOS | ✅ | `.github/workflows/ci.yml` runs `scripts/verify.sh` on Linux x64/arm64, macOS arm64/x64, Windows x64, plus a package-consumer job |
| 1.2 | Crate metadata for crates.io | ✅ | `cargo publish --dry-run` passes for `taskferry-core`, `taskferry-macros` and the facade `taskferry` |
| 1.3 | NuGet packages for runtime and generator | ✅ | Published: `Taskferry.Runtime`, `Taskferry.Generator` |
| 1.4 | Decide the name | ✅ | **Taskferry** (crates `taskferry-core`, `taskferry-macros`; packages `Taskferry.Runtime`, `Taskferry.Generator`). See section 5 |
| 1.6 | One-command start | 🟡 | `dotnet new taskferry` and `dotnet new taskferry-lib` (0.2.0, not published). Launch after 0.2.0 is on both registries |
| 1.5 | Publish to crates.io and NuGet | ✅ | 0.1.0 released on 2026-12-15; `.github/workflows/release.yml` publishes on a `v*` tag |

### How to publish a release

Publishing is permanent (a crates.io version can be yanked but never deleted), so it is triggered
by you, not automatically. The full steps are in [CONTRIBUTING.md](../CONTRIBUTING.md), "Releasing"; in short:

1. One-time setup: a protected GitHub environment `release`; trusted publishing policies on crates.io and
   nuget.org for workflow `release.yml` and environment `release`, and the repository variable `NUGET_USER`.
   crates.io only allows trusted publishing once a crate exists, so the very first release uses the token
   fallback (`CRATES_IO_TRUSTED_PUBLISHING=false` plus an environment secret `CARGO_REGISTRY_TOKEN`, removed
   afterwards).
2. Bump the versions and refresh the lock files as listed there, move the CHANGELOG entries, merge to `main`.
3. Push a tag: `git tag vX.Y.Z && git push origin vX.Y.Z`.

The release workflow checks that the tag matches both versions, runs the full verification, then
publishes `taskferry-core`, `taskferry-macros`, `taskferry` to crates.io and `Taskferry.Generator`,
`Taskferry.Runtime` (with symbol packages) to nuget.org, and creates the GitHub Release. Anything
already published is skipped, so a failed run can be re-run.

## 2. Make the repository findable

| # | Step | Status | Notes |
|---|---|---|---|
| 2.1 | Repo description and topics | ✅ | topics: rust, dotnet, csharp, ffi, interop, tokio, async, nativeaot, source-generator, bindings |
| 2.2 | README leads with search phrases | ✅ | "call async Rust from C#", Rust/.NET interop, `Task<T>`, `IAsyncEnumerable<T>` |
| 2.3 | "Not affiliated with Tokio/Microsoft" note | ✅ | README, License section |
| 2.4 | Runnable sample (`dotnet run`) | ✅ | `samples/QuickStart` |
| 2.5 | Social preview image | ⬜ | Set in GitHub repo settings (manual upload) |

## 3. Position against existing tools

| # | Step | Status | Notes |
|---|---|---|---|
| 3.1 | Research current state of csbindgen, UniFFI C#, Interoptopus, others | ✅ | Every claim sourced |
| 3.2 | Fair comparison table in the README | ✅ | Only verified claims |

## 4. Launch channels (do after 1.5)

Nothing in this section is posted automatically: these go out under your name, to communities
with their own rules, and should be timed for when someone can actually install the project.

| # | Channel | Status | Asset |
|---|---|---|---|
| 4.1 | Technical blog post | 🟡 draft, needs your rewrite (7.3) | [blog/async-rust-to-dotnet.md](blog/async-rust-to-dotnet.md) |
| 4.2 | r/rust, r/dotnet, r/csharp | 🟡 drafts below | Post the article, not the bare repo |
| 4.3 | This Week in Rust | ⬜ | Via r/rust; see 7.2 |
| 4.4 | Hacker News "Show HN" | 🟡 draft below | Needs a working install path |
| 4.5 | awesome-rust / awesome-dotnet | ⬜ | Usually require a published, maintained package |
| 4.6 | Answer existing questions | ⬜ | Demand list in section 7; answer with a real solution, disclose authorship |
| 4.7 | Flagship use case: streaming HTML rewriting | 🟡 sample done, not a package | `samples/HtmlRewriter`. Replaces the tokenizer idea: Microsoft.ML.Tokenizers is about 7x faster on one thread and has 25.7M downloads |

### Draft: Reddit (r/rust)

> **Title:** Bridging async Rust to .NET Task/IAsyncEnumerable: the lifetime bugs I hit (and one the compiler didn't)
>
> I wrote a proc-macro + Roslyn source generator that exposes `async fn` and `impl Stream` from Rust as
> `ValueTask<T>` and `IAsyncEnumerable<T>` in C#, with zero-copy buffers and cancellation. The write-up covers
> the parts that were hard: keeping pinned .NET memory alive exactly as long as the Rust future, making
> the completion callback fire exactly once, and a use-after-free where an unbounded `&*ptr` let the
> compiler infer `&'static T`. [link to post]
>
> Repo: https://github.com/redd34/taskferry — experimental; feedback on the unsafe code very welcome.

### Draft: Reddit (r/dotnet, r/csharp)

> **Title:** Calling async Rust from C# as ValueTask<T> / IAsyncEnumerable<T>, NativeAOT-compatible
>
> A source generator reads a manifest emitted by a Rust macro and generates SafeHandle-based classes:
> `await engine.EncodeAsync(memory, ct)` returns an `IMemoryOwner<T>` over Rust's buffer (no copy),
> `await foreach` pulls from a Rust stream with backpressure, and cancelling the token drops the Rust
> future. `dotnet build` runs cargo, and there is a template that packs a NuGet package for Linux, Alpine,
> macOS and Windows. It needs .NET 8 or newer and is experimental. The post explains the GCHandle/pinning/pooled-`IValueTaskSource` design and why the generator
> cannot emit `[LibraryImport]`. [link to post]

### Draft: Show HN

> **Title:** Show HN: Call async Rust from C# as Task and IAsyncEnumerable, zero-copy
>
> First comment: what it is in two sentences, what is verified (link TESTING.md), what is not
> (link BUGS.md), how AI was used to build it, and the most interesting bug (the `'static` inference
> use-after-free).

## 5. Name decision

The project was renamed to **Taskferry** on 2026-11-26 (it ferries Rust work across as a .NET
`Task`). The working name `tokio-dotnet` read as an official Tokio project and meant nothing to
C# developers; the original repo name `rustify` was taken on both registries.

Availability checked against the live registries on 2026-11-26:

| Name | crates.io | NuGet |
|---|---|---|
| `taskferry`, `taskferry-core`, `taskferry-macros` | free | — |
| `Taskferry`, `Taskferry.Runtime`, `Taskferry.Generator` | — | free |
| Tether (considered) | taken | taken; also a cryptocurrency brand |
| Causeway (considered) | reserved by another project | free |

Names are not reserved until something is published under them (step 1.5). Since 0.1.0 all of the Taskferry names
above are, except the bare NuGet id `Taskferry`.

## 6. Engineering deliverables for this plan

| Deliverable | Where | Verified by |
|---|---|---|
| CI on Ubuntu, macOS, Windows | `.github/workflows/ci.yml` | Green on GitHub for the 0.1.0 release |
| Crate metadata | `Cargo.toml`, `crates/*/Cargo.toml` | `cargo publish --dry-run` for the three published crates |
| NuGet packaging | `dotnet/Taskferry.Runtime`, `dotnet/Taskferry.Generator` (+ `build/*.targets`) | `dotnet pack`; a consumer using only the two `.nupkg` files built, ran and AOT-published on macOS |
| One-property consumer setup | `TaskferryCrate` | `check-docs.sh`, `check-templates.sh` |
| `dotnet new` templates | `dotnet/Taskferry.Templates` | `check-templates.sh`; the library template's workflow has not run on GitHub |
| Quick-start sample | `samples/QuickStart` | Run by `verify.sh` locally and in CI |
| Comparison table | `README.md` | Sourced from the research below |
| Blog post draft | `docs/blog/async-rust-to-dotnet.md` | Fact-checked against the code by its author; see caveat in 7.3 |

To build the packages locally: `dotnet pack dotnet/Taskferry.Runtime -c Release -o artifacts/nuget`
and the same for `dotnet/Taskferry.Generator`.

## 7. Research (2026-11-26)

Gathered from each project's README, docs and issue tracker. Items marked unverified could not be
read directly.

### 7.1 Positioning: this project is not the first

Interoptopus, BoltFFI and WeaveFFI already turn async Rust into a .NET `Task` with a
`CancellationToken`. BoltFFI and the very new UniFFISharp also expose streams as
`IAsyncEnumerable<T>`, and UniFFISharp uses a Roslyn source generator. **Do not claim "first" or
"only" anywhere.** What was found nowhere else:

- pull-based streaming with backpressure (BoltFFI documents that a full buffer drops events);
- a Rust-owned `Vec<T>` returned without a copy as `IMemoryOwner<T>` from an async call;
- `ReadOnlyMemory<T>` inputs kept pinned for the whole async call.

Interoptopus (about 500 stars, active) is the closest established alternative; BoltFFI (about 900
stars, very active) is the closest on features. csbindgen is the only C# entry in awesome-rust and
its maintainer has said async is out of scope
([issue 36](https://github.com/Cysharp/csbindgen/issues/36)).

### 7.2 Channel rules

| Channel | What the rules say |
|---|---|
| This Week in Rust | Project updates are no longer accepted by PR; editors pick them from r/rust. Articles go by PR to `draft/`. **"We don't accept articles written by LLMs."** Crate of the Week is nominated on the users forum |
| awesome-rust | Needs more than 50 stars or 2,000 crates.io downloads. Section: Development tools → FFI → C# |
| awesome-dotnet (quozd) | "Actively maintained, stable, documented, tests"; section Interoperability. The list looks stale (about 100 open PRs) |
| Show HN | Must be something people can try; excludes quickly generated one-off projects; do not ask for upvotes |
| r/rust, r/dotnet, r/csharp | **Unverified** (Reddit blocked reading). Secondhand: r/rust removes "code dumps"; use the project flair and lead with substance |
| C# Digest | No submission route found, paid placement only |
| JetBrains dotInsights | Suggestions by email to the .NET advocates team |

### 7.3 Caveat: this project was built with an AI agent

That is relevant to three of the channels above (TWiR's LLM rule, r/rust's code-dump rule, Show
HN's "quickly generated" exclusion). The blog draft in `docs/blog/` was written by an AI agent and
should be treated as raw material: rewrite it in your own words and from your own understanding
before publishing, and be upfront about how the project was built. Communities respond far better
to disclosed AI assistance plus real ownership of the code than to discovering it later.

### 7.4 Where the demand is

People who have hit this exact problem. Useful for understanding needs; reply only where the
project genuinely solves the question, and say you are the author.

| Where | Date | What they needed | State |
|---|---|---|---|
| [csbindgen #36](https://github.com/Cysharp/csbindgen/issues/36) | 2023-06 | Crossing the async boundary from Rust to C# | Closed: "can not" |
| [users.rust-lang.org thread](https://users.rust-lang.org/t/async-ffi-crate-for-c-async-calls/87946) | 2023-01 | Async calls from C# via async-ffi | Closed, no solution |
| [ScyllaDB C# driver #146](https://github.com/scylladb/csharp-rs-driver/issues/146) | 2026-05 | Hand-rolled async bridge leaks GCHandles | Open |
| [DataFusionSharp blog post](https://www.npiontko.pro/2026/04/26/rust-csharp-async-interop) | 2026-04 | Hand-built Tokio-to-Task bridge with cancellation | Author found no library |
| [Interoptopus #282](https://github.com/ralfbiedert/interoptopus/issues/282) | 2026-05 | Cancellation via tokio-util tokens instead of abort | Open |
| [Interoptopus #165](https://github.com/ralfbiedert/interoptopus/issues/165) | 2025-04 | Fewer allocations per async call | Open |
| [uniffi-bindgen-cs #165](https://github.com/NordSecurity/uniffi-bindgen-cs/issues/165) | 2026-02 | Async callbacks generate sync types | Open, unanswered |
| [wit-bindgen #1759](https://github.com/bytecodealliance/wit-bindgen/issues/1759) | 2026-10 | C# async export traps on cancel | Open |

The strongest signal is teams hand-building this bridge inside real products (ScyllaDB's C#
driver, DataFusionSharp, LanceDB). They are the natural first users and the best source of feedback.

## 8. Suggested order from here

1. ~~Decide the name and rename the repo to match.~~ Done.
2. ~~Publish to crates.io and NuGet.~~ Done: 0.1.0, 2026-12-15.
3. Publish 0.2.0 (templates, `dotnet build` runs cargo, data structs), and run the library template's workflow once
   in a real repository.
4. Rewrite the blog draft in your own voice and publish it.
5. Post to r/rust (project flair) and r/dotnet; TWiR picks project news up from r/rust.
6. Once past 50 stars or 2,000 downloads: awesome-rust PR; email dotInsights.
7. Turn `samples/HtmlRewriter` into its own NuGet package with the `taskferry-lib` template, if people ask for it (4.7).
