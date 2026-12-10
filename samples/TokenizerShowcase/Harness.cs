using System.Diagnostics;
using System.Runtime;
using System.Runtime.InteropServices;
using System.Buffers;

namespace TokenizerShowcase;

/// <summary>
/// One way of serving a request. Index <c>i</c> is a paragraph (or, for batch implementations, a
/// chunk of <see cref="Harness.BatchSize"/> paragraphs); the result is the number of token ids.
/// Exactly one of <paramref name="Sync"/> / <paramref name="Async"/> is set.
/// </summary>
public sealed record Impl(string Name, Func<Workload, int, int>? Sync = null, Func<Workload, int, ValueTask<int>>? Async = null);

public static class Harness
{
    public const int BatchSize = 64;
    private static readonly int[] Callers = [1, 8, 64];

    /// <summary>One request = one corpus paragraph.</summary>
    public static readonly Impl[] PerText =
    [
        new("taskferry Encode (sync)", Sync: (w, i) =>
        {
            using IMemoryOwner<uint> ids = w.Rust.Encode(w.Texts[i]);
            return ids.Memory.Length;
        }),
        new("taskferry EncodeAsync", Async: async (w, i) =>
        {
            using IMemoryOwner<uint> ids = await w.Rust.EncodeAsync(w.Utf8[i]).ConfigureAwait(false);
            return ids.Memory.Length;
        }),
        new("ML.Tokenizers EncodeToIds (sync)", Sync: (w, i) => w.Ml(w.Texts[i]).Count),
        new("ML.Tokenizers in Task.Run", Async: async (w, i) =>
        {
            string text = w.Texts[i];
            return await Task.Run(() => w.Ml(text).Count).ConfigureAwait(false);
        }),
    ];

    /// <summary>One request = one <see cref="TextBatch"/> of <see cref="BatchSize"/> paragraphs.</summary>
    public static readonly Impl[] PerBatch =
    [
        new("taskferry EncodeBatch (sync, rayon)", Sync: (w, i) =>
        {
            TextBatch b = w.Batches[i];
            using IMemoryOwner<uint> ids = w.Rust.EncodeBatch(b.Utf8, b.Ends);
            return ids.Memory.Length - b.Count;
        }),
        new("taskferry EncodeBatchAsync (rayon)", Async: async (w, i) =>
        {
            TextBatch b = w.Batches[i];
            using IMemoryOwner<uint> ids = await w.Rust.EncodeBatchAsync(b.Utf8, b.Ends).ConfigureAwait(false);
            return ids.Memory.Length - b.Count;
        }),
        new("ML.Tokenizers loop (sync)", Sync: (w, i) =>
        {
            int tokens = 0;
            int first = i * BatchSize, end = Math.Min(first + BatchSize, w.Texts.Length);
            for (int k = first; k < end; k++) tokens += w.Ml(w.Texts[k]).Count;
            return tokens;
        }),
        new("ML.Tokenizers Parallel.For", Sync: (w, i) =>
        {
            int tokens = 0;
            int first = i * BatchSize, end = Math.Min(first + BatchSize, w.Texts.Length);
            Parallel.For(first, end, k => Interlocked.Add(ref tokens, w.Ml(w.Texts[k]).Count));
            return tokens;
        }),
    ];

    public static void PrintMachine()
    {
        Console.WriteLine($"# {RuntimeInformation.OSDescription} {RuntimeInformation.OSArchitecture}, " +
            $"{Environment.ProcessorCount} logical CPUs, {RuntimeInformation.FrameworkDescription}, " +
            $"{(GCSettings.IsServerGC ? "server" : "workstation")} GC");
    }

    /// <summary>Compares the taskferry ids with Microsoft.ML.Tokenizers' on every paragraph; returns the mismatch count.</summary>
    public static int Parity(Workload w)
    {
        int mismatched = 0;
        long tokens = 0;
        for (int i = 0; i < w.Texts.Length; i++)
        {
            using IMemoryOwner<uint> owner = w.Rust.Encode(w.Texts[i]);
            ReadOnlySpan<uint> rust = owner.Memory.Span;
            IReadOnlyList<int> ml = w.Ml(w.Texts[i]);
            tokens += rust.Length;
            int at = FirstDifference(rust, ml);
            if (at < 0) continue;
            if (++mismatched <= 3)
            {
                Console.WriteLine($"  mismatch in paragraph {i} at id {at}: taskferry [{Window(rust.ToArray(), at)}] " +
                    $"vs ML [{Window(ml.Select(x => (uint)x).ToArray(), at)}]; text: \"{Snippet(w.Texts[i])}\"");
            }
        }
        long mlTokens = w.Texts.Sum(t => (long)w.Ml(t).Count);
        Console.WriteLine($"parity: {w.Texts.Length - mismatched}/{w.Texts.Length} paragraphs produce identical ids " +
            $"(taskferry {tokens:N0} tokens, ML.Tokenizers {mlTokens:N0}; exact parity " +
            $"{(w.ExpectExactParity ? "expected" : "not expected")})");

        // EncodeBatch must agree with Encode exactly (same tokenizer).
        int batchMismatched = 0;
        for (int b = 0; b < w.Batches.Length; b++)
        {
            TextBatch batch = w.Batches[b];
            using IMemoryOwner<uint> owner = w.Rust.EncodeBatch(batch.Utf8, batch.Ends);
            for (int i = 0; i < batch.Count; i++)
            {
                using IMemoryOwner<uint> single = w.Rust.Encode(w.Texts[b * BatchSize + i]);
                if (!TextBatch.Ids(owner.Memory.Span, batch.Count, i).SequenceEqual(single.Memory.Span)) batchMismatched++;
            }
        }
        Console.WriteLine($"EncodeBatch vs Encode: {w.Texts.Length - batchMismatched}/{w.Texts.Length} identical");
        return batchMismatched + (w.ExpectExactParity ? mismatched : 0);
    }

