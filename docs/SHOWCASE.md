# Tokenizer showcase: taskferry + Hugging Face `tokenizers` vs Microsoft.ML.Tokenizers

This compares the Rust Hugging Face `tokenizers` crate, called from .NET through taskferry
(`TokenizerEngine` in `crates/taskferry-example/src/hf_tokenizer.rs`), with
[Microsoft.ML.Tokenizers](https://www.nuget.org/packages/Microsoft.ML.Tokenizers) (pure .NET), on the
same models and the same corpus. The harness is `samples/TokenizerShowcase`.

**Short version.** On one thread, Microsoft.ML.Tokenizers is about 7x faster per call than the HF crate.
The FFI is not the reason: a pure-Rust loop over the same crate takes 61 µs per paragraph against
70 µs through taskferry, and taskferry allocates 56 managed bytes per sync call. The cost is inside the
crate (about 130-230 KB and about 1,200 native allocations per ~300-byte paragraph with the pure-Rust
`fancy-regex` backend). With 8 or more concurrent callers on gpt2, taskferry reached about twice
ML.Tokenizers' total throughput in this run, because ML.Tokenizers' gpt2 throughput fell under
concurrency while the Rust side scaled; on BERT, ML.Tokenizers stayed ahead at every concurrency. These numbers come from one machine
with other work running on it (see below), so treat them as indicative.

## Inputs

`scripts/fetch-showcase-data.sh` downloads into `target/showcase-data/` (gitignored, never committed)
and checks SHA-256 sums:

| file | source | license |
|---|---|---|
| `gpt2/tokenizer.json` | `openai-community/gpt2` @ `607a30d7` | MIT |
| `bert-base-uncased/tokenizer.json`, `vocab.txt` | `google-bert/bert-base-uncased` @ `86b5e093` | Apache-2.0 |
| `corpus.txt` | Project Gutenberg eBook #1342, *Pride and Prejudice* | public domain in the US (Gutenberg license text kept in the file) |

The corpus is split into 2,564 paragraphs (blank-line separated, line wraps joined), 751,001 UTF-8
bytes in total. One request is one paragraph (about 290 bytes, 70 gpt2 tokens on average), or, for
batch rows, 64 paragraphs.

## What is compared

| row | what it does |
|---|---|
| taskferry `Encode` (sync) | `TokenizerEngine.Encode(string)`: HF `encode_fast`, ids returned zero-copy as `IMemoryOwner<uint>` |
| taskferry `EncodeAsync` | `EncodeAsync(ReadOnlyMemory<byte>)`: same encode on Tokio's blocking pool |
| taskferry `EncodeBatch` / `EncodeBatchAsync` | 64 paragraphs packed into one UTF-8 buffer plus end offsets; HF `encode_batch_fast` (rayon) |
| ML.Tokenizers `EncodeToIds` | gpt2: `TiktokenTokenizer.CreateForModel("gpt2")`; BERT: `BertTokenizer` on the same `vocab.txt` (lowercase, strip accents, split CJK), no special tokens |
| ML.Tokenizers in `Task.Run` / loop / `Parallel.For` | the same call offloaded to the thread pool, or looped / parallelised over a 64-paragraph batch |

No separate hand-written .NET baseline: Microsoft.ML.Tokenizers is itself pure managed code.

### Id parity

`./scripts/showcase.sh parity` compares the ids of every paragraph:

| model | identical paragraphs | tokens (taskferry / ML) |
|---|---|---|
| gpt2 | 2,564 / 2,564 | 178,084 / 178,084 |
| bert-base-uncased | 2,179 / 2,564 | 168,329 / 168,630 |

`EncodeBatch` matches `Encode` on 2,564 / 2,564 paragraphs for both models.

The BERT mismatches all come from how ML.Tokenizers' `BertTokenizer` treats some characters: it keeps
`_` inside words and drops `^`, `+`, `$` and `™`, where the Hugging Face BERT pre-tokenizer splits them
into separate tokens. With those characters removed from the corpus, the two agree on every
paragraph. The BERT rows below therefore compare two tokenizers that do almost, but not exactly, the
same work; gpt2 is the like-for-like comparison.

## Machine and versions

Apple M1 Pro (8 cores: 6 performance, 2 efficiency), 32 GB, macOS 15.7.4 (Darwin 24.6.0), .NET 9.0.7
(SDK 9.0.303, workstation GC, Arm64 RyuJIT), rustc 1.100.0, `tokenizers` 0.23.2 (`fancy-regex`,
default features off), Microsoft.ML.Tokenizers 3.0.0, BenchmarkDotNet 0.14.0. Release builds.

**Load caveat.** These runs shared the machine with other builds. The load average was 5.3 when the
throughput run started and 21.9 when it ended (8 cores); the BenchmarkDotNet run went from 17.4 to 8.4.
Later rows, and all concurrent rows, are the most affected. Re-run on an idle machine before quoting
any single number.

## Per call, one thread (BenchmarkDotNet)

`./scripts/showcase.sh bdn --quick` (ShortRun: 3 iterations, in-process). A fixed sample of 256
paragraphs (every 10th); times are per paragraph. `Allocated` is managed memory only.

| method | model | mean | ratio | managed allocated |
|---|---|---:|---:|---:|
| ML.Tokenizers `EncodeToIds` | gpt2 | 9.4 µs | 1.00 | 1,161 B |
| taskferry `Encode` | gpt2 | 70.5 µs | 7.47 | 56 B |
| taskferry `EncodeAsync` | gpt2 | 92.1 µs | 9.76 | 57 B |
| taskferry `EncodeBatch` (64 per call, rayon) | gpt2 | 29.7 µs | 3.15 | 1 B |
| ML.Tokenizers `EncodeToIds` | bert-base-uncased | 14.0 µs | 1.00 | 1,786 B |
| taskferry `Encode` | bert-base-uncased | 95.5 µs | 6.83 | 56 B |
| taskferry `EncodeAsync` | bert-base-uncased | 117.3 µs | 8.39 | 57 B |
| taskferry `EncodeBatch` (64 per call, rayon) | bert-base-uncased | 33.1 µs | 2.36 | 1 B |

`EncodeBatch` runs one call's 64 paragraphs on all cores, so its per-paragraph time is not a
single-thread cost.

Where the time goes (gpt2): a pure-Rust loop over the same crate, corpus and `encode_fast`
(no .NET, system allocator) measured 61 µs per paragraph, and `encode_batch_fast` in chunks of 64
measured 22 µs per paragraph. The remaining ~9 µs per sync call through taskferry includes the
UTF-16 to UTF-8 conversion of the `string` argument and the example library's allocation counter
(below); it was not split further.

## Throughput and latency under concurrency

`./scripts/showcase.sh throughput` (2 s per run after a warm-up pass). Closed loop: each caller sends
its next request when the previous one completes. Sync rows use dedicated threads, async rows use
`Task.Run` callers. Managed B/req is `GC.GetTotalAllocatedBytes` over the run divided by requests;
native B/req is the example cdylib's allocation counter.

### gpt2, one paragraph per request

| implementation | callers | tokens/s | mean µs | p50 µs | p99 µs | managed B/req | native B/req |
|---|---:|---:|---:|---:|---:|---:|---:|
| taskferry Encode (sync) | 1 | 1,075,456 | 64.3 | 40.0 | 347.8 | 57 | 132,772 |
| taskferry Encode (sync) | 8 | 5,003,800 | 110.8 | 62.2 | 708.2 | 57 | 133,287 |
| taskferry Encode (sync) | 64 | 4,832,983 | 816.6 | 60.6 | 14,210.3 | 63 | 166,612 |
| taskferry EncodeAsync | 1 | 831,347 | 83.4 | 58.8 | 385.8 | 184 | 133,937 |
| taskferry EncodeAsync | 8 | 3,060,733 | 181.3 | 140.0 | 746.1 | 184 | 147,989 |
| taskferry EncodeAsync | 64 | 3,659,431 | 1,214.1 | 1,087.7 | 4,612.9 | 184 | 160,690 |
| ML.Tokenizers EncodeToIds (sync) | 1 | 6,403,494 | 10.8 | 5.6 | 76.0 | 1,053 | 0 |
| ML.Tokenizers EncodeToIds (sync) | 8 | 2,230,308 | 248.5 | 107.5 | 2,703.1 | 14,991 | 0 |
| ML.Tokenizers EncodeToIds (sync) | 64 | 2,125,291 | 2,079.2 | 131.8 | 44,921.0 | 13,721 | 0 |
| ML.Tokenizers in Task.Run | 1 | 7,462,908 | 9.3 | 5.7 | 49.7 | 1,340 | 0 |
| ML.Tokenizers in Task.Run | 8 | 2,483,215 | 223.5 | 114.5 | 1,567.5 | 15,021 | 0 |
| ML.Tokenizers in Task.Run | 64 | 2,474,400 | 410.6 | 115.9 | 1,636.1 | 14,886 | 0 |

### gpt2, 64 paragraphs per request

| implementation | callers | tokens/s | mean µs | p50 µs | p99 µs | managed B/batch | native B/batch |
|---|---:|---:|---:|---:|---:|---:|---:|
| taskferry EncodeBatch (sync, rayon) | 1 | 3,609,369 | 1,202.6 | 1,031.9 | 4,229.7 | 56 | 8,420,201 |
| taskferry EncodeBatch (sync, rayon) | 8 | 5,108,956 | 6,799.8 | 4,946.2 | 35,795.1 | 56 | 8,406,544 |
| taskferry EncodeBatch (sync, rayon) | 64 | 4,862,727 | 56,974.8 | 5,396.6 | 326,143.5 | 57 | 8,406,526 |
| taskferry EncodeBatchAsync (rayon) | 1 | 3,522,180 | 1,233.2 | 1,102.2 | 4,107.3 | 192 | 8,424,985 |
| taskferry EncodeBatchAsync (rayon) | 8 | 4,755,246 | 7,306.6 | 5,416.4 | 36,022.0 | 193 | 8,425,766 |
| taskferry EncodeBatchAsync (rayon) | 64 | 4,959,422 | 56,039.1 | 5,782.4 | 292,763.6 | 194 | 8,425,767 |
| ML.Tokenizers loop (sync) | 1 | 7,926,087 | 547.8 | 539.4 | 1,222.0 | 65,782 | 0 |
| ML.Tokenizers loop (sync) | 8 | 2,465,354 | 14,093.4 | 14,036.4 | 30,453.0 | 911,064 | 0 |
| ML.Tokenizers loop (sync) | 64 | 2,124,072 | 130,688.8 | 119,715.4 | 383,623.7 | 838,843 | 0 |
| ML.Tokenizers Parallel.For | 1 | 2,574,256 | 1,688.8 | 1,697.7 | 3,358.4 | 874,652 | 0 |
| ML.Tokenizers Parallel.For | 8 | 2,159,838 | 16,079.5 | 15,303.5 | 41,236.9 | 854,807 | 0 |
| ML.Tokenizers Parallel.For | 64 | 1,918,540 | 144,198.5 | 136,836.0 | 315,193.9 | 843,568 | 0 |

### bert-base-uncased, one paragraph per request

| implementation | callers | tokens/s | mean µs | p50 µs | p99 µs | managed B/req | native B/req |
|---|---:|---:|---:|---:|---:|---:|---:|
| taskferry Encode (sync) | 1 | 771,944 | 84.9 | 53.3 | 451.2 | 57 | 231,476 |
| taskferry Encode (sync) | 8 | 4,614,330 | 113.7 | 64.0 | 724.9 | 57 | 231,747 |
| taskferry Encode (sync) | 64 | 4,556,784 | 795.8 | 63.9 | 13,981.8 | 64 | 231,747 |
| taskferry EncodeAsync | 1 | 632,457 | 103.2 | 70.5 | 473.8 | 184 | 231,727 |
| taskferry EncodeAsync | 8 | 2,766,005 | 189.7 | 142.2 | 816.8 | 184 | 232,871 |
| taskferry EncodeAsync | 64 | 3,229,341 | 1,300.4 | 1,082.4 | 5,587.4 | 183 | 232,871 |
| ML.Tokenizers EncodeToIds (sync) | 1 | 4,515,288 | 14.5 | 8.0 | 85.9 | 1,582 | 0 |
| ML.Tokenizers EncodeToIds (sync) | 8 | 3,399,292 | 140.3 | 57.1 | 2,702.6 | 23,127 | 0 |
| ML.Tokenizers EncodeToIds (sync) | 64 | 3,717,155 | 1,081.8 | 54.9 | 3,478.2 | 23,083 | 0 |
| ML.Tokenizers in Task.Run | 1 | 5,059,717 | 13.0 | 7.9 | 71.5 | 1,869 | 0 |
| ML.Tokenizers in Task.Run | 8 | 5,568,329 | 94.3 | 46.9 | 751.0 | 23,151 | 0 |
| ML.Tokenizers in Task.Run | 64 | 5,566,557 | 211.8 | 46.2 | 751.6 | 23,046 | 0 |

### bert-base-uncased, 64 paragraphs per request

| implementation | callers | tokens/s | mean µs | p50 µs | p99 µs | managed B/batch | native B/batch |
|---|---:|---:|---:|---:|---:|---:|---:|
| taskferry EncodeBatch (sync, rayon) | 1 | 2,986,263 | 1,375.4 | 1,208.5 | 4,743.0 | 56 | 14,581,385 |
| taskferry EncodeBatch (sync, rayon) | 8 | 4,143,903 | 7,922.0 | 5,603.2 | 45,508.9 | 56 | 14,572,360 |
| taskferry EncodeBatch (sync, rayon) | 64 | 4,170,498 | 62,812.4 | 5,808.7 | 328,120.5 | 57 | 14,572,361 |
| taskferry EncodeBatchAsync (rayon) | 1 | 3,005,952 | 1,365.7 | 1,230.4 | 4,471.2 | 192 | 14,593,935 |
| taskferry EncodeBatchAsync (rayon) | 8 | 3,961,261 | 8,289.8 | 6,154.8 | 41,000.3 | 193 | 14,592,072 |
| taskferry EncodeBatchAsync (rayon) | 64 | 4,097,064 | 64,097.3 | 6,508.2 | 364,593.0 | 195 | 14,592,073 |
| ML.Tokenizers loop (sync) | 1 | 5,247,270 | 784.0 | 780.2 | 1,663.1 | 98,924 | 0 |
| ML.Tokenizers loop (sync) | 8 | 4,575,938 | 7,183.1 | 7,105.2 | 15,912.9 | 1,439,851 | 0 |
| ML.Tokenizers loop (sync) | 64 | 3,833,949 | 67,760.3 | 10,798.3 | 659,312.3 | 1,441,771 | 0 |
| ML.Tokenizers Parallel.For | 1 | 4,753,766 | 864.4 | 783.8 | 1,900.6 | 1,251,668 | 0 |
| ML.Tokenizers Parallel.For | 8 | 4,390,828 | 7,475.7 | 5,000.0 | 43,178.4 | 1,427,353 | 0 |
| ML.Tokenizers Parallel.For | 64 | 3,104,683 | 83,868.3 | 20,151.7 | 664,983.8 | 1,442,172 | 0 |

## What the numbers say

- **Single-threaded per-call latency: ML.Tokenizers wins** by about 6-7x (gpt2 p50 5.6 µs vs 40 µs).
  The HF crate's own allocations dominate the Rust side; taskferry's managed cost is 56-57 bytes per
  sync call and 184 bytes per `EncodeAsync`.
- **`EncodeAsync` costs about 20 µs more than sync `Encode`** at one caller (the hop to Tokio's
  blocking pool and back, plus copying the input). It exists so a .NET thread-pool thread is not held
  for the encode, not to make one call faster.
- **Concurrency:** the Rust side scaled to about 4.7x (gpt2) and 6x (BERT) its one-caller throughput at 8
  callers. ML.Tokenizers' BERT throughput held at 3.4-5.6M tokens/s, ahead of taskferry. Here
  ML.Tokenizers' gpt2 throughput fell from 6.4M to 2.2M tokens/s from 1 to 8 callers, and its managed
  bytes per request went from about 1 KB to about 15 KB. We have not investigated why (contention in
  its shared cache is one possibility), and the rising machine load during the run is another
  candidate. Measure your own workload before relying on this.
- **Batching:** `EncodeBatch` gave the highest one-caller throughput on the Rust side (3.6M vs 1.1M
  tokens/s for gpt2). At 64 concurrent batch callers, p99 reached about 0.3 s against a p50 of about
  5.5 ms: rayon's shared pool does not schedule concurrent batches fairly. With many concurrent
  callers, per-text `Encode` / `EncodeAsync` had far better tail latency.
- **Tail latency at 64 sync callers** (14 ms p99 for taskferry `Encode`, 45 ms for ML.Tokenizers gpt2)
  mostly reflects 64 OS threads sharing 8 cores, not either tokenizer.

## Caveats

- One machine, shared with other work while measuring (see the load caveat). BenchmarkDotNet ShortRun
  has wide error bars on async rows (`EncodeAsync` ±25-50 µs).
- **Native allocation counter.** The example cdylib installs a counting global allocator
  (`stress_ops.rs`) so the harness can report native bytes. It adds a thread-local lookup and a relaxed
  atomic add per allocation. An earlier version used one shared counter; with ~1,200 allocations per
  paragraph that counter alone capped multi-threaded throughput (a pure-Rust `encode_batch_fast` went
  from 22 to 96 µs per paragraph with it), so it is now striped per thread. A production cdylib would
  not have it at all.
- **Regex backend.** The example uses `fancy-regex` (pure Rust, no C toolchain). The crate's default
  `onig` backend was not measured.
- The BERT rows are not a like-for-like comparison (see Id parity).
- `tokenizers` 1.0 is still a release candidate (1.0.0-rc.6 at the time of writing); this uses the
  newest stable release, 0.23.2. The example crate builds with Rust 1.85 (the taskferry MSRV).

## Reproduce

```sh
./scripts/showcase.sh                 # fetch data, build Release, id parity, then the throughput tables
./scripts/showcase.sh parity          # parity only (exit code 1 on an unexpected gpt2 mismatch)
./scripts/showcase.sh throughput --seconds 5
./scripts/showcase.sh bdn             # full BenchmarkDotNet run (--quick for ShortRun)
```

`dotnet/Taskferry.slnx` builds the sample, so `./scripts/verify.sh` checks that it compiles; it does
not run it (the data download is opt-in).
