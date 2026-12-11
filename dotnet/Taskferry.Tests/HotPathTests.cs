using System.Text;
using Taskferry.Runtime;
using TaskferryExample;
using Xunit;

namespace Taskferry.Tests;

/// <summary>Pooled async contexts, one-shot cancellation cells, inline completion and stream fast paths.</summary>
public class HotPathTests
{
    [Fact]
    public async Task PooledContexts_10kConcurrentCalls_WithGcChurn()
    {
        using var ops = PerfOps.Create();
        using var stop = new CancellationTokenSource();
        var gcThread = new Thread(() =>
        {
            var churn = new Random(3);
            while (!stop.IsCancellationRequested)
            {
                for (int i = 0; i < 64; i++) _ = new byte[churn.Next(16, 4096)];
                GC.Collect(2, GCCollectionMode.Aggressive, blocking: true, compacting: true);
                GC.WaitForPendingFinalizers();
            }
        });
        gcThread.Start();
        try
        {
            var random = new Random(42);
            for (int round = 0; round < 3; round++)
            {
                // Mix of inline-ready (0 µs) and pending calls; each context is reused across rounds.
                var calls = new ValueTask<uint>[10_000];
                for (int i = 0; i < calls.Length; i++) calls[i] = ops.DelayedEchoAsync((uint)i, (ulong)random.Next(0, 3) * 100);
                for (int i = 0; i < calls.Length; i++) Assert.Equal((uint)i, await calls[i]);
            }
        }
        finally
        {
            stop.Cancel();
            gcThread.Join();
        }
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task ValueTask_AwaitedTwice_Throws_AndDoesNotStealAnotherCallsResult()
    {
        using var ops = PerfOps.Create();
        foreach (ulong micros in new ulong[] { 0, 500 }) // inline-completed and Tokio-completed
        {
            ValueTask<uint> first = ops.DelayedEchoAsync(1, micros);
            Assert.Equal(1u, await first);
            Assert.Throws<InvalidOperationException>(() => first.GetAwaiter().GetResult());
            await Assert.ThrowsAsync<InvalidOperationException>(async () => await first);

            // The pooled context is now serving another call: the stale copy must not observe it.
            ValueTask<uint> second = ops.DelayedEchoAsync(2, 2_000);
            Assert.ThrowsAny<InvalidOperationException>(() => first.GetAwaiter().GetResult());
            Assert.Equal(2u, await second);
        }

        ValueTask unit = ops.UnitAsync();
        await unit;
        await Assert.ThrowsAsync<InvalidOperationException>(async () => await unit);
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task ReadyFuture_CompletesSynchronously()
    {
        using var ops = PerfOps.Create();
        using var cts = new CancellationTokenSource();
        long cells = NativeMethods.Library.LiveCancelCells;
        ValueTask<uint> plain = ops.NoopAsync();
        ValueTask<uint> withToken = ops.NoopAsync(cts.Token);
        Assert.True(plain.IsCompletedSuccessfully);
        Assert.True(withToken.IsCompletedSuccessfully);
        Assert.Equal(1u, await plain);
        Assert.Equal(1u, await withToken);
        Assert.Equal(cells, NativeMethods.Library.LiveCancelCells);
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task CancellationRacingCompletion_10k_NoCrashNoLeak()
    {
        using var ops = PerfOps.Create();
        long cells = NativeMethods.Library.LiveCancelCells;
        int completed = 0, cancelled = 0;
        var random = new Random(5);
        var batch = new (ValueTask<uint> Call, CancellationTokenSource Cts, Task Cancel)[500];
        for (int round = 0; round < 20; round++)
        {
            for (int i = 0; i < batch.Length; i++)
            {
                var cts = new CancellationTokenSource();
                int spin = random.Next(0, 2_000);
                // Cancel from another thread at a random point around the call's completion.
                Task cancel = Task.Run(() =>
                {
                    Thread.SpinWait(spin);
                    cts.Cancel();
                });
                batch[i] = (ops.DelayedEchoAsync((uint)i, (ulong)random.Next(0, 3) * 20, cts.Token), cts, cancel);
            }
            for (int i = 0; i < batch.Length; i++)
            {
                try
                {
                    Assert.Equal((uint)i, await batch[i].Call);
                    completed++;
                }
                catch (OperationCanceledException e)
                {
                    Assert.Equal(batch[i].Cts.Token, e.CancellationToken);
                    cancelled++;
                }
                await batch[i].Cancel;
                batch[i].Cts.Dispose();
            }
        }
        Assert.Equal(10_000, completed + cancelled);
        Assert.Equal(0, RustTaskBridge.LiveHandles);
        Assert.Equal(cells, NativeMethods.Library.LiveCancelCells);
    }

    [Fact]
    public async Task CancelledPendingCall_ReleasesItsCell()
    {
        using var ops = PerfOps.Create();
        long cells = NativeMethods.Library.LiveCancelCells;
        using var cts = new CancellationTokenSource();
        ValueTask<uint> call = ops.DelayedEchoAsync(1, 60_000_000, cts.Token);
        Assert.Equal(cells + 1, NativeMethods.Library.LiveCancelCells);
        cts.Cancel();
        var error = await Assert.ThrowsAnyAsync<OperationCanceledException>(async () => await call);
        Assert.Equal(cts.Token, error.CancellationToken);
        Assert.True(await Poll.Until(() => NativeMethods.Library.LiveCancelCells == cells, TimeSpan.FromSeconds(5)));
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task ReadyStreamItems_AreDeliveredSynchronously()
    {
        using var ops = PerfOps.Create();
        await using var e = ops.Range(1_000).GetAsyncEnumerator();
        for (uint i = 0; i < 1_000; i++)
        {
            ValueTask<bool> next = e.MoveNextAsync();
            Assert.True(next.IsCompleted, $"item {i} was not ready synchronously");
            Assert.True(await next);
            Assert.Equal(i, e.Current);
        }
        Assert.False(await e.MoveNextAsync());
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task MixedReadyAndPendingStreamItems_StayInOrder()
    {
        using var ops = PerfOps.Create();
        uint expected = 0;
        await foreach (uint item in ops.MixedRange(2_000)) Assert.Equal(expected++, item);
        Assert.Equal(2_000u, expected);
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task BatchedStream_LongRun_EarlyBreak_NoLeak()
    {
        using var ops = PerfOps.Create();
        ulong sum = 0;
        await foreach (uint item in ops.Range(100_000)) sum += item;
        Assert.Equal(99_999ul * 100_000 / 2, sum);

        uint last = 0;
        await foreach (uint item in ops.Range(1_000_000))
        {
            last = item;
            if (item == 100) break; // mid-batch
        }
        Assert.Equal(100u, last);
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task BatchedEnumerator_DisposedWhilePulling_CompletesTheLatePullWithoutLeaking()
    {
        using var ops = StressOps.Create();
        var e = new RustBatchAsyncEnumerator<ulong, ulong, IdentityConverter<ulong>>(NativeMethods.Library, TickStream(ops, 3_600_000), default);
        ValueTask<bool> pending = e.MoveNextAsync();
        Assert.False(pending.IsCompleted);
        Assert.Equal(1, RustTaskBridge.LiveHandles);
        await e.DisposeAsync(); // drops the stream: the pending pull resolves (cancelled) and frees the buffer
        Assert.False(await pending);
        Assert.Throws<ObjectDisposedException>(() => e.MoveNextAsync());
        Assert.Equal(0, RustTaskBridge.LiveHandles);
        Assert.Equal(1ul, ops.StreamDrops());
    }

    private static unsafe nint TickStream(StressOps ops, ulong intervalMs)
    {
        string prefix = "__s_tfy_taskferry_example__StressOps__tick_stream_";
        var field = typeof(StressOps).Assembly.GetTypes()
            .Single(t => t.Name.StartsWith("__TaskferryNative", StringComparison.Ordinal))
            .GetFields(System.Reflection.BindingFlags.NonPublic | System.Reflection.BindingFlags.Static)
            .Single(f => f.Name.StartsWith(prefix, StringComparison.Ordinal));
        var open = (delegate* unmanaged[Cdecl]<nint, ulong, FfiOutcome<nint>*, void>)NativeMethods.Library.GetExport(field.Name["__s_".Length..]);
        FfiOutcome<nint> outcome = default;
        open(ops.DangerousGetHandle(), intervalMs, &outcome);
        return outcome.Unwrap();
    }

    [Fact]
    public async Task StringArguments_SmallLargeAndManyPins_RoundTrip()
    {
        using var ops = PerfOps.Create();
        string small = "héllo ✓";
        string large = string.Concat(Enumerable.Repeat("ünïcode ✓ ", 200)); // > the 512 B buffers
        int Bytes(string s) => Encoding.UTF8.GetByteCount(s);

        Assert.Equal((ulong)Bytes(small), ops.StrLen(small));
        Assert.Equal((ulong)Bytes(large), ops.StrLen(large));
        Assert.Equal(0ul, ops.StrLen(""));
        Assert.Equal((ulong)Bytes(small), await ops.StrLenAsync(small));
        Assert.Equal((ulong)Bytes(large), await ops.StrLenAsync(large));
        for (int i = 0; i < 100; i++) // reused contexts: retained buffer is reset per call
        {
            ulong expected = (ulong)(Bytes(small) + Bytes(large) + 1 + 2 + 3);
            Assert.Equal(expected, await ops.ConcatLenAsync(small, large, new byte[1], new byte[2], new byte[3]));
        }
        Assert.Throws<ArgumentNullException>(() => ops.StrLen(null!));
        Assert.Throws<ArgumentNullException>(() => ops.StrLenAsync(null!));
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }
}
