using System.Buffers;
using System.Runtime.InteropServices;
using Taskferry.Runtime;
using TaskferryExample;
using Xunit;

namespace Taskferry.Tests;

/// <summary><c>Option&lt;&amp;str&gt;</c> / <c>Option&lt;&amp;[T]&gt;</c> parameters (option_borrowed_ops.rs, <c>Gate</c>).</summary>
public class OptionBorrowedTests
{
    [Fact]
    public async Task NullEmptyAndNonEmpty_StayDistinct()
    {
        using var ops = OptionBorrowedOps.Create();
        using var gate = Gate.Create();
        gate.Open();
        string longText = new('é', 5000);

        await Check(null, null, "None None");
        // Empty memory is pinned at a null pointer; only the flag tells Rust that it is Some.
        await Check("", ReadOnlyMemory<byte>.Empty, "Some(\"\") Some([])");
        await Check("", Array.Empty<byte>(), "Some(\"\") Some([])");
        await Check("", new byte[] { 1, 2, 3 }.AsMemory(3), "Some(\"\") Some([])");
        await Check(null, new byte[] { 1, 2 }, "None Some([1, 2])");
        await Check("aé🦀", null, "Some(\"aé🦀\") None");
        await Check(longText, new byte[] { 1, 2, 3 }.AsMemory(1), $"Some(\"{longText}\") Some([2, 3])");

        async Task Check(string? text, ReadOnlyMemory<byte>? data, string expected)
        {
            Assert.Equal(expected, ops.Describe(text, data));
            Assert.Equal(expected, await ops.DescribeBlockingAsync(text, data));
            string pinned = await gate.DescribeWhenOpenAsync(text, data);
            Assert.StartsWith(expected + (data is null ? " None" : " Some("), pinned);
        }
    }

    /// <summary>
    /// <c>T[]</c> converts to <c>ReadOnlyMemory&lt;T&gt;</c> before it becomes nullable, so a null array is
    /// empty memory: <c>Some(&amp;[])</c>, as for <c>Option&lt;Vec&lt;T&gt;&gt;</c>; <c>?.AsMemory()</c> keeps the null.
    /// </summary>
    [Fact]
    public void NullArray_IsEmptyNotNone_LikeOptionVec()
    {
        using var ops = OptionBorrowedOps.Create();
        using var types = TypeOps.Create();
        byte[]? array = null;
        Assert.Equal("None Some([])", ops.Describe(null, array));
        Assert.Equal("None None", ops.Describe(null, array?.AsMemory()));
        using IMemoryOwner<byte>? reversed = types.Reversed(array);
        Assert.NotNull(reversed);
        Assert.Equal(0, reversed.Memory.Length);
    }

    [Fact]
    public async Task RecordEnumAndBoolElements_AreValidatedInPlace()
    {
        using var ops = OptionBorrowedOps.Create();
        Point[] points = [new(1, 2), new(3, 4)];
        Shape[] shapes = [Shape.Square, Shape.Circle];
        bool[] flags = [true, false];

        await Check(null, null, null, "None None None");
        await Check(Array.Empty<Point>(), Array.Empty<Shape>(), Array.Empty<bool>(), "Some([]) Some([]) Some([])");
        await Check(points, shapes, flags,
            "Some([Point { x: 1.0, y: 2.0 }, Point { x: 3.0, y: 4.0 }]) Some([Square, Circle]) Some([true, false])");

        shapes[1] = (Shape)2;
        await Rejects(null, shapes, null, "2 is not a valid `Shape` value");
        MemoryMarshal.AsBytes(flags.AsSpan())[1] = 2;
        await Rejects(null, null, flags, "2 is not a valid `bool`");
        Assert.Equal(0, RustTaskBridge.LiveHandles);

        async Task Check(ReadOnlyMemory<Point>? p, ReadOnlyMemory<Shape>? s, ReadOnlyMemory<bool>? f, string expected)
        {
            Assert.Equal(expected, ops.DescribeElements(p, s, f));
            Assert.Equal(expected, await ops.DescribeElementsAsync(p, s, f));
        }

        async Task Rejects(ReadOnlyMemory<Point>? p, ReadOnlyMemory<Shape>? s, ReadOnlyMemory<bool>? f, string message)
        {
            Assert.Contains(message, Assert.Throws<RustFfiException>(() => ops.DescribeElements(p, s, f)).Message);
            Assert.Contains(message, (await Assert.ThrowsAsync<RustFfiException>(async () => await ops.DescribeElementsAsync(p, s, f))).Message);
        }
    }

    [Fact]
    public unsafe void SyncInput_IsPassedWithoutCopy()
    {
        using var ops = OptionBorrowedOps.Create();
        byte[] data = new byte[1024];
        fixed (byte* p = data)
        {
            Assert.Equal((nuint)p, ops.Addr(data));
        }
        Assert.Null(ops.Addr(null));
    }

    /// <summary>
    /// Rust reads the arguments only after compacting GCs ran while the call was pending: the array was
    /// pinned in place, not copied and not moved, and the string's UTF-8 is still there.
    /// </summary>
    [Fact]
    public async Task AsyncInput_IsPinnedWithoutCopy_AcrossCompactingGcs()
    {
        using var gate = Gate.Create();
        // Garbage allocated before the input: compaction would slide an unpinned input down.
        object?[]? garbage = Enumerable.Range(0, 1000).Select(i => new byte[64 + i]).ToArray<object?>();
        byte[] data = [1, 2, 3];
        ValueTask<string> some = gate.DescribeWhenOpenAsync("text", data);
        ValueTask<string> empty = gate.DescribeWhenOpenAsync("", ReadOnlyMemory<byte>.Empty);
        ValueTask<string> none = gate.DescribeWhenOpenAsync(null, null);
        Assert.True(await Poll.Until(() => gate.InFlight() == 3, TimeSpan.FromSeconds(5)));

        garbage = null;
        for (int i = 0; i < 3; i++) GC.Collect(2, GCCollectionMode.Aggressive, blocking: true, compacting: true);
        Assert.False(some.IsCompleted);
        gate.Open();

        Assert.Equal($"Some(\"text\") Some([1, 2, 3]) Some({AddressOf(data)})", await some);
        Assert.StartsWith("Some(\"\") Some([]) Some(", await empty);
        Assert.Equal("None None None", await none);

        static unsafe nuint AddressOf(byte[] data)
        {
            fixed (byte* p = data) return (nuint)p;
        }
    }

    /// <summary>The pin lasts until completion and no longer: it alone keeps a disposed owner's buffer alive.</summary>
    [Fact]
    public async Task AsyncInput_IsUnpinnedOnCompletion()
    {
        long before = NativeMethods.Library.LiveBuffers;
        using var gate = Gate.Create();
        using var ops = StressOps.Create();
        IMemoryOwner<byte> owner = ops.Transform([0xFE, 0xFD]);
        ValueTask<string> pending = gate.DescribeWhenOpenAsync(null, owner.Memory);
        owner.Dispose();
        Assert.Equal(before + 1, NativeMethods.Library.LiveBuffers);
        gate.Open();
        Assert.StartsWith("None Some([1, 2]) ", await pending);
        Assert.Equal(before, NativeMethods.Library.LiveBuffers);
    }
}
