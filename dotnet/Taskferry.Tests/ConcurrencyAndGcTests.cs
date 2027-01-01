using System.Buffers;
using System.Text;
using Taskferry.Runtime;
using TaskferryExample;
using Xunit;
using Xunit.Abstractions;

namespace Taskferry.Tests;

/// <summary>A WordLevel tokenizer where word <c>w{i}</c> has id <c>i + 1</c> (0 is [UNK]).</summary>
internal static class TestVocab
{
    public const int Words = 1000;

    public static readonly byte[] TokenizerJson = Encoding.UTF8.GetBytes(
        """{"version":"1.0","truncation":null,"padding":null,"added_tokens":[],"normalizer":null,"pre_tokenizer":{"type":"Whitespace"},"post_processor":null,"decoder":null,"model":{"type":"WordLevel","vocab":{"[UNK]":0,"""
        + string.Join(",", Enumerable.Range(0, Words).Select(i => $"\"w{i}\":{i + 1}"))
        + """},"unk_token":"[UNK]"}}""");

    /// <summary>Random text plus the token ids it must encode to.</summary>
    public static (byte[] Text, uint[] Ids) RandomPayload(Random random)
    {
        int[] words = Enumerable.Range(0, random.Next(1, 64)).Select(_ => random.Next(Words)).ToArray();
        return (Encoding.UTF8.GetBytes(string.Join(' ', words.Select(w => $"w{w}"))), words.Select(w => (uint)w + 1).ToArray());
    }
}

public class ConcurrencyAndGcTests
{
    [Fact]
    public void SyncCalls_RoundTrip()
    {
        using var ops = StressOps.Create();
        Assert.Equal(5, ops.Add(2, 3));
        Assert.Equal(7, ops.Echo(7));
        Assert.True(ops.Negate(false));
        Assert.False(ops.Negate(true));
        Assert.Equal("Hello, wörld ✓!", ops.Greet("wörld ✓"));

        using var engine = TokenizerEngine.Create(TestVocab.TokenizerJson);
        using IMemoryOwner<uint> ids = engine.Encode("w0 w41 nope");
        Assert.Equal(new uint[] { 1, 42, 0 }, ids.Memory.ToArray());
        Assert.Equal("w0 w41", engine.Decode([1, 42]));
    }

    [Fact]
    public async Task GcCompactionTorture_10kConcurrentEncodes()
    {
        using var engine = TokenizerEngine.Create(TestVocab.TokenizerJson);
        long buffersBefore = NativeMethods.Library.LiveBuffers;
        var random = new Random(1234);

        using var stop = new CancellationTokenSource();
        var gcThread = new Thread(() =>
        {
            while (!stop.IsCancellationRequested)
            {
                GC.Collect(2, GCCollectionMode.Aggressive, blocking: true, compacting: true);
                GC.WaitForPendingFinalizers();
            }
        });
        gcThread.Start();

        try
        {
            var calls = new (ValueTask<IMemoryOwner<uint>> Task, uint[] Expected)[10_000];
            for (int i = 0; i < calls.Length; i++)
            {
                // Fresh, unpinned heap arrays: the GC is free to move them unless the bridge pins correctly.
                (byte[] text, uint[] expected) = TestVocab.RandomPayload(random);
                calls[i] = (engine.EncodeAsync(text), expected);
            }

            foreach (var (task, expected) in calls)
            {
                using IMemoryOwner<uint> owner = await task;
                Assert.True(owner.Memory.Span.SequenceEqual(expected), "corrupted token ids");
            }
        }
        finally
        {
            stop.Cancel();
            gcThread.Join();
        }

        Assert.Equal(0, RustTaskBridge.LiveHandles);
        Assert.Equal(buffersBefore, NativeMethods.Library.LiveBuffers);
    }

