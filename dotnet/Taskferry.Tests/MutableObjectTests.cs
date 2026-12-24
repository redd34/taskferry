using System.Diagnostics;
using Taskferry.Runtime;
using TaskferryExample;
using Xunit;

namespace Taskferry.Tests;

/// <summary><c>#[dotnet_export(mutable)]</c> objects: <c>&amp;mut self</c> methods behind a lock (mutable_ops.rs).</summary>
public class MutableObjectTests
{
    [Fact]
    public void SyncMutation_IsVisibleToLaterCalls()
    {
        using var tally = Tally.Create();
        Assert.Equal(1, tally.Push(1));
        Assert.Equal(3, tally.Push(2));
        Assert.Equal(6, tally.Push(3));
        Assert.Equal(6, tally.Total());
        Assert.Equal(3u, tally.Count());
        using var values = tally.Values();
        Assert.Equal([1L, 2L, 3L], values.Memory.ToArray());
    }

    [Fact]
    public async Task AsyncMutation_AndAsyncSharedAccess()
    {
        using var tally = Tally.Create();
        Assert.Equal(5, await tally.PushLaterAsync(5, 10));
        Assert.Equal(12, await tally.PushLaterAsync(7, 0));
        Assert.Equal(12, await tally.TotalLaterAsync(5));
        Assert.Equal(2u, tally.Count());
    }

    [Fact]
    public async Task ConcurrentSyncAndAsyncCallers_NeverLoseAnUpdate()
    {
        const int Threads = 8, PerThread = 250, AsyncCalls = 2000;
        using var tally = Tally.Create();
        var asyncCalls = Enumerable.Range(1, AsyncCalls)
            .Select(i => tally.PushLaterAsync(i, 0).AsTask())
            .ToArray();
        var threads = Enumerable.Range(0, Threads)
            .Select(t => Task.Run(() =>
            {
                for (int i = 1; i <= PerThread; i++)
                {
                    tally.Push(i);
                    _ = tally.Total();
                }
            }))
            .ToArray();
        await Task.WhenAll(asyncCalls.Concat(threads));

        long expected = (long)AsyncCalls * (AsyncCalls + 1) / 2 + (long)Threads * PerThread * (PerThread + 1) / 2;
        Assert.Equal(expected, tally.Total());
        Assert.Equal((uint)(AsyncCalls + Threads * PerThread), tally.Count());
        // Every async call saw its own update applied on top of all earlier ones.
        Assert.Equal(AsyncCalls, asyncCalls.Select(t => t.Result).Distinct().Count());
    }