    public static async Task Throughput(Workload w, double seconds)
    {
        Console.WriteLine();
        Console.WriteLine("| implementation | callers | tokens/s | mean µs/req | p50 µs | p99 µs | managed B/req | native B/req |");
        Console.WriteLine("|---|---:|---:|---:|---:|---:|---:|---:|");
        foreach (Impl impl in PerText)
        {
            await Measure(w, impl, w.Texts.Length, seconds);
        }
        Console.WriteLine();
        Console.WriteLine($"Batches of {BatchSize} paragraphs (one request = one batch):");
        Console.WriteLine();
        Console.WriteLine("| implementation | callers | tokens/s | mean µs/batch | p50 µs | p99 µs | managed B/batch | native B/batch |");
        Console.WriteLine("|---|---:|---:|---:|---:|---:|---:|---:|");
        foreach (Impl impl in PerBatch)
        {
            await Measure(w, impl, w.Batches.Length, seconds);
        }
    }

    /// <summary>Warm-up pass, then closed-loop runs (each caller issues its next request when the previous completes).</summary>
    private static async Task Measure(Workload w, Impl impl, int units, double seconds)
    {
        Stats warm = await Run(w, impl, units, callers: 1, requests: units);
        double perRequest = warm.ElapsedSeconds / units;
        foreach (int callers in Callers)
        {
            int parallel = Math.Min(callers, Environment.ProcessorCount);
            int requests = (int)Math.Max(units, seconds / perRequest * parallel);
            Stats s = await Run(w, impl, units, callers, requests);
            Console.WriteLine($"| {impl.Name} | {callers} | {s.Tokens / s.ElapsedSeconds:N0} | {s.Mean:N1} | {s.P50:N1} | {s.P99:N1} | " +
                $"{s.ManagedBytes / (double)requests:N0} | {s.NativeBytes / (double)requests:N0} |");
        }
    }

    private sealed record Stats(double ElapsedSeconds, long Tokens, double Mean, double P50, double P99, long ManagedBytes, long NativeBytes);

    private static async Task<Stats> Run(Workload w, Impl impl, int units, int callers, int requests)
    {
        long[] latency = new long[requests];
        long tokens = 0;
        int next = -1;
        GC.Collect();
        GC.WaitForPendingFinalizers();
        long managed0 = GC.GetTotalAllocatedBytes(precise: true);
        ulong native0 = Native.AllocatedBytes();
        long start = Stopwatch.GetTimestamp();
        if (impl.Sync is { } sync)
        {
            // Dedicated threads: a blocked caller must not wait on thread-pool injection.
            var threads = new Thread[callers];
            for (int c = 0; c < callers; c++)
            {
                threads[c] = new Thread(() =>
                {
                    long local = 0;
                    int i;
                    while ((i = Interlocked.Increment(ref next)) < requests)
                    {
                        long t = Stopwatch.GetTimestamp();
                        local += sync(w, i % units);
                        latency[i] = Stopwatch.GetTimestamp() - t;
                    }
                    Interlocked.Add(ref tokens, local);
                });
                threads[c].Start();
            }
            foreach (Thread t in threads) t.Join();
        }
        else
        {
            var callerTasks = new Task[callers];
            for (int c = 0; c < callers; c++)
            {
                callerTasks[c] = Task.Run(async () =>
                {
                    long local = 0;
                    int i;
                    while ((i = Interlocked.Increment(ref next)) < requests)
                    {
                        long t = Stopwatch.GetTimestamp();
                        local += await impl.Async!(w, i % units).ConfigureAwait(false);
                        latency[i] = Stopwatch.GetTimestamp() - t;
                    }
                    Interlocked.Add(ref tokens, local);
                });
            }
            await Task.WhenAll(callerTasks).ConfigureAwait(false);
        }
        double elapsed = Stopwatch.GetElapsedTime(start).TotalSeconds;
        long managed = GC.GetTotalAllocatedBytes(precise: true) - managed0;
        long native = (long)(Native.AllocatedBytes() - native0);
        Array.Sort(latency);
        double us = 1e6 / Stopwatch.Frequency;
        return new Stats(elapsed, tokens, latency.Average() * us, latency[requests / 2] * us,
            latency[Math.Min(requests - 1, (int)(requests * 0.99))] * us, managed, native);
    }

    private static int FirstDifference(ReadOnlySpan<uint> rust, IReadOnlyList<int> ml)
    {
        int n = Math.Min(rust.Length, ml.Count);
        for (int k = 0; k < n; k++)
        {
            if (rust[k] != (uint)ml[k]) return k;
        }
        return rust.Length == ml.Count ? -1 : n;
    }

    private static string Window(uint[] ids, int at) =>
        string.Join(", ", ids.Skip(Math.Max(0, at - 2)).Take(5));

    private static string Snippet(string text) => text.Length <= 80 ? text : text[..80] + "...";
}
