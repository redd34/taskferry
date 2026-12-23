using System.Collections.Concurrent;
using Taskferry.Runtime;
using TaskferryExample;
using Xunit;

namespace Taskferry.Tests;

/// <summary>.NET delegates passed to Rust <c>Func&lt;A, R&gt;</c> parameters (func_callback_ops.rs).</summary>
public class FuncCallbackTests
{
    private static readonly TimeSpan Timeout = TimeSpan.FromSeconds(10);

    /// <summary>Delegates released, no call contexts or Rust buffers left behind.</summary>
    private static async Task AssertNoLeaks(long callbacks, long buffers)
    {
        Assert.True(await Poll.Until(() => RustCallbacks.LiveCallbacks == callbacks, Timeout),
            $"{RustCallbacks.LiveCallbacks} callbacks still held by Rust, expected {callbacks}");
        Assert.True(await Poll.Until(() => RustTaskBridge.LiveHandles == 0, Timeout),
            $"{RustTaskBridge.LiveHandles} call handles still live");
        Assert.Equal(buffers, NativeMethods.Library.LiveBuffers);
    }

    /// <summary>Must match <c>func_callback_ops::tests::func_layouts</c> and <c>callback::func::tests::string_sink_layout</c>.</summary>
    [Fact]
    public unsafe void LayoutParity()
    {
        Assert.Equal(2 * Abi.P, sizeof(FfiStringSink));
        var sink = default(FfiStringSink);
        Assert.Equal(Abi.P, (byte*)&sink.Write - (byte*)&sink);
        // Point (two f64) then f64.
        Assert.Equal(24, sizeof(__TaskferryNative_TaskferryExample.__tfy_fnargs_5Point3f64));
        var moved = default(__TaskferryNative_TaskferryExample.__tfy_fnargs_5Point3f64);
        Assert.Equal(16, (byte*)&moved.Item1 - (byte*)&moved);
        // i64 then a bool byte, padded to i64 alignment.
        int a = Abi.DoubleAlign;
        Assert.Equal((9 + a - 1) / a * a, sizeof(__TaskferryNative_TaskferryExample.__tfy_fnargs_3i644bool));
    }

