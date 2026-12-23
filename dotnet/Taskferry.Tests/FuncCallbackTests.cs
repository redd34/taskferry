using System.Collections.Concurrent;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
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
        Assert.Equal(2 * Abi.P, sizeof(FfiSliceSink));
        var slices = default(FfiSliceSink);
        Assert.Equal(Abi.P, (byte*)&slices.Write - (byte*)&slices);
        // Option<Pixel>: the tag, then the record at f64 alignment.
        var maybe = default(FfiOption<Pixel>);
        Assert.Equal(Abi.DoubleAlign, (byte*)&maybe.Value - (byte*)&maybe);
        Assert.Equal(Abi.DoubleAlign + sizeof(Pixel), sizeof(FfiOption<Pixel>));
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

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static void ThrowBoom() => throw new InvalidOperationException("boom");

    private sealed class BadStackTraceException : Exception
    {
        public override string? StackTrace => throw new NotSupportedException();
    }

    [Fact]
    public async Task StackTrace_ReachesRustOnlyWhileBacktraceCaptureIsOn()
    {
        const string text = ".NET callback threw System.InvalidOperationException: boom";
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        try
        {
            using var ops = FuncOps.Create();
            NativeMethods.Library.SetBacktraceCapture(false);
            Assert.Equal([text], ops.DescribeFailure(ThrowBoom));

            NativeMethods.Library.SetBacktraceCapture(true);
            string[] failure = ops.DescribeFailure(ThrowBoom);
            Assert.Equal(2, failure.Length);
            Assert.Equal(text, failure[0]); // the text does not change
            Assert.Contains($"{nameof(FuncCallbackTests)}.{nameof(ThrowBoom)}()", failure[1]);
            Assert.Empty(ops.DescribeFailure(() => { }));
            Assert.Equal("exception:System.InvalidOperationException: boom", ops.CheckedCall(1, _ => { ThrowBoom(); return 0; }));
            // `?` passes on the text only.
            var e = Assert.Throws<RustFfiException>(() => ops.SumMapped(1, _ => { ThrowBoom(); return 0; }));
            Assert.Equal(text, e.Message);
            Assert.Null(e.RustBacktrace);
            // A throwing StackTrace getter: Rust still gets the text.
            Assert.Single(ops.DescribeFailure(() => throw new BadStackTraceException()));
        }
        finally
        {
            NativeMethods.Library.ResetBacktraceCapture();
        }
        await AssertNoLeaks(callbacks, buffers);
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
    public async Task OptionReturns_SomeAndNone()
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        using (var ops = FuncOps.Create())
        {
            using (var kept = ops.FilterMap(10, i => i % 3 == 0 ? i * 10 : null))
                Assert.Equal([0u, 30, 60, 90], kept.Memory.ToArray());
            using (var none = ops.FilterMap(5, _ => null))
                Assert.Equal(0, none.Memory.Length);

            Assert.Null(ops.MaybeFlag(() => null));
            Assert.True(ops.MaybeFlag(() => true));
            Assert.False(ops.MaybeFlag(() => false));

            Assert.Null(ops.MaybeName(1, _ => null));
            Assert.Equal("", ops.MaybeName(1, _ => ""));
            Assert.Equal("n=7 ✓ 🦀", ops.MaybeName(7, v => $"n={v} ✓ 🦀"));

            Assert.Null(ops.MaybeShape(Shape.Circle, _ => null));
            Assert.Equal(Shape.Triangle, ops.MaybeShape(Shape.Square, _ => Shape.Triangle));

            var pixel = new Pixel(new Point(-1, 7), Shape.Square, 300);
            Assert.Null(ops.MaybePixel(() => null));
            Assert.Equal(pixel, ops.MaybePixel(() => pixel));
        }
        await AssertNoLeaks(callbacks, buffers);
    }

    [Fact]
    public async Task VecReturns_AreCopiedIntoRust_EmptyAndLarge()
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        using (var ops = FuncOps.Create())
        {
            using (var empty = ops.Values(0, n => new uint[n]))
                Assert.Equal(0, empty.Memory.Length);
            using (var none = ops.Values(3, _ => default))
                Assert.Equal(0, none.Memory.Length);

            // 1M elements: Rust copies them before the trampoline returns; the .NET array may then go.
            uint[] big = Enumerable.Range(0, 1_000_000).Select(i => (uint)i * 7).ToArray();
            using (var copy = ops.Values(0, _ => big))
            {
                Assert.True(copy.Memory.Span.SequenceEqual(big));
                big[0] = 99; // not shared
                Assert.Equal(0u, copy.Memory.Span[0]);
            }

            // A slice of a larger array.
            uint[] backing = [1, 2, 3, 4, 5];
            using (var middle = ops.Values(0, _ => backing.AsMemory(1, 3)))
                Assert.Equal([2u, 3, 4], middle.Memory.ToArray());

            var pixels = new[] { new Pixel(new Point(1, 2), Shape.Circle, 3), new Pixel(new Point(4, 5), Shape.Triangle, 6) };
            using (var echoed = ops.Pixels(() => pixels))
                Assert.Equal(pixels, echoed.Memory.ToArray());
            using (var shapes = ops.Shapes(() => new[] { Shape.Square, Shape.Circle }))
                Assert.Equal([Shape.Square, Shape.Circle], shapes.Memory.ToArray());
            using (var flags = ops.Flags(() => new[] { true, false, true }))
                Assert.Equal([true, false, true], flags.Memory.ToArray());

            using (var doubles = ops.MaybeDoubles(() => new[] { 0.5, -1e300, double.NaN }))
                Assert.Equal([0.5, -1e300, double.NaN], doubles!.Memory.ToArray());
            Assert.Null(ops.MaybeDoubles(() => null));
            using (var emptyDoubles = ops.MaybeDoubles(() => Array.Empty<double>()))
                Assert.Equal(0, emptyDoubles!.Memory.Length);

            Assert.Equal(["a", "", "ö🦀", "a"], ops.Words(2, n => ["a", "", "ö🦀", "a"]));
            Assert.Empty(ops.Words(0, _ => []));
            string[] many = Enumerable.Range(0, 10_000).Select(i => i.ToString()).ToArray();
            Assert.Equal(many, ops.Words(0, _ => many));

            // On a Tokio worker.
            Assert.Equal(4950UL, await ops.TotalLenAsync(100, i => new uint[i]));
        }
        await AssertNoLeaks(callbacks, buffers);
    }

    [Fact]
    public async Task InvalidOrNullVecReturns_AreAnErrInRust()
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        using (var ops = FuncOps.Create())
        {
            var e = Assert.Throws<RustFfiException>(() => ops.Shapes(() => new[] { Shape.Circle, (Shape)2 }));
            Assert.Contains("returned an invalid value", e.Message);
            Assert.Contains("Shape", e.Message);
            // An enum inside a record element.
            e = Assert.Throws<RustFfiException>(() => ops.Pixels(() => new[] { new Pixel(default, Shape.Circle, 1), new Pixel(default, (Shape)200, 1) }));
            Assert.Contains("returned an invalid value", e.Message);
            // A `bool` element holding a byte other than 0 / 1.
            bool[] badFlags = [true, false];
            MemoryMarshal.AsBytes(badFlags.AsSpan())[1] = 2;
            e = Assert.Throws<RustFfiException>(() => ops.Flags(() => badFlags));
            Assert.Contains("returned an invalid value", e.Message);
            // In an Option.
            e = Assert.Throws<RustFfiException>(() => ops.MaybeShape(Shape.Circle, _ => (Shape)3));
            Assert.Contains("returned an invalid value", e.Message);
            e = Assert.Throws<RustFfiException>(() => ops.MaybePixel(() => new Pixel(default, (Shape)9, 1)));
            Assert.Contains("returned an invalid value", e.Message);

            // Delegate exceptions and null arrays / strings are exceptions in Rust.
            e = Assert.Throws<RustFfiException>(() => ops.Values(1, _ => throw new InvalidOperationException("no values")));
            Assert.Equal(".NET callback threw System.InvalidOperationException: no values", e.Message);
            e = Assert.Throws<RustFfiException>(() => ops.Words(1, _ => null!));
            Assert.Contains("returned null", e.Message);
            e = Assert.Throws<RustFfiException>(() => ops.Words(1, _ => ["a", null!]));
            Assert.Contains("holding null", e.Message);
            e = Assert.Throws<RustFfiException>(() => ops.MaybeName(1, _ => throw new FormatException("name")));
            Assert.Contains("System.FormatException: name", e.Message);

            // Rust keeps working.
            using var ok = ops.Shapes(() => new[] { Shape.Triangle });
            Assert.Equal([Shape.Triangle], ok.Memory.ToArray());
        }
        await AssertNoLeaks(callbacks, buffers);
    }

    private static int s_sliceWrites;
    private static string? s_errorText;

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void SliceWrite(nint target, void* items, nuint len) => s_sliceWrites++;

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void ErrorWrite(nint target, char* chars, nuint len) => s_errorText = new string(chars, 0, (int)len);

    // B23 for the new return shapes: after ProcessExit the trampoline neither calls the delegate nor
    // writes the sink. Called directly (as Rust would), with sinks whose writes are recorded.
    [Fact]
    public unsafe void VecDelegatesAreNotCalledAfterProcessExit()
    {
        long before = RustCallbacks.LiveCallbacks;
        int calls = 0;
        nint func = RustCallbacks.Alloc(new Func<uint, ReadOnlyMemory<uint>>(n => { calls++; return new uint[n]; }));
        delegate* unmanaged[Cdecl]<nint, void*, void*, FfiStringSink*, byte> call = &__TaskferryNative_TaskferryExample.__tfy_fn_3u32V3u32;
        delegate* unmanaged[Cdecl]<nint, void*, nuint, void> sliceWrite = &SliceWrite;
        delegate* unmanaged[Cdecl]<nint, char*, nuint, void> errorWrite = &ErrorWrite;
        // Two sinks, each (target, write) (see LayoutParity).
        nint* raw = stackalloc nint[4] { 0, (nint)sliceWrite, 0, (nint)errorWrite };
        var slices = (FfiSliceSink*)raw;
        var error = (FfiStringSink*)(raw + 2);
        s_sliceWrites = 0;
        s_errorText = null;
        try
        {
            uint arg = 3;
            Assert.Equal(0, call(func, &arg, slices, error));
            Assert.Equal((1, 1), (calls, s_sliceWrites));

            RustCallbacks.ShutdownStarted = true;
            Assert.Equal(1, call(func, &arg, slices, error));
            Assert.Equal((1, 1), (calls, s_sliceWrites));
            Assert.Equal(RustCallbacks.ProcessExitingMessage, s_errorText);
        }
        finally
        {
            RustCallbacks.ShutdownStarted = false;
            RustCallbacks.Free(func);
        }
        Assert.Equal(before, RustCallbacks.LiveCallbacks);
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
    public async Task OptionalFunc_NullIsNone()
    {
        long callbacks = RustCallbacks.LiveCallbacks, buffers = NativeMethods.Library.LiveBuffers;
        using (var ops = FuncOps.Create())
        {
            Assert.Equal(42u, ops.MaybeMap(21, v => v * 2));
            Assert.Null(ops.MaybeMap(21, null));
            var e = Assert.Throws<RustFfiException>(() => ops.MaybeMap(1, _ => throw new FormatException("bad")));
            Assert.Equal(".NET callback threw System.FormatException: bad", e.Message);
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
