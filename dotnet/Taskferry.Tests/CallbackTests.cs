using System.Collections.Concurrent;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using Taskferry.Runtime;
using TaskferryExample;
using Xunit;

namespace Taskferry.Tests;

/// <summary>.NET delegates passed to Rust <c>Callback&lt;A&gt;</c> parameters (callback_ops.rs).</summary>
/// <remarks>The only test class that creates callbacks, so <see cref="RustCallbacks.LiveCallbacks"/> is exact
/// here (tests of one class run sequentially).</remarks>
public class CallbackTests
{
    private static readonly TimeSpan Timeout = TimeSpan.FromSeconds(10);

    private static async Task AssertReleased(long expected) =>
        Assert.True(await Poll.Until(() => RustCallbacks.LiveCallbacks == expected, Timeout),
            $"{RustCallbacks.LiveCallbacks} callbacks still held by Rust, expected {expected}");

    /// <summary>Must match <c>callback_ops::tests::callback_arg_layouts</c>.</summary>
    [Fact]
    public unsafe void LayoutParity()
    {
        int a = Abi.DoubleAlign;
        int pixel = sizeof(Pixel);
        Assert.Equal((pixel + 2 + a - 1) / a * a, sizeof(__TaskferryNative_TaskferryExample.__tfy_cbargs_5Pixel5Shape4bool));
        var three = default(__TaskferryNative_TaskferryExample.__tfy_cbargs_5Pixel5Shape4bool);
        Assert.Equal(pixel, (byte*)&three.Item1 - (byte*)&three);
        Assert.Equal(pixel + 1, (byte*)&three.Item2 - (byte*)&three);
        // i64 then a borrowed string (2 pointers): 8 + 2 * P on 64-bit and 32-bit.
        Assert.Equal(8 + 2 * Abi.P, sizeof(__TaskferryNative_TaskferryExample.__tfy_cbargs_3i646string));
        var two = default(__TaskferryNative_TaskferryExample.__tfy_cbargs_3i646string);
        Assert.Equal(8, (byte*)&two.Item1 - (byte*)&two);
    }

    [Fact]
    public async Task InlineCalls_RunOnTheCallingThread_AndAreReleasedAfterTheCall()
    {
        using var ops = CallbackOps.Create();
        long before = RustCallbacks.LiveCallbacks;
        var seen = new List<uint>();
        int caller = Environment.CurrentManagedThreadId;
        bool sameThread = true;
        ops.CountTo(5, v =>
        {
            seen.Add(v);
            sameThread &= Environment.CurrentManagedThreadId == caller;
        });
        Assert.Equal([0u, 1, 2, 3, 4], seen);
        Assert.True(sameThread);
        await AssertReleased(before);

        Assert.Equal(9u, TaskferryExampleFunctions.CallBackWith(9, v => seen.Add(v)));
        Assert.Equal(9u, seen[^1]);
        await AssertReleased(before);
    }

    [Fact]
    public async Task FanOut_10kCallsFromTokioWorkers_WhileCompactingGcsRun()
    {
        using var ops = CallbackOps.Create();
        long before = RustCallbacks.LiveCallbacks;
        int gen2Before = GC.CollectionCount(2);
        using var stop = new CancellationTokenSource();
        var gcThread = new Thread(() =>
        {
            while (!stop.IsCancellationRequested)
            {
                GC.Collect(2, GCCollectionMode.Aggressive, blocking: true, compacting: true);
                GC.WaitForPendingFinalizers();
                Thread.Sleep(1);
            }
        }) { IsBackground = true };
        gcThread.Start();
        try
        {
            for (int round = 0; round < 3; round++)
            {
                long sum = 0;
                int calls = 0;
                var threads = new ConcurrentDictionary<int, byte>();
                byte[]? garbage = null;
                uint total = await ops.FanOutAsync(v =>
                {
                    Interlocked.Add(ref sum, v);
                    Interlocked.Increment(ref calls);
                    threads.TryAdd(Environment.CurrentManagedThreadId, 0);
                    garbage = new byte[128]; // GC pressure from inside the callbacks
                }, 10_000, 8);
                Assert.Equal(10_000u, total);
                Assert.Equal(10_000, calls);
                Assert.Equal(49_995_000L, sum);
                // The 8 Rust workers meet at a barrier on the blocking pool, so they run on 8 threads.
                Assert.True(threads.Count >= 8, $"calls ran on {threads.Count} threads, expected 8");
                GC.KeepAlive(garbage);
            }
        }
        finally
        {
            stop.Cancel();
            gcThread.Join();
        }
        Assert.True(GC.CollectionCount(2) > gen2Before);
        await AssertReleased(before);
    }

