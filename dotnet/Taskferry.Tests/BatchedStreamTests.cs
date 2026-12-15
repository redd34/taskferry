using System.Buffers;
using System.Reflection;
using Taskferry.Runtime;
using TaskferryExample;
using Xunit;

namespace Taskferry.Tests;

/// <summary>
/// Batched pulls of items that own Rust memory (<c>String</c>, <c>Vec&lt;T&gt;</c>, <c>Option</c>,
/// <c>Vec&lt;String&gt;</c>): order, errors after a batch, and that prefetched items are freed.
/// </summary>
public class BatchedStreamTests
{
    private static long LiveBuffers => NativeMethods.Library.LiveBuffers;

    [Fact]
    public async Task Strings_ArriveInOrder_AndAreAllFreed()
    {
        using var ops = PerfOps.Create();
        long baseline = LiveBuffers;
        int i = 0;
        await foreach (string word in ops.Words(1_000)) Assert.Equal($"w{i++}", word);
        Assert.Equal(1_000, i);
        Assert.Equal(baseline, LiveBuffers);
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task Vecs_BecomeOneOwnerEach_InOrder()
    {
        using var ops = PerfOps.Create();
        long baseline = LiveBuffers;
        var owners = new List<IMemoryOwner<byte>>();
        await foreach (var owner in ops.Chunks(100, 8)) owners.Add(owner);
        // Every owner holds its own buffer until disposed.
        Assert.Equal(baseline + 100, LiveBuffers);
        for (int i = 0; i < owners.Count; i++)
        {
            Assert.Equal(Enumerable.Repeat((byte)i, 8), owners[i].Memory.ToArray());
            owners[i].Dispose();
        }
        Assert.Equal(baseline, LiveBuffers);
    }

    [Fact]
    public async Task OptionalStrings_AndStringLists_InOrder()
    {
        using var ops = PerfOps.Create();
        long baseline = LiveBuffers;
        int i = 0;
        await foreach (string? word in ops.MaybeWords(100))
        {
            Assert.Equal(i % 3 == 0 ? null : $"w{i}", word);
            i++;
        }
        Assert.Equal(100, i);

        i = 0;
        await foreach (string[] list in ops.WordLists(100))
        {
            Assert.Equal(new[] { $"w{i}", $"x{i}" }, list);
            i++;
        }
        Assert.Equal(100, i);
        Assert.Equal(baseline, LiveBuffers);
    }

    [Fact]
    public async Task ErrorAfterReadyItems_SurfacesAfterThoseItems()
    {
        using var ops = PerfOps.Create();
        long baseline = LiveBuffers;
        var seen = new List<string>();
        var error = await Assert.ThrowsAsync<RustFfiException>(async () =>
        {
            await foreach (string word in ops.FailingWords(5)) seen.Add(word);
        });
        Assert.Equal(new[] { "w0", "w1", "w2", "w3", "w4" }, seen);
        Assert.Contains("words failed", error.Message);

        // The stream itself goes on after an error: the next pull returns the item behind it.
        await using var e = new RustBatchAsyncEnumerator<FfiOwnedSlice, string, StringConverter>(
            NativeMethods.Library, OpenCursor(ops, "failing_words", 2), default);
        Assert.True(await e.MoveNextAsync());
        Assert.Equal("w0", e.Current);
        Assert.True(await e.MoveNextAsync());
        Assert.Equal("w1", e.Current);
        await Assert.ThrowsAsync<RustFfiException>(async () => await e.MoveNextAsync());
        Assert.True(await e.MoveNextAsync());
        Assert.Equal("after", e.Current);
        Assert.False(await e.MoveNextAsync());
        Assert.Equal(baseline, LiveBuffers);
    }

    [Fact]
    public async Task EarlyBreak_FreesPrefetchedItems()
    {
        using var ops = PerfOps.Create();
        long baseline = LiveBuffers;
        long prefetched = 0;
        int taken = 0;
        await foreach (var owner in ops.Chunks(1_000, 64))
        {
            using (owner)
            {
                // The consumed owner plus the items still buffered by the batch it came from.
                prefetched = Math.Max(prefetched, LiveBuffers - baseline);
                if (++taken == 3) break;
            }
        }
        Assert.True(prefetched > 1, $"no prefetch observed ({prefetched})");
        Assert.Equal(baseline, LiveBuffers);

        taken = 0;
        await foreach (string _ in ops.Words(1_000))
        {
            if (++taken == 3) break;
        }
        Assert.Equal(baseline, LiveBuffers);
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task CancellationWithItemsBuffered_StopsAtOnce_AndFreesThem()
    {
        using var ops = PerfOps.Create();
        long baseline = LiveBuffers;
        using var cts = new CancellationTokenSource();
        int taken = 0;
        var error = await Assert.ThrowsAnyAsync<OperationCanceledException>(async () =>
        {
            await foreach (var owner in ops.Chunks(1_000, 64, cts.Token))
            {
                owner.Dispose();
                // The first pull fetched a batch; cancelling now must not hand out the rest of it.
                if (++taken == 1) cts.Cancel();
            }
        });
        Assert.Equal(1, taken);
        Assert.Equal(cts.Token, error.CancellationToken);
        Assert.Equal(baseline, LiveBuffers);
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task DisposeDuringAPull_FreesWhateverTheLatePullDelivers()
    {
        using var ops = PerfOps.Create();
        long baseline = LiveBuffers;
        var random = new Random(7);
        for (int round = 0; round < 300; round++)
        {
            // Odd items need a Tokio yield, so a pull is often still running when DisposeAsync is called.
            var e = new RustBatchAsyncEnumerator<FfiOwnedSlice, string, StringConverter>(
                NativeMethods.Library, OpenCursor(ops, "mixed_words", 200u), default);
            for (int i = random.Next(0, 6); i > 0; i--) Assert.True(await e.MoveNextAsync());
            ValueTask<bool> pending = e.MoveNextAsync();
            await e.DisposeAsync();
            await pending; // an item, or false once the dropped stream reports cancellation
        }
        Assert.True(await Poll.Until(() => LiveBuffers == baseline, TimeSpan.FromSeconds(5)), $"{LiveBuffers - baseline} buffers leaked");
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task CancellationDuringAPendingPull_ThrowsAndLeaksNothing()
    {
        using var ops = PerfOps.Create();
        long baseline = LiveBuffers;
        using var cts = new CancellationTokenSource();
        int taken = 0;
        await Assert.ThrowsAnyAsync<OperationCanceledException>(async () =>
        {
            await foreach (var owner in ops.ChunksThenPending(3, cts.Token))
            {
                owner.Dispose();
                if (++taken == 3) cts.CancelAfter(20); // the next pull waits forever until cancelled
            }
        });
        Assert.Equal(3, taken);
        Assert.Equal(baseline, LiveBuffers);
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    /// <summary>Opens a <see cref="PerfOps"/> stream through its raw export (one <c>u32</c> argument).</summary>
    private static unsafe nint OpenCursor(PerfOps ops, string method, uint arg)
    {
        string prefix = $"__s_tfy_taskferry_example__PerfOps__{method}_";
        FieldInfo field = typeof(PerfOps).Assembly.GetTypes()
            .Single(t => t.Name.StartsWith("__TaskferryNative", StringComparison.Ordinal))
            .GetFields(BindingFlags.NonPublic | BindingFlags.Static)
            .Single(f => f.Name.StartsWith(prefix, StringComparison.Ordinal) && f.Name.Length == prefix.Length + 8);
        var open = (delegate* unmanaged[Cdecl]<nint, uint, FfiOutcome<nint>*, void>)NativeMethods.Library.GetExport(field.Name["__s_".Length..]);
        FfiOutcome<nint> outcome = default;
        open(ops.DangerousGetHandle(), arg, &outcome);
        return outcome.Unwrap();
    }
}