    /// <summary>
    /// 10,000 calls parked on a Rust gate, so all of them (and their pinned inputs) are in
    /// flight at once while another thread runs compacting gen-2 GCs. Only then is the gate
    /// opened and every checksum Rust computed from the pinned memory compared.
    /// </summary>
    [Fact]
    public async Task GcCompactionTorture_10kCallsPendingAtOnce()
    {
        const int Calls = 10_000;
        const int MinGen2DuringPending = 25;
        using var gate = Gate.Create();
        long handlesBefore = RustTaskBridge.LiveHandles;
        var random = new Random(1234);

        var calls = new (ValueTask<ulong> Task, ulong Expected)[Calls];
        long totalBytes = 0, largeCalls = 0;
        for (int i = 0; i < calls.Length; i++)
        {
            // Mostly small, every 10th >= 64 KB, every 100th 1 MB: ~170 MB pinned in total.
            int size = i % 100 == 0 ? 1 << 20 : i % 10 == 0 ? (64 << 10) + random.Next(4096) : random.Next(0, 4096);
            byte[] data = new byte[size];
            random.NextBytes(data);
            totalBytes += size;
            if (size >= 64 << 10) largeCalls++;
            // Garbage between payloads: a compacting GC must slide the survivors to reclaim it.
            _ = new byte[random.Next(16, 2048)];
            calls[i] = (gate.ChecksumWhenOpenAsync(data), Fnv1a(data));
        }

        Assert.True(await Poll.Until(() => gate.InFlight() == Calls, TimeSpan.FromSeconds(30)),
            $"only {gate.InFlight()} of {Calls} calls reached the gate");
        Assert.DoesNotContain(calls, c => c.Task.IsCompleted);
        Assert.Equal(handlesBefore + Calls, RustTaskBridge.LiveHandles);

        int gen2Before = GC.CollectionCount(2);
        using var stop = new CancellationTokenSource();
        var gcThread = new Thread(() =>
        {
            var churn = new Random(7);
            while (!stop.IsCancellationRequested)
            {
                for (int i = 0; i < 64; i++) _ = new byte[churn.Next(16, 8192)];
                GC.Collect(2, GCCollectionMode.Aggressive, blocking: true, compacting: true);
                GC.WaitForPendingFinalizers();
            }
        });
        gcThread.Start();

        int gen2WhilePending;
        try
        {
            Assert.True(await Poll.Until(() => GC.CollectionCount(2) - gen2Before >= MinGen2DuringPending, TimeSpan.FromSeconds(60)),
                $"only {GC.CollectionCount(2) - gen2Before} gen-2 GCs ran");
            gen2WhilePending = GC.CollectionCount(2) - gen2Before;
            // Still all parked: every compaction above happened while Rust held the raw pointers.
            Assert.Equal((ulong)Calls, gate.InFlight());
            Assert.DoesNotContain(calls, c => c.Task.IsCompleted);

            gate.Open(); // the GC thread keeps running while callbacks fire and pins are released
            for (int i = 0; i < calls.Length; i++)
            {
                Assert.True(calls[i].Expected == await calls[i].Task, $"call {i}: Rust read corrupted input");
            }
        }
        finally
        {
            stop.Cancel();
            gcThread.Join();
        }

        _output.WriteLine($"{Calls} calls ({largeCalls} >= 64 KB, {totalBytes / (1 << 20)} MB pinned), " +
            $"{gen2WhilePending} gen-2 compacting GCs while all were pending");
        // Two independent leak signals: .NET GCHandles, and Rust's own count of live call futures.
        Assert.Equal(handlesBefore, RustTaskBridge.LiveHandles);
        Assert.Equal(0ul, gate.InFlight());
    }