    [Fact]
    public async Task StoredCallback_SurvivesGc_FiresFromRustLater_AndIsReleasedByClear()
    {
        using var ops = CallbackOps.Create();
        long before = RustCallbacks.LiveCallbacks;
        var fired = new TaskCompletionSource<(uint Value, int Thread)>(TaskCreationOptions.RunContinuationsAsynchronously);
        WeakReference weak = StoreNewDelegate(ops, fired);
        Assert.Equal(before + 1, RustCallbacks.LiveCallbacks);

        // Only Rust's GCHandle roots the delegate now.
        GC.Collect(2, GCCollectionMode.Forced, blocking: true, compacting: true);
        GC.WaitForPendingFinalizers();
        Assert.True(weak.IsAlive);

        Assert.True(ops.FireLater(42, 5));
        var (value, thread) = await fired.Task.WaitAsync(Timeout);
        Assert.Equal(42u, value);
        Assert.NotEqual(Environment.CurrentManagedThreadId, thread);

        ops.Clear();
        await AssertReleased(before);
        Assert.False(ops.FireLater(1, 0));
        // Released: the delegate is collectable.
        Assert.True(await Poll.Until(() =>
        {
            GC.Collect();
            GC.WaitForPendingFinalizers();
            return !weak.IsAlive;
        }, Timeout));
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static WeakReference StoreNewDelegate(CallbackOps ops, TaskCompletionSource<(uint, int)> fired)
    {
        Action<uint> callback = v => fired.TrySetResult((v, Environment.CurrentManagedThreadId));
        ops.Store(callback);
        return new WeakReference(callback);
    }

    [Fact]
    public async Task DisposingTheObject_ReleasesItsStoredCallback()
    {
        long before = RustCallbacks.LiveCallbacks;
        var ops = CallbackOps.Create();
        ops.Store(_ => { });
        Assert.Equal(before + 1, RustCallbacks.LiveCallbacks);
        ops.Dispose();
        await AssertReleased(before);
    }

    [Fact]
    public async Task ThrowingDelegate_RaisesUnhandledException_AndRustContinues()
    {
        using var ops = CallbackOps.Create();
        long before = RustCallbacks.LiveCallbacks;
        var raised = new ConcurrentQueue<(Exception Error, bool Terminating)>();
        UnhandledExceptionEventHandler record = (_, e) => raised.Enqueue(((Exception)e.ExceptionObject, e.IsTerminating));
        UnhandledExceptionEventHandler throwing = (_, _) => throw new InvalidOperationException("a broken handler");
        RustCallbacks.UnhandledException += record;
        RustCallbacks.UnhandledException += throwing;
        try
        {
            var calls = new ConcurrentQueue<int>();
            uint returned = await ops.CallThriceAsync(i =>
            {
                calls.Enqueue(i);
                if (i == 1) throw new InvalidOperationException("boom 1");
            });
            Assert.Equal(3u, returned);
            Assert.Equal([0, 1, 2], calls);
            var (error, terminating) = Assert.Single(raised);
            Assert.Equal("boom 1", error.Message);
            Assert.False(terminating);

            // Inline (sync) calls too: nothing escapes into Rust or to the caller.
            ops.CountTo(2, _ => throw new FormatException("sync boom"));
            Assert.Equal(3, raised.Count);
            Assert.All(raised.Skip(1), r => Assert.IsType<FormatException>(r.Error));
        }
        finally
        {
            RustCallbacks.UnhandledException -= record;
            RustCallbacks.UnhandledException -= throwing;
        }
        await AssertReleased(before);
    }

    [Fact]
    public async Task Arguments_RoundTrip_StringsRecordsEnumsTuplesAndUnit()
    {
        using var ops = CallbackOps.Create();
        long before = RustCallbacks.LiveCallbacks;

        string? greeting = null;
        ops.Greet("Wörld", s => greeting = s);
        Assert.Equal("Hello, Wörld!", greeting);
        ops.Greet("", s => greeting = s);
        Assert.Equal("Hello, !", greeting);

        var pixel = new Pixel(new Point(1, 2), Shape.Triangle, 7);
        (Pixel, Shape, bool)? described = null;
        ops.Describe(pixel, (p, s, b) => described = (p, s, b));
        Assert.Equal((pixel, Shape.Triangle, true), described);
        ops.Describe(new Pixel(default, Shape.Circle, 0), (p, s, b) => described = (p, s, b));
        Assert.Equal((new Pixel(default, Shape.Circle, 0), Shape.Circle, false), described);

        (long, string)? pair = null;
        ops.Pair((n, s) => pair = (n, s));
        Assert.Equal((-7L, "seven"), pair);

        int ticks = 0;
        ops.Tick(3, () => ticks++);
        Assert.Equal(3, ticks);

        await AssertReleased(before);
    }

    [Fact]
    public async Task Stream_OwnsItsCallback_UntilTheStreamIsDropped()
    {
        using var ops = CallbackOps.Create();
        long before = RustCallbacks.LiveCallbacks;
        var progress = new ConcurrentQueue<uint>();
        var items = new List<uint>();
        await foreach (uint i in ops.WithProgress(5, progress.Enqueue)) items.Add(i);
        Assert.Equal([0u, 1, 2, 3, 4], items);
        Assert.Equal(items, progress);
        await AssertReleased(before);

        await foreach (uint i in ops.WithProgress(1000, _ => { }))
        {
            Assert.Equal(before + 1, RustCallbacks.LiveCallbacks);
            if (i == 2) break;
        }
        await AssertReleased(before);
    }

    [Fact]
    public async Task CallsThatFailOrNeverStart_StillReleaseTheCallback()
    {
        long before = RustCallbacks.LiveCallbacks;
        using (var ops = CallbackOps.Create())
        {
            var e = Assert.Throws<RustFfiException>(() => ops.FailWith(_ => { }, "nope"));
            Assert.Equal("nope", e.Message);
            Assert.Throws<ArgumentNullException>(() => ops.CountTo(1, null!));
            Assert.Throws<ArgumentNullException>(() => ops.BothAsync(_ => { }, null!));
            Assert.Equal(before, RustCallbacks.LiveCallbacks);
            int both = 0;
            await ops.BothAsync(v => both += (int)v, () => both += 10);
            Assert.Equal(11, both);
            // Rust error from an async method's argument check.
            await Assert.ThrowsAsync<RustFfiException>(async () => await ops.FanOutAsync(_ => { }, 3, 2));
        }
        await AssertReleased(before);

        var disposed = CallbackOps.Create();
        disposed.Dispose();
        Assert.Throws<ObjectDisposedException>(() => disposed.CountTo(1, _ => { }));
        await Assert.ThrowsAsync<ObjectDisposedException>(async () => await disposed.FanOutAsync(_ => { }, 1, 1));
        await Assert.ThrowsAsync<ObjectDisposedException>(async () =>
        {
            await foreach (uint _ in disposed.WithProgress(1, _ => { })) { }
        });
        await AssertReleased(before);
    }

    [Fact]
    public async Task OptionalDelegates_NullIsNone_AndRegistersNothing()
    {
        long before = RustCallbacks.LiveCallbacks;
        using (var ops = CallbackOps.Create())
        {
            // Sync.
            uint sum = 0;
            Assert.Equal(4u, ops.MaybeCountTo(4, v => sum += v));
            Assert.Equal(6u, sum);
            Assert.Equal(before, RustCallbacks.LiveCallbacks);
            Assert.Equal(0u, ops.MaybeCountTo(4, null));

            // Async, next to a required delegate: only the delegates that exist are held.
            long live = 0;
            Assert.False(await ops.MaybeFirstAsync(null, () => live = RustCallbacks.LiveCallbacks));
            Assert.Equal(before + 1, live);
            await AssertReleased(before);
            uint first = 0;
            Assert.True(await ops.MaybeFirstAsync(v => first = v, () => live = RustCallbacks.LiveCallbacks));
            Assert.Equal((1u, before + 2), (first, live));
            await AssertReleased(before);

            // Streams own their delegate, if any, until they are dropped.
            var items = new List<uint>();
            await foreach (uint i in ops.MaybeProgress(3, null))
            {
                Assert.Equal(before, RustCallbacks.LiveCallbacks);
                items.Add(i);
            }
            var progress = new ConcurrentQueue<uint>();
            await foreach (uint i in ops.MaybeProgress(3, progress.Enqueue)) items.Add(i);
            Assert.Equal([0u, 1, 2, 0, 1, 2], items);
            Assert.Equal(new uint[] { 0, 1, 2 }, progress);
        }
        await AssertReleased(before);
    }

    [Fact]
    public async Task OptionalDelegates_AreReleased_WhenTheCallFailsOrNeverStarts()
    {
        long before = RustCallbacks.LiveCallbacks;
        var ops = CallbackOps.Create();
        foreach (Action<uint>? cb in new Action<uint>?[] { null, _ => { } })
        {
            // A Rust error.
            Assert.Equal("nothing to count", Assert.Throws<RustFfiException>(() => ops.MaybeCountTo(0, cb)).Message);
            // A missing required delegate, checked before anything is registered.
            Assert.Throws<ArgumentNullException>(() => ops.MaybeFirstAsync(cb, null!));
            Assert.Equal(before, RustCallbacks.LiveCallbacks);
        }
        ops.Dispose();
        foreach (Action<uint>? cb in new Action<uint>?[] { null, _ => { } })
        {
            // The native call never starts.
            Assert.Throws<ObjectDisposedException>(() => ops.MaybeCountTo(1, cb));
            await Assert.ThrowsAsync<ObjectDisposedException>(async () => await ops.MaybeFirstAsync(cb, () => { }));
            await Assert.ThrowsAsync<ObjectDisposedException>(async () =>
            {
                await foreach (uint _ in ops.MaybeProgress(1, cb)) { }
            });
            Assert.Equal(before, RustCallbacks.LiveCallbacks);
        }
    }

    /// <summary>
    /// B17: once <see cref="AppDomain.ProcessExit"/> has been raised, a release from Rust leaves the handle
    /// alone. Exercised through the release function pointer Rust calls (a real process exit cannot be
    /// observed from inside the test run).
    /// </summary>
    [Fact]
    public unsafe void ReleaseAfterProcessExit_IsANoOp()
    {
        long before = RustCallbacks.LiveCallbacks;
        Action callback = () => { };
        nint state = RustCallbacks.Alloc(callback);
        Assert.False(RustCallbacks.ShutdownStarted);
        RustCallbacks.ShutdownStarted = true;
        try
        {
            RustCallbacks.Release(state);
            Assert.Equal(before + 1, RustCallbacks.LiveCallbacks);
            Assert.Same(callback, RustCallbacks.Target<Action>(state)); // the handle is still allocated
        }
        finally
        {
            RustCallbacks.ShutdownStarted = false;
        }
        RustCallbacks.Release(state);
        Assert.Equal(before, RustCallbacks.LiveCallbacks);
    }

    private static string? s_sunk;

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void SinkWrite(nint target, char* chars, nuint len) => s_sunk = new string(chars, 0, (int)len);

    /// <summary>A sink whose writes land in <see cref="s_sunk"/> (layout: target, write; see <c>FuncCallbackTests.LayoutParity</c>).</summary>
    private static unsafe FfiStringSink Sink(delegate* unmanaged[Cdecl]<nint, char*, nuint, void> write)
    {
        nint* raw = stackalloc nint[2] { 0, (nint)write };
        return *(FfiStringSink*)raw;
    }

    // B23: once ProcessExit was raised, trampolines no longer run delegates. The generated
    // trampolines are called directly (as Rust would), so nothing is left held by Rust.
    [Fact]
    public unsafe void DelegatesAreNotCalledAfterProcessExit()
    {
        long before = RustCallbacks.LiveCallbacks;
        int actionCalls = 0, funcCalls = 0;
        nint action = RustCallbacks.Alloc(new Action<uint>(_ => actionCalls++));
        nint func = RustCallbacks.Alloc(new Func<uint, uint>(v => { funcCalls++; return v + 1; }));
        delegate* unmanaged[Cdecl]<nint, void*, void> callAction = &__TaskferryNative_TaskferryExample.__tfy_cb_3u32;
        delegate* unmanaged[Cdecl]<nint, void*, void*, FfiStringSink*, byte> callFunc = &__TaskferryNative_TaskferryExample.__tfy_fn_3u323u32;
        delegate* unmanaged[Cdecl]<nint, char*, nuint, void> write = &SinkWrite;
        try
        {
            uint arg = 41, ret = 0;
            FfiStringSink error = Sink(write);
            callAction(action, &arg);
            Assert.Equal(0, callFunc(func, &arg, &ret, &error));
            Assert.Equal((1, 1, 42u), (actionCalls, funcCalls, ret));

            RustCallbacks.ShutdownStarted = true;
            ret = 0;
            s_sunk = null;
            callAction(action, &arg);
            Assert.Equal(1, callFunc(func, &arg, &ret, &error));
            Assert.Equal((1, 1, 0u), (actionCalls, funcCalls, ret));
            Assert.Equal(RustCallbacks.ProcessExitingMessage, s_sunk);
        }
        finally
        {
            RustCallbacks.ShutdownStarted = false;
            RustCallbacks.Free(action);
            RustCallbacks.Free(func);
        }
        Assert.Equal(before, RustCallbacks.LiveCallbacks);
    }
}