    [Fact]
    public async Task DisposeMidFlight_KeepsTheObjectAliveUntilPendingCallsFinish()
    {
        long before = MutableFunctions.LiveTallies();
        var tally = Tally.Create();
        tally.Push(1);
        var first = tally.PushLaterAsync(2, 50);
        var second = tally.PushLaterAsync(3, 0);
        tally.Dispose();
        Assert.Throws<ObjectDisposedException>(() => tally.Push(4));
        Assert.Equal(3, await first);
        Assert.Equal(6, await second);
        Assert.Equal(before, MutableFunctions.LiveTallies());
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task Cancellation_WhileQueuedForTheLock_NeverRunsTheMethod()
    {
        using var tally = Tally.Create();
        var hold = tally.HoldAsync(300);
        using var cts = new CancellationTokenSource();
        var queued = tally.PushLaterAsync(7, 0, cts.Token);
        Assert.False(queued.IsCompleted);
        var sw = Stopwatch.StartNew();
        cts.Cancel();
        await Assert.ThrowsAnyAsync<OperationCanceledException>(async () => await queued);
        Assert.True(sw.ElapsedMilliseconds < 250, $"cancellation took {sw.ElapsedMilliseconds} ms");
        await hold;
        Assert.Equal(0, tally.Total());
        Assert.Equal(0u, tally.Count());
    }

    [Fact]
    public async Task Cancellation_WhileHoldingTheLock_ReleasesIt()
    {
        using var tally = Tally.Create();
        using var cts = new CancellationTokenSource();
        var hold = tally.HoldAsync(30_000, cts.Token);
        cts.Cancel();
        await Assert.ThrowsAnyAsync<OperationCanceledException>(async () => await hold);
        var sw = Stopwatch.StartNew();
        Assert.Equal(1, tally.Push(1));
        Assert.True(sw.ElapsedMilliseconds < 5_000, $"the lock was still held for {sw.ElapsedMilliseconds} ms");
    }

    [Fact]
    public async Task SyncCall_WaitsForAnAsyncCallHoldingTheLock()
    {
        using var tally = Tally.Create();
        var hold = tally.PushLaterAsync(10, 200);
        Assert.False(hold.IsCompleted);
        var sw = Stopwatch.StartNew();
        // Blocks this thread until the async call releases the lock, then sees its update.
        Assert.Equal(11, tally.Push(1));
        Assert.True(sw.ElapsedMilliseconds >= 100, $"did not wait: {sw.ElapsedMilliseconds} ms");
        // Its completion callback may still be on the way: Rust releases the lock first.
        Assert.Equal(10, await hold.AsTask().WaitAsync(TimeSpan.FromSeconds(5)));
    }

    [Fact]
    public async Task Reentrancy_FromACallback_IsAnErrorNotADeadlock()
    {
        using var tally = Tally.Create();

        RustFfiException? syncInner = null;
        Assert.Equal(1, tally.PushWith(1, _ =>
        {
            try { tally.Push(100); }
            catch (RustFfiException e) { syncInner = e; }
        }));
        Assert.NotNull(syncInner);
        Assert.Contains("re-entrant", syncInner.Message);

        RustFfiException? readInner = null;
        tally.ReadWith(_ =>
        {
            try { tally.Total(); }
            catch (RustFfiException e) { readInner = e; }
        });
        Assert.NotNull(readInner);
        Assert.Contains("re-entrant", readInner.Message);

        RustFfiException? asyncInner = null;
        Assert.Equal(3, await tally.PushWithLaterAsync(2, _ =>
        {
            try { tally.Count(); }
            catch (RustFfiException e) { asyncInner = e; }
        }));
        Assert.NotNull(asyncInner);
        Assert.Contains("re-entrant", asyncInner.Message);

        // An async call from inside the callback queues for the lock and runs afterwards.
        ValueTask<long> queued = default;
        Assert.Equal(7, tally.PushWith(4, _ => queued = tally.PushLaterAsync(5, 0)));
        Assert.Equal(12, await queued);

        Assert.Equal(12, tally.Total());
        Assert.Equal(4u, tally.Count());
    }

    /// <summary>The delegate waits for the lock that the outer call holds until the delegate finishes (B31).</summary>
    [Fact]
    public async Task AsyncDelegate_CallingItsOwnObject_WaitsUntilTheOuterCallIsCancelled()
    {
        using var tally = Tally.Create();
        using var cts = new CancellationTokenSource();
        Task<long>? inner = null;
        var outer = tally.PushBatchAsync(new Batch { Values = [1] },
            async (_, ct) => await (inner = tally.TotalLaterAsync(0, ct).AsTask()), cts.Token);
        await Task.Delay(100);
        Assert.False(outer.IsCompleted);
        Assert.False(inner!.IsCompleted);

        cts.Cancel();
        await Assert.ThrowsAnyAsync<OperationCanceledException>(async () => await outer);
        // It is cancelled too, or gets the lock first.
        await Task.WhenAny(inner).WaitAsync(TimeSpan.FromSeconds(10));
        Assert.Equal(1, tally.Push(1));
    }

    [Fact]
    public async Task BlockingMethod_GetsExclusiveAccess()
    {
        using var tally = Tally.Create();
        tally.Push(2);
        tally.Push(3);
        var squared = tally.SquareAllAsync();
        Assert.Equal(14, tally.Push(1));
        Assert.Equal(13, await squared);
    }

    [Fact]
    public async Task DataStructAndAsyncDelegate_WhileHoldingTheLock()
    {
        long callbacks = RustCallbacks.LiveCallbacks;
        using var tally = Tally.Create();
        var release = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var push = tally.PushBatchAsync(new Batch { Values = [1, 2, 3], Label = "odd ✓" }, async (v, ct) =>
        {
            await release.Task.WaitAsync(ct);
            return v % 2 == 1 ? v * 10 : null;
        });
        var total = tally.TotalLaterAsync(0); // queues behind the call that waits for the delegate
        Assert.False(push.IsCompleted);
        Assert.False(total.IsCompleted);
        release.SetResult();
        Batch added = await push;
        Assert.Equal([10L, 30L], added.Values);
        Assert.Equal("odd ✓", added.Label);
        Assert.Equal(40, await total);

        // A failing delegate ends the call, releases the lock and adds nothing.
        var e = await Assert.ThrowsAsync<RustFfiException>(async () => await tally.PushBatchAsync(
            new Batch { Values = [5, 6] }, (v, ct) => v == 5 ? ValueTask.FromResult<long?>(v) : throw new InvalidOperationException("no 6")));
        Assert.Contains("no 6", e.Message);
        Assert.Equal(40, tally.Total());
        Assert.True(SpinWait.SpinUntil(() => RustCallbacks.LiveCallbacks == callbacks, 5_000));
    }

    [Fact]
    public async Task StreamMethod_AndByValueReturn()
    {
        long before = MutableFunctions.LiveTallies();
        using (var tally = Tally.Create())
        {
            tally.Push(1);
            tally.Push(2);
            using (var copy = tally.Snapshot())
            {
                var drained = new List<long>();
                await foreach (long v in tally.Drain())
                {
                    drained.Add(v);
                }
                Assert.Equal([1L, 2L], drained);
                Assert.Equal(0u, tally.Count());
                Assert.Equal(3, copy.Total());
                Assert.Equal(before + 2, MutableFunctions.LiveTallies());
            }
        }
        Assert.Equal(before, MutableFunctions.LiveTallies());
    }
}