    /// <summary>
    /// Disposing the .NET handle while 500 calls are parked must not drop the Rust struct
    /// (each call holds an Arc clone); the struct drops exactly once, after the last call.
    /// </summary>
    [Fact]
    public async Task MidFlightDispose_500PendingCalls_KeepRustStateAlive()
    {
        ulong dropsBefore = Gate.Drops();
        var gate = Gate.Create();
        var random = new Random(99);
        var calls = new (ValueTask<ulong> Task, ulong Expected)[500];
        for (int i = 0; i < calls.Length; i++)
        {
            byte[] data = new byte[random.Next(0, 8192)];
            random.NextBytes(data);
            calls[i] = (gate.ChecksumWhenOpenAsync(data), Fnv1a(data));
        }
        Assert.True(await Poll.Until(() => gate.InFlight() == 500, TimeSpan.FromSeconds(10)));

        gate.Dispose();
        Assert.Throws<ObjectDisposedException>(() => gate.InFlight());
        await Task.Delay(50); // give a wrongly freed struct time to show up in the drop counter
        Assert.Equal(dropsBefore, Gate.Drops());
        Assert.DoesNotContain(calls, c => c.Task.IsCompleted);

        Gate.OpenAll(); // the handle is gone, so release it through the static switch
        for (int i = 0; i < calls.Length; i++)
        {
            Assert.True(calls[i].Expected == await calls[i].Task, $"call {i}: wrong checksum");
        }
        // The last Arc clone goes when the last Tokio task is torn down, which can trail its completion callback;
        // the bound only has to tell "soon" from "never".
        Assert.True(await Poll.Until(() => Gate.Drops() == dropsBefore + 1, TimeSpan.FromSeconds(30)),
            $"Rust struct dropped {Gate.Drops() - dropsBefore} times after the last call");
        await Task.Delay(20);
        Assert.Equal(dropsBefore + 1, Gate.Drops());
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task Continuations_DoNotRunOnTokioWorkers()
    {
        using var gate = Gate.Create();
        ValueTask<ulong> task = gate.ChecksumWhenOpenAsync(new byte[16]);
        Assert.True(await Poll.Until(() => gate.InFlight() == 1, TimeSpan.FromSeconds(5)));
        // The task is provably still pending when we start awaiting it, so the continuation
        // must be scheduled by the Rust callback (on a Tokio worker), not run inline here.
        Assert.False(task.IsCompleted);
        _ = Task.Run(async () =>
        {
            await Task.Delay(20);
            gate.Open();
        });
        // ConfigureAwait(false): skip xUnit's SynchronizationContext so the continuation runs
        // wherever the TaskCompletionSource schedules it. An inlined continuation would run on
        // the Tokio worker that invoked the callback, which is not a ThreadPool thread.
#pragma warning disable xUnit1030 // deliberate: the test is about where the continuation runs
        await task.ConfigureAwait(false);
#pragma warning restore xUnit1030
        Assert.True(Thread.CurrentThread.IsThreadPoolThread, $"continuation ran on '{Thread.CurrentThread.Name}'");
    }

    private readonly ITestOutputHelper _output;

    public ConcurrencyAndGcTests(ITestOutputHelper output) => _output = output;

    /// <summary>Same as <c>fnv1a</c> in stress_ops.rs: FNV-1a 64 over <c>len (u64 LE) || data</c>.</summary>
    internal static ulong Fnv1a(ReadOnlySpan<byte> data)
    {
        ulong hash = 0xcbf29ce484222325;
        Span<byte> len = stackalloc byte[8];
        BitConverter.TryWriteBytes(len, (ulong)data.Length);
        foreach (byte b in len) hash = (hash ^ b) * 0x100000001b3;
        foreach (byte b in data) hash = (hash ^ b) * 0x100000001b3;
        return hash;
    }
}

internal static class Poll
{
    /// <summary>Polls <paramref name="condition"/> about every millisecond until it holds or the timeout passes.</summary>
    public static async Task<bool> Until(Func<bool> condition, TimeSpan timeout)
    {
        var elapsed = System.Diagnostics.Stopwatch.StartNew();
        while (!condition())
        {
            if (elapsed.Elapsed > timeout) return false;
            await Task.Delay(1);
        }
        return true;
    }
}