    [Fact]
    public async Task SyncCalls_ReturnPrimitivesBoolsRecordsEnumsAndStrings()
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        using (var ops = FuncOps.Create())
        {
            int caller = Environment.CurrentManagedThreadId;
            bool sameThread = true;
            Assert.Equal(100L, ops.SumMapped(5, i =>
            {
                sameThread &= Environment.CurrentManagedThreadId == caller;
                return (int)i * 10;
            }));
            Assert.True(sameThread);
            Assert.Equal(-3L, ops.SumMapped(3, _ => -1));
            Assert.Equal(4u, ops.CountMatching(10, i => i % 3 == 0));
            Assert.Equal(0u, ops.CountMatching(10, _ => false));

            Assert.Equal(new Point(3, 2.5), ops.MovePoint(new Point(1, 2), 0.5, (p, by) => new Point(p.X + 2, p.Y + by)));
            Assert.Equal(Shape.Triangle, ops.NextShape(Shape.Square, s => s == Shape.Square ? Shape.Triangle : Shape.Circle));
            var pixel = new Pixel(new Point(-1, 7), Shape.Square, 300);
            Assert.Equal(pixel, ops.MakePixel(() => pixel));
            Assert.Equal("-5/True|rust", ops.FormatPair(-5, true, (n, b) => $"{n}/{b}"));
            Assert.Equal("ok:42", ops.CheckedCall(21, v => v * 2));
            Assert.Equal(12u, TaskferryExampleFunctions.ApplyTwice(3, v => v * 2));
        }
        await AssertNoLeaks(callbacks, buffers);
    }

    [Theory]
    [InlineData("")]
    [InlineData("plain ascii")]
    [InlineData("héllo wörld ✓ 🦀 日本語")]
    public async Task Strings_RoundTrip(string input)
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        using (var ops = FuncOps.Create())
        {
            string? seen = null;
            Assert.Equal(input + "→", ops.Transform(input, s => { seen = s; return s + "→"; }));
            Assert.Equal(input, seen);
            Assert.Equal(input + "→", ops.TransformStr(input, s => s + "→"));
            Assert.Equal("", ops.Transform(input, _ => ""));
            string big = new('ж', 100_000);
            Assert.Equal(big, ops.Transform(input, _ => big));
        }
        await AssertNoLeaks(callbacks, buffers);
    }

    [Fact]
    public async Task Strings_NullIsAnError_LoneSurrogatesAreReplaced()
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        using (var ops = FuncOps.Create())
        {
            var e = Assert.Throws<RustFfiException>(() => ops.Transform("x", _ => null!));
            Assert.Contains("returned null", e.Message);
            Assert.Equal("a�b", ops.Transform("x", _ => "a\uD800b"));
        }
        await AssertNoLeaks(callbacks, buffers);
    }

    [Fact]
    public async Task ThrowingDelegate_IsAnErrInRust_NotAnUnhandledException()
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        var raised = new ConcurrentQueue<object>();
        UnhandledExceptionEventHandler record = (_, e) => raised.Enqueue(e.ExceptionObject);
        RustCallbacks.UnhandledException += record;
        try
        {
            using var ops = FuncOps.Create();
            Assert.Equal("exception:System.InvalidOperationException: boom",
                ops.CheckedCall(1, _ => throw new InvalidOperationException("boom")));

            // `?` turns it into a RustError: the .NET call completes with a RustFfiException.
            var e = Assert.Throws<RustFfiException>(() => ops.SumMapped(5, i => i == 2 ? throw new FormatException("bad 2") : 1));
            Assert.Equal(".NET callback threw System.FormatException: bad 2", e.Message);
            Assert.False(e.IsPanic);

            // Action<..> bound to Func<A, ()>: Rust sees each exception.
            Assert.Equal(2u, ops.CountFailures(4, i => { if (i % 2 == 0) throw new Exception("even"); }));

            // Async, on a Tokio worker.
            var ae = await Assert.ThrowsAsync<RustFfiException>(async () =>
                await ops.SumMappedAsync(50, i => i == 40 ? throw new TimeoutException("late") : 1));
            Assert.Contains("System.TimeoutException: late", ae.Message);

            // A throwing Message getter still yields an error, with the type name.
            Assert.Equal($"exception:{typeof(BadMessageException).FullName}",
                ops.CheckedCall(1, _ => throw new BadMessageException()));

            // Rust keeps working.
            Assert.Equal(10L, ops.SumMapped(10, _ => 1));
            Assert.Empty(raised);
        }
        finally
        {
            RustCallbacks.UnhandledException -= record;
        }
        await AssertNoLeaks(callbacks, buffers);
    }

    private sealed class BadMessageException : Exception
    {
        public override string Message => throw new NotSupportedException();
    }

    [Fact]
    public async Task UndefinedEnumValues_AreAnErrInRust()
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        using (var ops = FuncOps.Create())
        {
            var e = Assert.Throws<RustFfiException>(() => ops.NextShape(Shape.Circle, _ => (Shape)2));
            Assert.Contains("returned an invalid value", e.Message);
            Assert.Contains("Shape", e.Message);
            // Inside a record.
            e = Assert.Throws<RustFfiException>(() => ops.MakePixel(() => new Pixel(default, (Shape)200, 1)));
            Assert.Contains("returned an invalid value", e.Message);
            Assert.Equal(Shape.Circle, ops.NextShape(Shape.Circle, s => s));
        }
        await AssertNoLeaks(callbacks, buffers);
    }

    [Fact]
    public async Task AsyncMethods_CallFromTokioWorkers()
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        using (var ops = FuncOps.Create())
        {
            var threads = new ConcurrentDictionary<int, byte>();
            long sum = await ops.SumMappedAsync(100, i =>
            {
                // Call 0 runs on the calling thread if Rust's timer has already expired at the first poll. Rust yields
                // after it, so the others are always on Tokio workers.
                if (i > 0) threads.TryAdd(Environment.CurrentManagedThreadId, 0);
                return (int)i;
            });
            Assert.Equal(4950L, sum);
            Assert.DoesNotContain(Environment.CurrentManagedThreadId, threads.Keys);

            // Many async calls in flight at once, each with its own delegate.
            var calls = Enumerable.Range(0, 200)
                .Select(k => ops.SumMappedAsync(20, i => (int)i + k).AsTask())
                .ToArray();
            long[] sums = await Task.WhenAll(calls);
            Assert.Equal(Enumerable.Range(0, 200).Select(k => 190L + 20L * k), sums);
        }
        await AssertNoLeaks(callbacks, buffers);
    }

    [Fact]
    public async Task FanOut_10kConcurrentCallsFrom8Threads()
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        using (var ops = FuncOps.Create())
        {
            var threads = new ConcurrentDictionary<int, byte>();
            ulong total = await ops.FanOutAsync(v =>
            {
                threads.TryAdd(Environment.CurrentManagedThreadId, 0);
                return v * 2;
            }, 10_000, 8);
            Assert.Equal(99_990_000UL, total);
            Assert.True(threads.Count >= 8, $"calls ran on {threads.Count} threads, expected 8");

            var e = await Assert.ThrowsAsync<RustFfiException>(async () =>
                await ops.FanOutAsync(v => v == 7_777 ? throw new ArithmeticException("7777") : v, 10_000, 8));
            Assert.Contains("System.ArithmeticException: 7777", e.Message);
        }
        await AssertNoLeaks(callbacks, buffers);
    }

    [Fact]
    public async Task Stream_OwnsItsFunc_AndSurfacesItsErrors()
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        using (var ops = FuncOps.Create())
        {
            var items = new List<uint>();
            await foreach (uint i in ops.Mapped(5, v => v + 1)) items.Add(i);
            Assert.Equal([1u, 2, 3, 4, 5], items);

            items.Clear();
            var e = await Assert.ThrowsAsync<RustFfiException>(async () =>
            {
                await foreach (uint i in ops.Mapped(5, v => v == 2 ? throw new InvalidOperationException("two") : v)) items.Add(i);
            });
            Assert.Equal([0u, 1], items);
            Assert.Contains("two", e.Message);
        }
        await AssertNoLeaks(callbacks, buffers);
    }
}
