# HtmlRewriter: Cloudflare's HTMLRewriter for .NET

Rewrite HTML while it streams, without building a DOM, using the Rust crate
[`lol_html`](https://github.com/cloudflare/lol-html) through Taskferry. For ASP.NET Core response rewriting,
proxies and crawlers.

```csharp
using var rules = HtmlRules.Create();            // build once, share between requests
rules.SetAttribute("img", "loading", "lazy");
rules.RewriteAttribute("a[href]", "href", href => "https://proxy.example" + href);
rules.Append("head", "<script src=\"/analytics.js\" defer></script>");
rules.Remove(".ad");

await rules.RewriteAsync(source, destination, cancellationToken);   // Stream to Stream
```

Lower level: `HtmlRewriter.Create(rules)`, then `Write(ReadOnlySpan<byte>)` per chunk and `End()`. Both return an
`IMemoryOwner<byte>` over Rust's own buffer; dispose it.

| Path | What it is |
|---|---|
| [`native/src/lib.rs`](native/src/lib.rs) | The whole Rust side: an example of `#[dotnet_export]` |
| [`RewriteExtensions.cs`](RewriteExtensions.cs) | Hand-written stream-to-stream helper |
| [`Program.cs`](Program.cs) | Console demo |
| [`aspnet/`](aspnet/Program.cs) | Minimal ASP.NET Core response rewriting |
| [`bench/`](bench/Program.cs) | Comparison with AngleSharp and HtmlAgilityPack |

## Run it

Needs Rust 1.85+ and the .NET 10 SDK. `dotnet run` builds the Rust crate too.

```sh
cd samples/HtmlRewriter
dotnet run -c Release
dotnet run -c Release --project aspnet

bench/fetch-corpus.sh                                  # about 15 MB, SHA-256 checked, gitignored
dotnet run -c Release --project bench -- check
dotnet run -c Release --project bench -- bench         # several minutes
```

## Things to know

- Input is treated as UTF-8.
- Values are HTML source text in both directions: a `RewriteAttribute` delegate sees `a=1&amp;b=2`, not
  `a=1&b=2`, and only `"` is escaped on the way back. Escape what you insert.
- `lol_html` reads `<noscript>` content as text, as a browser with scripting on does, so rules do not match
  inside it. AngleSharp (by default) and HtmlAgilityPack do match there.
- A selector sees only what has streamed past: no sibling-after or `:has` selectors. An unsupported selector
  throws `RustFfiException` when the rule is added.
- `HtmlRules` is safe to share; an `HtmlRewriter` handles one document on one thread at a time.
- If you need to query or restructure a document, use a DOM library.

## Benchmark

Apple M4 Max (16 cores, 64 GB), macOS, .NET 10 (SDK 11.0.101, runtime 10.0.16), Rust 1.100.1, lol_html 3.0.3,
AngleSharp 1.11.3, HtmlAgilityPack 1.13.2, one thread, Workstation GC, 2026-12-23. Load average 7 to 10 from
other programs, so treat differences of 10-20% as noise. All three read the page from a stream in reads of at
most 16 KB and write to a stream; the DOM libraries parse, apply the same change, and serialize. Each row is its
own process. Cells are **Taskferry / AngleSharp / HtmlAgilityPack**.

- `static`: add `loading="lazy"` to every `img` and `rel="nofollow"` to every `a[href]`
- `func`: pass every `a[href]` and `img[src]` through a .NET `Func<string, string>`
- `script`: add a `<script>` to `head`

| Page | Task | ms per document | Managed KB per document | First output byte, µs | Peak RSS, MB |
|---|---|---|---|---|---|
| 101 B | static | 0.0023 / 0.0047 / 0.0030 | 0.3 / 24 / 19 | 2 / 4 / 3 | 41 / 59 / 53 |
| 101 B | func | 0.0027 / 0.0047 / 0.0031 | 0.5 / 24 / 19 | 2 / 4 / 3 | 41 / 59 / 53 |
| 101 B | script | 0.0018 / 0.0051 / 0.0026 | 0.3 / 24 / 17 | 1 / 5 / 2 | 40 / 59 / 53 |
| 19 KB | static | 0.052 / 0.270 / 0.236 | 0.3 / 296 / 703 | 39 / 186 / 171 | 41 / 68 / 64 |
| 19 KB | func | 0.059 / 0.269 / 0.243 | 8 / 296 / 701 | 44 / 188 / 176 | 41 / 68 / 64 |
| 19 KB | script | 0.033 / 0.242 / 0.222 | 0.3 / 292 / 688 | 28 / 174 / 152 | 41 / 68 / 64 |
| 181 KB | static | 0.46 / 1.76 / 2.69 | 0.9 / 1,692 / 4,661 | 20 / 1,168 / 1,528 | 41 / 73 / 74 |
| 181 KB | func | 0.63 / 1.66 / 2.67 | 174 / 1,713 / 4,681 | 24 / 1,133 / 1,553 | 43 / 74 / 74 |
| 181 KB | script | 0.19 / 1.53 / 2.50 | 0.9 / 1,590 / 4,516 | 12 / 1,080 / 1,207 | 41 / 74 / 74 |
| 1.8 MB | static | 4.9 / 42 / 66 | 7 / 16,345 / 46,794 | 23 / 35,714 / 55,790 | 43 / 139 / 158 |
| 1.8 MB | func | 5.9 / 33 / 58 | 1,763 / 16,803 / 47,245 | 24 / 29,923 / 57,471 | 51 / 134 / 161 |
| 1.8 MB | script | 2.0 / 27 / 60 | 7 / 15,544 / 45,704 | 14 / 23,399 / 59,196 | 42 / 124 / 162 |
| 12.6 MB | static | 50 / 387 / 829 | 50 / 146,553 / 428,390 | 44 / 364,827 / 639,682 | 55 / 466 / 803 |
| 12.6 MB | func | 67 / 388 / 803 | 15,862 / 147,787 / 423,074 | 52 / 368,854 / 669,770 | 64 / 467 / 697 |
| 12.6 MB | script | 17 / 320 / 678 | 49 / 135,934 / 407,573 | 17 / 295,814 / 529,204 | 54 / 473 / 681 |

A process that only loads the page peaks at 39 MB (49 MB for the 12.6 MB page).

Throughput, Taskferry over the other library:

| Page | vs AngleSharp: static / func / script | vs HtmlAgilityPack: static / func / script |
|---|---|---|
| 101 B | 2.1x / 1.8x / 2.8x | 1.3x / 1.2x / 1.4x |
| 19 KB | 5.2x / 4.6x / 7.2x | 4.6x / 4.1x / 6.6x |
| 181 KB | 3.8x / 2.6x / 8.2x | 5.8x / 4.2x / 13x |
| 1.8 MB | 8.7x / 5.6x / 14x | 14x / 9.8x / 31x |
| 12.6 MB | 7.8x / 5.8x / 19x | 17x / 12x / 39x |

Where the advantage is small:

- **Very small documents.** On 101 bytes, HtmlAgilityPack is nearly as fast (1.2x to 1.4x) and AngleSharp is
  within 3x: creating a rewriter for each document dominates. Taskferry still allocates far less.
- **A delegate on a link-heavy page.** 2.6x over AngleSharp on the 181 KB page: each call costs about 0.3 µs
  and two strings.
- **Process memory on ordinary pages** differs by less than 2x in total (41 vs 74 MB), because the .NET
  runtime is most of it. The large ratios are in managed allocation: at least 9x less with a delegate, and
  over 900x less for `static` and `script` on pages of 19 KB or more.

The first byte is CPU time with the whole input already available. Over a network the DOM libraries also wait
for the last byte of the response.

HtmlAgilityPack runs with `OptionCheckSyntax = false`; with its default, loading the 12.6 MB page took 33 s
instead of 0.7 s. Not measured: many documents in parallel, Server GC, ASP.NET under load, other platforms.

`check` re-parses every output with AngleSharp and compares links, images, head scripts, element count and body
text. Taskferry matches AngleSharp on all of them, apart from `<noscript>` images (excluded, see above).
HtmlAgilityPack's output has one element fewer on the 12.6 MB page, so `check` reports 3 differences and
exits with 1.

Corpus: the 101-byte page is built into the benchmark. The others are downloaded by the script (SHA-256
checked) and are not part of this repository: the Python 3.12.0 `colorsys` docs (19 KB, PSF License), the
Wikipedia articles "Taskbar" (181 KB) and "List of Falcon 9 and Falcon Heavy launches" (1.8 MB) from the
Wayback Machine (CC BY-SA 4.0), and W3C HTML 5.2 (12.6 MB, W3C Document License).
