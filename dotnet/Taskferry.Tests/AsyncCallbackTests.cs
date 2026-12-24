using System.Collections.Concurrent;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Threading.Channels;
using Taskferry.Runtime;
using TaskferryExample;
using Xunit;

namespace Taskferry.Tests;

/// <summary>.NET async delegates awaited by Rust <c>AsyncFunc&lt;A, R&gt;</c> parameters (async_callback_ops.rs).</summary>
public class AsyncCallbackTests
{
    private static readonly TimeSpan Timeout = TimeSpan.FromSeconds(10);

    /// <summary>Delegates released, no pending calls, cancellation sources, call contexts or Rust buffers left behind.</summary>
    private static async Task AssertNoLeaks(long callbacks, long buffers)
    {
        Assert.True(await Poll.Until(() => RustCallbacks.PendingAsyncCalls == 0, Timeout),
            $"{RustCallbacks.PendingAsyncCalls} async delegate calls still pending");
        Assert.True(await Poll.Until(() => RustCallbacks.LiveCancellationSources == 0, Timeout),
            $"{RustCallbacks.LiveCancellationSources} cancellation sources still held by Rust");
        Assert.True(await Poll.Until(() => RustCallbacks.LiveCallbacks == callbacks, Timeout),
            $"{RustCallbacks.LiveCallbacks} callbacks still held by Rust, expected {callbacks}");
        Assert.True(await Poll.Until(() => RustTaskBridge.LiveHandles == 0, Timeout),
            $"{RustTaskBridge.LiveHandles} call handles still live");
        Assert.Equal(buffers, NativeMethods.Library.LiveBuffers);
    }

    /// <summary>Must match <c>callback::async_func::tests::cancel_token_layout</c>.</summary>
    [Fact]
    public unsafe void LayoutParity()
    {
        Assert.Equal(2 * Abi.P, sizeof(FfiCancelToken));
        var token = default(FfiCancelToken);
        Assert.Equal(Abi.P, (byte*)&token.Release - (byte*)&token);
    }

