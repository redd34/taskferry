using System.Runtime.InteropServices;
using System.Runtime.CompilerServices;
using Taskferry.Runtime;
using TaskferryExample;
using TaskferryExample.Geometry;
using TaskferryExample.Levels;
using Xunit;

namespace Taskferry.Tests;

/// <summary>Records, enums, Option, string arrays, free functions and namespaces (types_ops.rs).</summary>
public class TypeSurfaceTests
{
    /// <summary>Must match <c>layout_matches_csharp</c> in taskferry-core/src/memory.rs (any pointer size).</summary>
    [Fact]
    public unsafe void OptionLayoutParity()
    {
        int p = Abi.P, a = Abi.DoubleAlign;
        Assert.Equal(2, sizeof(FfiOption<byte>));
        Assert.Equal(8, sizeof(FfiOption<int>));
        Assert.Equal(a + 8, sizeof(FfiOption<double>));
        Assert.Equal(5 * p, sizeof(FfiOption<FfiOwnedSlice>));
        Assert.Equal(6 * p + 8 + 12 * p, sizeof(FfiOutcome<FfiOption<FfiOwnedSlice>>));

        FfiOption<byte> b = default;
        Assert.Equal(1, (byte*)&b.Value - (byte*)&b);
        FfiOption<int> i = default;
        Assert.Equal(4, (byte*)&i.Value - (byte*)&i);
        FfiOption<double> d = default;
        Assert.Equal(a, (byte*)&d.Value - (byte*)&d);
        FfiOption<FfiOwnedSlice> s = default;
        Assert.Equal(p, (byte*)&s.Value - (byte*)&s);
        FfiOutcome<FfiOption<FfiOwnedSlice>> o = default;
        Assert.Equal(6 * p, (byte*)&o.Err - (byte*)&o);
    }

    /// <summary>Must match <c>record_layouts</c> in taskferry-example/src/types_ops.rs (any pointer size).</summary>
    [Fact]
    public void RecordLayoutParity()
    {
        int a = Abi.DoubleAlign;
        Assert.Equal(16, Unsafe.SizeOf<Point>());
        Assert.Equal((a + 36 + a - 1) / a * a, Unsafe.SizeOf<Segment>());
        // Field offsets: the generated load-time check compares them with Rust's (it would have thrown otherwise).
        using var ops = TypeOps.Create();
        Assert.NotNull(NativeMethods.Library);
    }

    [Fact]
    public async Task Records_PassByValue_AndAsZeroCopySlices()
    {
        using var ops = TypeOps.Create();
        Assert.Equal(new Point(1.5, -2), ops.Translate(new Point(1, 1), 0.5, -3));
        Assert.True(new Point(1, 2) == new Point(1, 2) && new Point(1, 2) != new Point(2, 1));
        Assert.Equal(new Point(1, 2).GetHashCode(), new Point(1, 2).GetHashCode());
        Assert.Equal("Point { X = 1, Y = 2 }", new Point(1, 2).ToString());

        var seg = ops.Segment(new Point(0, 0), new Point(3, 4), 99);
        Assert.Equal((byte)7, seg.Kind);
        Assert.Equal(99u, seg.Id);
        Assert.Equal(new Point(3, 4), seg.To);
        Assert.Equal(5.0, ops.Length(seg));

        Point[] points = [new(0, 0), new(2, 0), new(1, 3)];
        Assert.Equal(new Point(1, 1), ops.Centroid(points));
        var empty = Assert.Throws<RustFfiException>(() => ops.Centroid([]));
        Assert.Equal("no points", empty.Message);

        using (var grid = ops.Grid(3))
        {
            Assert.Equal(9, grid.Memory.Length);
            Assert.Equal(new Point(2, 1), grid.Memory.Span[5]);
        }

        using var moved = await ops.TranslateAllAsync(points, 10);
        Assert.Equal([new(10, 0), new(12, 0), new(11, 3)], moved.Memory.ToArray());
    }

