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

Apple M4 Max (16 cores), macOS, .NET 10, Rust 1.100.1, one thread, 2026-12-23. The machine was shared and
busy (load average 6 to 11), so treat small differences as noise. All three read the page from a stream in
16 KB reads and write to a stream; the DOM libraries parse, apply the same change, and serialize. Each row is
its own process. Cells are **Taskferry / AngleSharp 1.11.3 / HtmlAgilityPack 1.13.2**.

- `static`: add `loading="lazy"` to every `img` and `rel="nofollow"` to every `a[href]`
- `func`: pass every `a[href]` and `img[src]` through a .NET `Func<string, string>`
- `script`: append a `<script>` to `head`

| Page | Task | ms per document | Managed KB per document | First output byte, µs | Peak RSS, MB |
|---|---|---|---|---|---|
| 19 KB | static | 0.060 / 0.296 / 0.294 | 0.3 / 294 / 703 | 47 / 224 / 218 | 41 / 68 / 64 |
| 19 KB | func | 0.071 / 0.298 / 0.299 | 8 / 297 / 701 | 54 / 222 / 222 | 41 / 68 / 64 |
| 19 KB | script | 0.040 / 0.288 / 0.273 | 0.3 / 292 / 688 | 34 / 212 / 188 | 41 / 68 / 64 |
| 181 KB | static | 0.58 / 2.07 / 3.37 | 0.9 / 1,694 / 4,661 | 26 / 1,402 / 2,147 | 41 / 73 / 74 |
| 181 KB | func | 0.73 / 2.06 / 3.27 | 174 / 1,716 / 4,681 | 27 / 1,430 / 1,904 | 43 / 74 / 74 |
| 181 KB | script | 0.23 / 1.87 / 3.00 | 0.9 / 1,596 / 4,516 | 15 / 1,292 / 1,390 | 41 / 74 / 74 |
| 1.8 MB | static | 4.7 / 39 / 66 | 7 / 16,320 / 46,795 | 24 / 36,755 / 59,831 | 43 / 139 / 169 |
| 1.8 MB | func | 6.9 / 32 / 66 | 1,763 / 16,738 / 47,244 | 30 / 27,493 / 59,133 | 52 / 136 / 162 |
| 1.8 MB | script | 2.6 / 33 / 63 | 7 / 15,563 / 45,704 | 15 / 26,950 / 55,920 | 43 / 124 / 167 |
| 12.6 MB | static | 49 / 455 / 873 | 50 / 146,556 / 428,389 | 41 / 437,158 / 694,899 | 55 / 469 / 803 |
| 12.6 MB | func | 65 / 452 / 741 | 15,862 / 147,806 / 423,073 | 52 / 388,817 / 625,844 | 65 / 470 / 736 |
| 12.6 MB | script | 17 / 316 / 688 | 49 / 135,927 / 407,574 | 17 / 288,368 / 582,826 | 54 / 458 / 712 |

A process that only loads the page peaks at 39 MB (49 MB for the 12.6 MB page).

Against AngleSharp:

- **Throughput:** 3.6x to 9x with static rules, 2.8x to 7x with a delegate, 7x to 18x for head injection. The
  smallest gap is the delegate task on the 181 KB page (2.8x): each call costs about 0.3 µs and two strings.
- **Managed memory:** at least 9x less with a delegate, hundreds of times less without.
- **First byte** is CPU time with the whole input already available. Over a network the DOM libraries also wait
  for the last byte of the response.

HtmlAgilityPack runs with `OptionCheckSyntax = false`; with its default, loading the 12.6 MB page takes 33 s
instead of 0.7 s. Not measured: documents under 19 KB, many documents in parallel, Server GC, other platforms.

`check` re-parses every output with AngleSharp and compares links, images, head scripts, element count and body
text. Taskferry matches AngleSharp on all of them, apart from `<noscript>` images (excluded, see above).
HtmlAgilityPack's output has one element fewer on the 12.6 MB page, so `check` reports 3 differences and
exits with 1.

Pages: Python 3.12.0 `colorsys` docs (PSF License), two Wikipedia articles from the Wayback Machine
(CC BY-SA 4.0) and W3C HTML 5.2 (W3C Document License). The script downloads them; they are not part of this
repository.
