using System.Buffers;
using System.Runtime.InteropServices;
using Taskferry.Runtime;
using TaskferryExample;
using Xunit;

namespace Taskferry.Tests;

/// <summary><c>&amp;[bool]</c> / <c>Vec&lt;bool&gt;</c> parameters, returns and stream items (bool_ops.rs).</summary>
public class BoolElementTests
{
    /// <summary>A <c>bool[]</c> whose element <paramref name="at"/> holds the byte 2 (possible in C# via
    /// reinterpretation; not a valid Rust <c>bool</c>).</summary>
    private static bool[] WithInvalid(int length, int at)
    {
        var flags = new bool[length];
        MemoryMarshal.AsBytes(flags.AsSpan())[at] = 2;
        return flags;
    }

    private static bool[] Pattern(int n) => Enumerable.Range(0, n).Select(i => i % 2 == 0).ToArray();

    [Fact]
    public void BoolElementsAreOneByte() => Assert.Equal(1, sizeof(bool));

    [Fact]
    public async Task RoundTrip_SyncAndAsync()
    {
        long buffersBefore = NativeMethods.Library.LiveBuffers;
        using var ops = BoolOps.Create();
        Assert.Equal(2u, ops.CountTrue([true, false, true, false]));
        Assert.Equal(0u, ops.CountTrue([]));

        using (var negated = ops.Negate([true, false, false]))
        {
            Assert.Equal([false, true, true], negated.Memory.ToArray());
        }
        using (var empty = ops.Negate([]))
        {
            Assert.Equal(0, empty.Memory.Length);
        }

        using (var pattern = ops.Pattern(5))
        {
            Assert.Equal(Pattern(5), pattern.Memory.ToArray());
        }
        Assert.Contains("1001 flags is too many", Assert.Throws<RustFfiException>(() => ops.Pattern(1001)).Message);

        Assert.Null(ops.MaybeNegate(null));
        using (var some = ops.MaybeNegate(new[] { false, true }))
        {
            Assert.NotNull(some);
            Assert.Equal([true, false], some.Memory.ToArray());
        }
        using (var someEmpty = ops.MaybeNegate(ReadOnlyMemory<bool>.Empty))
        {
            Assert.NotNull(someEmpty); // Some(empty), not None
            Assert.Equal(0, someEmpty.Memory.Length);
        }

        bool[] many = Enumerable.Range(0, 100_000).Select(i => i % 3 == 0).ToArray();
        Assert.Equal((uint)many.Count(f => f), await ops.CountTrueAsync(many));
        Assert.Equal((uint)many.Count(f => f), await ops.CountTrueBlockingAsync(many));
        using (var negated = await ops.NegateAsync(many))
        {
            Assert.Equal(many.Select(f => !f), negated.Memory.ToArray());
            // Rust only ever hands out 0 / 1 bytes.
            Assert.All(MemoryMarshal.AsBytes(negated.Memory.Span).ToArray(), b => Assert.True(b <= 1));
        }

        Assert.Equal(buffersBefore, NativeMethods.Library.LiveBuffers);
    }

    [Fact]
    public async Task InvalidBytes_AreRejectedByRust()
    {
        long buffersBefore = NativeMethods.Library.LiveBuffers;
        using var ops = BoolOps.Create();
        bool[] bad = WithInvalid(5, 3);
        const string Message = "2 is not a valid `bool` (expected 0 or 1)";

        Assert.Contains(Message, Assert.Throws<RustFfiException>(() => ops.CountTrue(bad)).Message);
        Assert.Contains(Message, Assert.Throws<RustFfiException>(() => ops.Negate(bad).Dispose()).Message);
        Assert.Contains(Message, Assert.Throws<RustFfiException>(() => ops.MaybeNegate(bad)?.Dispose()).Message);
        Assert.Contains(Message, (await Assert.ThrowsAsync<RustFfiException>(async () => await ops.CountTrueAsync(bad))).Message);
        Assert.Contains(Message, (await Assert.ThrowsAsync<RustFfiException>(async () => await ops.CountTrueBlockingAsync(bad))).Message);
        Assert.Contains(Message, (await Assert.ThrowsAsync<RustFfiException>(async () => (await ops.NegateAsync(bad)).Dispose())).Message);
        var e = await Assert.ThrowsAsync<RustFfiException>(async () =>
        {
            await foreach (var chunk in ops.Chunks(bad, 2)) chunk.Dispose();
        });
        Assert.Contains(Message, e.Message);

        // Valid input still works afterwards.
        Assert.Equal(1u, ops.CountTrue([true]));
        Assert.Equal(buffersBefore, NativeMethods.Library.LiveBuffers);
    }

    [Fact]
    public async Task Stream_YieldsBoolChunks()
    {
        long buffersBefore = NativeMethods.Library.LiveBuffers;
        using var ops = BoolOps.Create();
        bool[] flags = Pattern(10);
        var chunks = new List<bool[]>();
        await foreach (IMemoryOwner<bool> chunk in ops.Chunks(flags, 3))
        {
            using (chunk) chunks.Add(chunk.Memory.ToArray());
        }
        Assert.Equal([3, 3, 3, 1], chunks.Select(c => c.Length));
        Assert.Equal(flags, chunks.SelectMany(c => c));

        // Early break: prefetched chunks are freed by the enumerator.
        await foreach (IMemoryOwner<bool> chunk in ops.Chunks(Pattern(100), 1))
        {
            chunk.Dispose();
            break;
        }
        Assert.Equal(buffersBefore, NativeMethods.Library.LiveBuffers);
    }
}