    [Fact]
    public async Task SynchronousCompletion_InlineAndOnTokio()
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        using (var ops = AsyncCallbackOps.Create())
        {
            // No await before the call in Rust: the delegate runs on this thread and the whole call is done
            // before MapInline returns.
            int caller = Environment.CurrentManagedThreadId, seen = -1;
            ValueTask<int> inline = ops.MapInlineAsync(21, (v, ct) =>
            {
                seen = Environment.CurrentManagedThreadId;
                return ValueTask.FromResult((int)v * 2);
            });
            Assert.True(inline.IsCompletedSuccessfully);
            Assert.Equal(42, await inline);
            Assert.Equal(caller, seen);

            // Started on a Tokio worker after a timer.
            Assert.Equal(-6, await ops.MapAsync(3, (v, ct) => ValueTask.FromResult(-(int)v * 2)));
            Assert.Equal(45L, await ops.SumAsync(10, (v, ct) => ValueTask.FromResult((long)v)));
            Assert.Equal(12u, await TaskferryExampleFunctions.ApplyTwiceAsync(3, (v, ct) => ValueTask.FromResult(v * 2)));
            // Nothing is handed to Rust for a delegate that finished synchronously.
            Assert.Equal(0, RustCallbacks.LiveCancellationSources);

            // ... and nothing is allocated on the .NET side once this thread has a spare cancellation source.
            Func<uint, CancellationToken, ValueTask<int>> twice = static (v, ct) => ValueTask.FromResult((int)v * 2);
#pragma warning disable xUnit1031 // deliberate: allocations are counted per thread, so the test must stay on this one
            Assert.Equal(2, ops.MapInlineAsync(1, twice).GetAwaiter().GetResult());
            long allocated = GC.GetAllocatedBytesForCurrentThread();
            for (int i = 0; i < 100; i++)
            {
                if (ops.MapInlineAsync(1, twice).GetAwaiter().GetResult() != 2) Assert.Fail("wrong result");
            }
            Assert.Equal(0, GC.GetAllocatedBytesForCurrentThread() - allocated);
#pragma warning restore xUnit1031
        }
        await AssertNoLeaks(callbacks, buffers);
    }

    [Fact]
    public async Task AsynchronousCompletion_AfterYieldDelayAndPooledSources()
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        using (var ops = AsyncCallbackOps.Create())
        {
            Assert.Equal(8, await ops.MapInlineAsync(4, async (v, ct) =>
            {
                await Task.Yield();
                return (int)v * 2;
            }));
            Assert.Equal(9, await ops.MapAsync(9, async (v, ct) =>
            {
                await Task.Delay(20, ct);
                return (int)v;
            }));
            Assert.Equal(4950L, await ops.SumAsync(100, async (v, ct) =>
            {
                if (v % 2 == 0) await Task.Yield();
                return v;
            }));
            Assert.Equal(3u, await ops.RunAsync(3, async (v, ct) => await Task.Delay(1, ct)));

            // A ValueTask backed by a pooled IValueTaskSource (consumed exactly once).
            var channel = Channel.CreateUnbounded<int>();
            ValueTask<int> pending = ops.MapAsync(0, (v, ct) => channel.Reader.ReadAsync(ct));
            await Task.Delay(20);
            Assert.False(pending.IsCompleted);
            Assert.True(RustCallbacks.PendingAsyncCalls >= 1);
            await channel.Writer.WriteAsync(77);
            Assert.Equal(77, await pending);
        }
        await AssertNoLeaks(callbacks, buffers);
    }

    [Fact]
    public async Task ReturnsEveryCategory()
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        using (var ops = AsyncCallbackOps.Create())
        {
            Assert.True(await ops.CheckAsync(4, async (v, ct) => { await Task.Yield(); return v % 2 == 0; }));
            Assert.False(await ops.CheckAsync(3, (v, ct) => ValueTask.FromResult(v % 2 == 0)));
            Assert.Equal("héllo 🦀!", await ops.TransformAsync("héllo 🦀", async (s, ct) => { await Task.Yield(); return s + "!"; }));
            Assert.Equal("", await ops.TransformAsync("", (s, ct) => ValueTask.FromResult(s)));
            Assert.Equal(new Point(3, 2.5), await ops.MovePointAsync(new Point(1, 2), 0.5,
                async (p, by, ct) => { await Task.Yield(); return new Point(p.X + 2, p.Y + by); }));
            Assert.Equal(Shape.Triangle, await ops.NextShapeAsync(Shape.Square, (s, ct) => ValueTask.FromResult(Shape.Triangle)));
            var pixel = new Pixel(new Point(-1, 7), Shape.Square, 300);
            Assert.Equal(pixel, await ops.MakePixelAsync(async ct => { await Task.Yield(); return pixel; }));

            Assert.Equal(5u, await ops.MaybeAsync(5, (v, ct) => ValueTask.FromResult<uint?>(v)));
            Assert.Null(await ops.MaybeAsync(5, async (v, ct) => { await Task.Yield(); return null; }));
            Assert.Equal("v7", await ops.MaybeNameAsync(7, async (v, ct) => { await Task.Yield(); return $"v{v}"; }));
            Assert.Null(await ops.MaybeNameAsync(7, (v, ct) => ValueTask.FromResult<string?>(null)));

            using (var values = await ops.ValuesAsync(4, async (n, ct) =>
            {
                await Task.Yield();
                return Enumerable.Range(10, (int)n).Select(i => (uint)i).ToArray();
            }))
            {
                Assert.Equal(new uint[] { 10, 11, 12, 13 }, values.Memory.ToArray());
            }
            Assert.Equal(new[] { "w0", "w1", "w2" }, await ops.WordsAsync(3, async (n, ct) =>
            {
                await Task.Yield();
                return Enumerable.Range(0, (int)n).Select(i => $"w{i}").ToArray();
            }));
            Assert.Empty(await ops.WordsAsync(0, (n, ct) => ValueTask.FromResult(Array.Empty<string>())));
        }
        await AssertNoLeaks(callbacks, buffers);
    }

    [Fact]
    public async Task Exceptions_SyncThrowFaultedTaskAndCancelledTask_AreErrsInRust()
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        var raised = new ConcurrentQueue<object>();
        UnhandledExceptionEventHandler record = (_, e) => raised.Enqueue(e.ExceptionObject);
        RustCallbacks.UnhandledException += record;
        try
        {
            using var ops = AsyncCallbackOps.Create();
            // Thrown before the delegate returned a task.
            Assert.Equal("exception:System.InvalidOperationException: sync boom",
                await ops.CheckedAsync(1, (v, ct) => throw new InvalidOperationException("sync boom")));
            // Faulted after an await.
            Assert.Equal("exception:System.FormatException: late boom",
                await ops.CheckedAsync(1, async (v, ct) =>
                {
                    await Task.Yield();
                    throw new FormatException("late boom");
                }));
            // Cancelled tasks (synchronously and after an await) are a distinct kind.
            Assert.StartsWith("cancelled:System.Threading.Tasks.TaskCanceledException",
                await ops.CheckedAsync(1, (v, ct) => ValueTask.FromCanceled<uint>(new CancellationToken(true))));
            Assert.Equal("cancelled:System.OperationCanceledException: stop",
                await ops.CheckedAsync(1, async (v, ct) =>
                {
                    await Task.Yield();
                    throw new OperationCanceledException("stop");
                }));
            Assert.Equal("ok:2", await ops.CheckedAsync(1, (v, ct) => ValueTask.FromResult(v * 2)));

            // `?` turns it into a RustError: the .NET call fails with a RustFfiException.
            var e = await Assert.ThrowsAsync<RustFfiException>(async () =>
                await ops.SumAsync(5, async (v, ct) =>
                {
                    await Task.Yield();
                    return v == 3 ? throw new TimeoutException("three") : v;
                }));
            Assert.Equal(".NET callback threw System.TimeoutException: three", e.Message);

            // A null string is an error, not a crash.
            e = await Assert.ThrowsAsync<RustFfiException>(async () =>
                await ops.TransformAsync("x", (s, ct) => ValueTask.FromResult<string>(null!)));
            Assert.Contains("returned null", e.Message);

            Assert.Equal(10L, await ops.SumAsync(5, (v, ct) => ValueTask.FromResult((long)v)));
            Assert.Empty(raised);
        }
        finally
        {
            RustCallbacks.UnhandledException -= record;
        }
        await AssertNoLeaks(callbacks, buffers);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static void Throw(Exception e) => throw e;

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task StackTrace_ReachesRustOnlyWhileBacktraceCaptureIsOn(bool capture)
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        NativeMethods.Library.SetBacktraceCapture(capture);
        try
        {
            using var ops = AsyncCallbackOps.Create();
            foreach (var (error, text) in new (Exception, string)[]
            {
                (new FormatException("boom"), ".NET callback threw System.FormatException: boom"),
                (new OperationCanceledException("stop"), ".NET callback was cancelled: System.OperationCanceledException: stop"),
            })
            {
                // Thrown before the delegate returned a task, and by the task after an await.
                Check(text, await ops.DescribeFailureAsync(ct => { Throw(error); return ValueTask.CompletedTask; }));
                Check(text, await ops.DescribeFailureAsync(async ct => { await Task.Yield(); Throw(error); }));
            }
            Assert.Empty(await ops.DescribeFailureAsync(ct => ValueTask.CompletedTask));
        }
        finally
        {
            NativeMethods.Library.ResetBacktraceCapture();
        }
        await AssertNoLeaks(callbacks, buffers);

        void Check(string text, string[] failure)
        {
            Assert.Equal(text, failure[0]);
            Assert.Equal(capture ? 2 : 1, failure.Length);
            if (capture) Assert.Contains($"{nameof(AsyncCallbackTests)}.{nameof(Throw)}(", failure[1]);
        }
    }

    [Fact]
    public async Task UndefinedEnumValues_AreAnErrInRust()
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        using (var ops = AsyncCallbackOps.Create())
        {
            var e = await Assert.ThrowsAsync<RustFfiException>(async () =>
                await ops.NextShapeAsync(Shape.Circle, async (s, ct) => { await Task.Yield(); return (Shape)2; }));
            Assert.Contains("returned an invalid value", e.Message);
            e = await Assert.ThrowsAsync<RustFfiException>(async () =>
                await ops.MakePixelAsync(ct => ValueTask.FromResult(new Pixel(default, (Shape)200, 1))));
            Assert.Contains("returned an invalid value", e.Message);
            Assert.Equal(Shape.Circle, await ops.NextShapeAsync(Shape.Circle, (s, ct) => ValueTask.FromResult(s)));
        }
        await AssertNoLeaks(callbacks, buffers);
    }

    [Fact]
    public async Task CancellingTheExportedCall_CancelsTheDelegatesToken()
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        using (var ops = AsyncCallbackOps.Create())
        {
            using var cts = new CancellationTokenSource();
            var started = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            var observed = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            ValueTask<int> call = ops.MapAsync(1, async (v, ct) =>
            {
                ct.Register(() => observed.TrySetResult());
                started.SetResult();
                await Task.Delay(System.Threading.Timeout.Infinite, ct);
                return 0;
            }, cts.Token);
            await started.Task.WaitAsync(Timeout);
            // Handed to Rust once the delegate has returned its (pending) task.
            Assert.True(await Poll.Until(() => RustCallbacks.LiveCancellationSources == 1, Timeout));
            cts.Cancel();
            await Assert.ThrowsAnyAsync<OperationCanceledException>(async () => await call);
            await observed.Task.WaitAsync(Timeout);

            // A delegate that ignores its token: the late result is discarded.
            Assert.True(await Poll.Until(() => RustCallbacks.PendingAsyncCalls == 0, Timeout));
            using var cts2 = new CancellationTokenSource();
            var gate = new TaskCompletionSource<int>(TaskCreationOptions.RunContinuationsAsynchronously);
            // Started inline: TransformAsync awaits nothing before calling the delegate.
            ValueTask<string> ignoring = ops.TransformAsync("x", async (s, ct) => $"{await gate.Task}", cts2.Token);
            Assert.Equal(1, RustCallbacks.PendingAsyncCalls);
            cts2.Cancel();
            await Assert.ThrowsAnyAsync<OperationCanceledException>(async () => await ignoring);
            gate.SetResult(5);
        }
        await AssertNoLeaks(callbacks, buffers);
    }

    [Fact]
    public async Task RegistrationsOnTheTokenOfASynchronousCall_EndWithTheCall()
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        using (var ops = AsyncCallbackOps.Create())
        {
            CancellationTokenRegistration registration = default;
            Assert.Equal(1, await ops.MapInlineAsync(1, (v, ct) =>
            {
                registration = ct.Register(() => { });
                return ValueTask.FromResult((int)v);
            }));
            // The next call on this thread reuses the token's source; a registration still there would run
            // when that call is cancelled.
            Assert.False(registration.Unregister());
        }
        await AssertNoLeaks(callbacks, buffers);
    }

    [Fact]
    public async Task ThousandConcurrentCalls()
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        using (var ops = AsyncCallbackOps.Create())
        {
            // 1,000 exported calls, each awaiting its own delegate call.
            var calls = Enumerable.Range(0, 1000).Select(i => ops.MapAsync((uint)i, async (v, ct) =>
            {
                await Task.Yield();
                return (int)v;
            }).AsTask()).ToArray();
            int[] results = await Task.WhenAll(calls).WaitAsync(Timeout);
            Assert.Equal(Enumerable.Range(0, 1000), results);

            // 1,000 delegate calls pending at once inside one Rust future.
            var release = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            ValueTask<long> sum = ops.SumConcurrentlyAsync(1000, async (v, ct) =>
            {
                await release.Task;
                return v;
            });
            Assert.True(await Poll.Until(() => RustCallbacks.PendingAsyncCalls == 1000, Timeout),
                $"{RustCallbacks.PendingAsyncCalls} pending");
            Assert.Equal(1000, RustCallbacks.LiveCancellationSources);
            release.SetResult();
            Assert.Equal(499500L, await sum.AsTask().WaitAsync(Timeout));
        }
        await AssertNoLeaks(callbacks, buffers);
    }

    [Fact]
    public async Task Stream_AwaitsOneCallPerItem_BreakAndCancelStopIt()
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        using (var ops = AsyncCallbackOps.Create())
        {
            var items = new List<uint>();
            await foreach (uint i in ops.Mapped(5, async (v, ct) => { await Task.Yield(); return v * 10; })) items.Add(i);
            Assert.Equal(new uint[] { 0, 10, 20, 30, 40 }, items);

            // Early break: no call is started for the items not pulled.
            int calls = 0;
            items.Clear();
            await foreach (uint i in ops.Mapped(1000, (v, ct) => { Interlocked.Increment(ref calls); return ValueTask.FromResult(v); }))
            {
                items.Add(i);
                if (i == 4) break;
            }
            Assert.Equal(new uint[] { 0, 1, 2, 3, 4 }, items);
            Assert.True(calls < 1000, $"{calls} calls");

            // Cancelling the enumeration while an item's call is pending cancels that call's token.
            using var cts = new CancellationTokenSource();
            var observed = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            var started = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            _ = started.Task.ContinueWith(_ => cts.Cancel(), TaskScheduler.Default);
            items.Clear();
            await Assert.ThrowsAnyAsync<OperationCanceledException>(async () =>
            {
                await foreach (uint i in ops.Mapped(10, async (v, ct) =>
                {
                    if (v < 2) return v;
                    ct.Register(() => observed.TrySetResult());
                    started.TrySetResult();
                    await Task.Delay(System.Threading.Timeout.Infinite, ct);
                    return v;
                }, cts.Token)) items.Add(i);
            });
            await observed.Task.WaitAsync(Timeout);
            // Items already buffered when the cancellation arrives are not served.
            Assert.Equal(new uint[] { 0, 1 }.Take(items.Count), items);

            // A faulted task ends the stream with its error.
            var e = await Assert.ThrowsAsync<RustFfiException>(async () =>
            {
                await foreach (uint i in ops.Mapped(5, async (v, ct) =>
                {
                    await Task.Yield();
                    return v == 2 ? throw new InvalidOperationException("two") : v;
                })) { }
            });
            Assert.Contains("System.InvalidOperationException: two", e.Message);
        }
        await AssertNoLeaks(callbacks, buffers);
    }

    [Fact]
    public async Task OptionalAsyncFunc_NullIsNone()
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        using (var ops = AsyncCallbackOps.Create())
        {
            Assert.Equal(4u, await ops.MaybeMapAsync(2, (v, ct) => ValueTask.FromResult(v * 2)));
            Assert.Equal(6u, await ops.MaybeMapAsync(2, async (v, ct) => { await Task.Yield(); return v * 3; }));
            Assert.Null(await ops.MaybeMapAsync(2, null));

            // Cancelled while the delegate runs, and before the call starts.
            using var cts = new CancellationTokenSource();
            ValueTask<uint?> call = ops.MaybeMapAsync(1, async (v, ct) =>
            {
                cts.Cancel();
                await Task.Delay(System.Threading.Timeout.Infinite, ct);
                return v;
            }, cts.Token);
            await Assert.ThrowsAnyAsync<OperationCanceledException>(async () => await call);
            await Assert.ThrowsAnyAsync<OperationCanceledException>(async () =>
                await ops.MaybeMapAsync(1, (v, ct) => ValueTask.FromResult(v), cts.Token));
        }
        await AssertNoLeaks(callbacks, buffers);
    }

    [Fact]
    public async Task DisposingTheOwnerMidFlight_TheCallStillCompletes()
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        var gate = new TaskCompletionSource<int>(TaskCreationOptions.RunContinuationsAsynchronously);
        ValueTask<int> call;
        using (var ops = AsyncCallbackOps.Create())
        {
            call = ops.MapAsync(1, async (v, ct) => await gate.Task);
            Assert.True(await Poll.Until(() => RustCallbacks.PendingAsyncCalls == 1, Timeout));
        }
        GC.Collect(2, GCCollectionMode.Forced, blocking: true, compacting: true);
        GC.WaitForPendingFinalizers();
        gate.SetResult(7);
        Assert.Equal(7, await call);
        await AssertNoLeaks(callbacks, buffers);
    }

    [Fact]
    public async Task SynchronousExport_LeavesTheCallToATokioTask()
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        using (var ops = AsyncCallbackOps.Create())
        {
            var done = new TaskCompletionSource<uint>(TaskCreationOptions.RunContinuationsAsynchronously);
            ops.StartDetached(6, async (v, ct) =>
            {
                await Task.Delay(5, ct);
                done.SetResult(v);
            });
            Assert.Equal(6u, await done.Task.WaitAsync(Timeout));
        }
        await AssertNoLeaks(callbacks, buffers);
    }

    // B23 for async delegates: once ProcessExit was raised, the start trampoline completes the call with an error
    // without calling the delegate, and token releases are skipped (B17). The generated trampoline is called
    // directly (as Rust would), with a fake `complete` that runs the writer and records what it wrote.
    [Fact]
    public async Task DelegatesAreNotCalledAfterProcessExit()
    {
        long before = RustCallbacks.LiveCallbacks;
        int calls = 0;
        var gate = new TaskCompletionSource<int>(TaskCreationOptions.RunContinuationsAsynchronously);
        var tokens = new ConcurrentQueue<CancellationToken>();
        nint func = RustCallbacks.Alloc(new Func<uint, CancellationToken, ValueTask<int>>((v, ct) =>
        {
            calls++;
            tokens.Enqueue(ct);
            return v == 0 ? new ValueTask<int>(gate.Task) : ValueTask.FromResult((int)v + 1);
        }));
        s_completions = new ConcurrentQueue<(byte, int, string?)>();
        try
        {
            FfiCancelToken token = Start(func, 41);
            Assert.True(s_completions.TryDequeue(out var done));
            Assert.Equal(((byte)0, 42, (string?)null), done);
            Assert.False(HasRelease(token));

            RustCallbacks.ShutdownStarted = true;
            token = Start(func, 41);
            Assert.Equal(1, calls);
            Assert.True(s_completions.TryDequeue(out done));
            Assert.Equal(((byte)1, 0, (string?)RustCallbacks.ProcessExitingMessage), done);
            RustCallbacks.ShutdownStarted = false;

            // A pending call: its source is handed to "Rust"; a release after ProcessExit leaves it alone.
            long sources = RustCallbacks.LiveCancellationSources;
            token = Start(func, 0);
            Assert.True(HasRelease(token));
            Assert.Equal(sources + 1, RustCallbacks.LiveCancellationSources);
            Assert.Equal(2, tokens.Count);
            CancellationToken pending = tokens.Last();
            RustCallbacks.ShutdownStarted = true;
            Release(token, cancel: 1);
            Assert.Equal(sources + 1, RustCallbacks.LiveCancellationSources);
            Assert.False(pending.IsCancellationRequested);
            RustCallbacks.ShutdownStarted = false;
            Release(token, cancel: 1);
            Assert.Equal(sources, RustCallbacks.LiveCancellationSources);
            Assert.True(pending.IsCancellationRequested);

            // The delegate ignores its token: its result still reaches `complete`, from the thread pool.
            gate.SetResult(9);
            Assert.True(await Poll.Until(() => !s_completions.IsEmpty, Timeout));
            Assert.True(s_completions.TryDequeue(out done));
            Assert.Equal(((byte)0, 9, (string?)null), done);
        }
        finally
        {
            RustCallbacks.ShutdownStarted = false;
            RustCallbacks.Free(func);
        }
        Assert.Equal(before, RustCallbacks.LiveCallbacks);
        Assert.True(await Poll.Until(() => RustCallbacks.PendingAsyncCalls == 0, Timeout));
    }

    private static unsafe FfiCancelToken Start(nint func, uint arg)
    {
        delegate* unmanaged[Cdecl]<nint, void*, nint, delegate* unmanaged[Cdecl]<nint, delegate* unmanaged[Cdecl]<nint, void*, FfiStringSink*, byte>, nint, void>, FfiCancelToken*, void> start =
            &__TaskferryNative_TaskferryExample.__tfy_afn_3u323i32;
        FfiCancelToken token = default;
        start(func, &arg, 0, &FakeComplete, &token);
        return token;
    }

    private static unsafe void Release(FfiCancelToken token, byte cancel) => token.Release(token.State, cancel);

    private static unsafe bool HasRelease(FfiCancelToken token) => token.Release != null;

    private static ConcurrentQueue<(byte Status, int Value, string? Error)> s_completions = new();

    [ThreadStatic]
    private static string? t_errorText;

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void ErrorWrite(nint target, char* chars, nuint len) => t_errorText = new string(chars, 0, (int)len);

    /// <summary>Stands in for Rust's <c>complete</c> of an <c>AsyncFunc&lt;u32, i32&gt;</c>.</summary>
    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void FakeComplete(nint ctx, delegate* unmanaged[Cdecl]<nint, void*, FfiStringSink*, byte> write, nint source)
    {
        delegate* unmanaged[Cdecl]<nint, char*, nuint, void> errorWrite = &ErrorWrite;
        // A sink is (target, write) (see FuncCallbackTests.LayoutParity).
        nint* sink = stackalloc nint[2] { 0, (nint)errorWrite };
        int value = 0;
        t_errorText = null;
        byte status = write(source, &value, (FfiStringSink*)sink);
        s_completions.Enqueue((status, value, t_errorText));
    }
}