    [Fact]
    public void MisalignedRecordSlices_AreCopiedNotRejected()
    {
        // 32-bit .NET only guarantees 4-byte alignment for arrays of 8-byte-aligned structs; any
        // platform can produce a misaligned span with MemoryMarshal.Cast over an offset buffer.
        using var ops = TypeOps.Create();
        Point[] points = [new(0, 0), new(2, 0), new(1, 3)];
        byte[] buffer = new byte[1 + points.Length * Unsafe.SizeOf<Point>()];
        MemoryMarshal.AsBytes(points.AsSpan()).CopyTo(buffer.AsSpan(1));
        ReadOnlySpan<Point> misaligned = MemoryMarshal.Cast<byte, Point>(buffer.AsSpan(1));
        Assert.Equal(new Point(1, 1), ops.Centroid(misaligned));
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task Enums_RoundTrip_AndRejectOutOfRangeValues()
    {
        using var ops = TypeOps.Create();
        Assert.Equal(typeof(byte), Enum.GetUnderlyingType(typeof(Shape)));
        Assert.Equal(typeof(int), Enum.GetUnderlyingType(typeof(Level)));
        Assert.Equal(5, (int)Shape.Triangle);
        Assert.Equal(-1, (int)Level.Low);
        Assert.Equal(0, (int)Level.Mid);

        Assert.Equal(3u, ops.Sides(Shape.Triangle));
        Assert.Equal(Shape.Square, ops.NextShape(Shape.Circle));
        Assert.Equal(Level.Low, ops.LevelOf(-5));
        Assert.Equal(Level.High, ops.LevelOf(50));
        Assert.Equal(-1, await ops.LevelValueAsync(Level.Low));

        // A value C# allows but Rust has no variant for: an error, never undefined behaviour.
        var bad = Assert.Throws<RustFfiException>(() => ops.Sides((Shape)2));
        Assert.Equal(RustErrorCode.Error, bad.Code);
        Assert.Contains("2 is not a valid `Shape` value", bad.Message);
        var badAsync = await Assert.ThrowsAsync<RustFfiException>(() => ops.LevelValueAsync((Level)7).AsTask());
        Assert.Contains("not a valid `Level` value", badAsync.Message);
        Assert.Throws<RustFfiException>(() => ops.MaybeShape((Shape)0));
        Assert.Equal(4u, ops.Sides(Shape.Square)); // still usable after the errors
    }

    [Fact]
    public async Task Options_MapToNullable()
    {
        using var ops = TypeOps.Create();
        long buffersBefore = NativeMethods.Library.LiveBuffers;

        Assert.Equal(4, ops.Half(9));
        Assert.Null(ops.Half(null));
        Assert.Equal(false, ops.Flip(true));
        Assert.Null(ops.Flip(null));
        Assert.Equal("ÉCOLE", ops.Shout("école"));
        Assert.Equal("", ops.Shout(""));
        Assert.Null(ops.Shout(null));
        Assert.Equal(Shape.Triangle, ops.MaybeShape(Shape.Square));
        Assert.Null(ops.MaybeShape(null));

        using (var reversed = ops.Reversed(new byte[] { 1, 2, 3 }))
        {
            Assert.NotNull(reversed);
            Assert.Equal(new byte[] { 3, 2, 1 }, reversed.Memory.ToArray());
        }
        Assert.Null(ops.Reversed(null));
        using (var none = ops.Reversed(ReadOnlyMemory<byte>.Empty))
        {
            Assert.NotNull(none); // Some(empty), not None
            Assert.Equal(0, none.Memory.Length);
        }

        Assert.Equal(new Point(-1, -2), await ops.MirrorAsync(new Point(1, 2)));
        Assert.Null(await ops.MirrorAsync(null));
        Assert.Equal("ABC", await ops.ShoutAsync("abc"));
        Assert.Null(await ops.ShoutAsync(null));

        Assert.Equal(buffersBefore, NativeMethods.Library.LiveBuffers);
    }

    [Fact]
    public async Task StringVectors_DecodeToArrays_AndFreeTheRustBuffers()
    {
        using var ops = TypeOps.Create();
        long buffersBefore = NativeMethods.Library.LiveBuffers;
        Assert.Equal(["a", "βγ", "🦀"], ops.Words(" a βγ  🦀 "));
        Assert.Empty(ops.Words("   "));
        string[] many = await ops.WordsAsync(string.Join(" ", Enumerable.Range(0, 1000)));
        Assert.Equal(1000, many.Length);
        Assert.Equal("999", many[^1]);
        Assert.Equal(buffersBefore, NativeMethods.Library.LiveBuffers);
    }

    [Fact]
    public async Task FreeFunctions_AreStaticMethods_InConfiguredClassesAndNamespaces()
    {
        Assert.Matches(@"^\d+\.\d+\.\d+", TaskferryExampleFunctions.Version());
        Assert.Equal(5, await TaskferryExampleFunctions.AddAsync(2, 3));
        Assert.Equal(new Point(0, 0), Geo.Origin());
        Assert.Equal(5.0, Geo.Distance(new Point(0, 0), new Point(3, 4)));
        Assert.Equal("TaskferryExample.Geometry", typeof(Geo).Namespace);
        Assert.Equal("TaskferryExample.Levels", typeof(Level).Namespace);
    }

    [Fact]
    public void SkippedMethods_AreNotBound()
    {
        Assert.Null(typeof(TypeOps).GetMethod("PushInto"));
        using var ops = TypeOps.Create();
        Assert.Equal(1u, ops.Pushed());
    }

    [Fact]
    public async Task ArcSelfStream_OutlivesDispose()
    {
        var ops = TypeOps.Create();
        uint expected = 0;
        await foreach (uint i in ops.OwnedCount(20))
        {
            Assert.Equal(expected++, i);
            // The stream holds its own Arc: releasing .NET's handle mid-stream is fine.
            if (i == 2) ops.Dispose();
        }
        Assert.Equal(20u, expected);
        Assert.True(ops.IsClosed);
    }
}
