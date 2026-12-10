using System.Text;
using Taskferry.Runtime;
using TaskferryExample;
using Xunit;

namespace Taskferry.Tests;

/// <summary>String-array parameters, enums in records and slices, and <c>Option&lt;String&gt;</c> parameters
/// (callback_ops.rs <c>SurfaceOps</c>, types_ops.rs).</summary>
public class StringAndEnumSurfaceTests
{
    /// <summary>Must match <c>callback_ops::tests::pixel_layout</c>.</summary>
    [Fact]
    public void PixelLayoutParity()
    {
        // [size, offset(at), offset(shape), offset(weight)]; also checked against Rust when the library loads.
        int size = (20 + Abi.DoubleAlign - 1) / Abi.DoubleAlign * Abi.DoubleAlign; // Point (2 x f64), u8, u16, padded
        Assert.Equal([size, 0, 16, 18], Pixel.__TaskferryLayout().Select(v => (int)v));
    }

    [Fact]
    public async Task StringArrays_RoundTrip_SyncAsyncAndStream()
    {
        using var ops = SurfaceOps.Create();
        Assert.Equal("a, b, ç", ops.Join(["a", "b", "ç"], ", "));
        Assert.Equal("", ops.Join([], "-"));
        Assert.Equal("-x-", ops.Join(["", "x", ""], "-"));
        Assert.Equal((nuint)5, ops.TotalLen(["ab", "", "çd"]));

        var many = Enumerable.Range(0, 2000).Select(i => new string((char)('a' + i % 26), i % 300) + "€").ToArray();
        Assert.Equal((nuint)many.Sum(Encoding.UTF8.GetByteCount), ops.TotalLen(many));
        Assert.Equal(string.Concat(many), await ops.JoinAsync(many));

        Assert.Equal("xyz", await ops.JoinAsync(["x", "y", "z"]));
        Assert.Equal(["A", "SS", ""], await ops.UpperAllAsync(["a", "ß", ""]));

        var echoed = new List<string>();
        await foreach (string w in ops.EchoWords(["p", "", "q"])) echoed.Add(w);
        Assert.Equal(["p", "", "q"], echoed);

        Assert.Throws<ArgumentNullException>(() => ops.Join(["a", null!], ","));
    }

    [Fact]
    public async Task EnumSlicesAndVectors_AreValidatedInRust()
    {
        using var ops = SurfaceOps.Create();
        Assert.Equal(7u, ops.Sides([Shape.Square, Shape.Triangle, Shape.Circle]));
        Assert.Equal(0u, ops.Sides([]));
        var e = Assert.Throws<RustFfiException>(() => ops.Sides([Shape.Square, (Shape)2]));
        Assert.Contains("not a valid `Shape`", e.Message);

        using (var reversed = ops.ReversedShapes([Shape.Circle, Shape.Square, Shape.Triangle]))
        {
            Assert.Equal([Shape.Triangle, Shape.Square, Shape.Circle], reversed.Memory.ToArray());
        }
        Assert.Throws<RustFfiException>(() => ops.ReversedShapes([(Shape)0]).Dispose());

        using (var copy = await ops.ShapesAsync(new[] { Shape.Triangle, Shape.Circle }))
        {
            Assert.Equal([Shape.Triangle, Shape.Circle], copy.Memory.ToArray());
        }
        await Assert.ThrowsAsync<RustFfiException>(async () => (await ops.ShapesAsync(new[] { (Shape)200 })).Dispose());
    }

    [Fact]
    public void RecordsHoldingEnums_PassByValueInSlicesAndVectors_AndAreValidated()
    {
        using var ops = SurfaceOps.Create();
        var p = new Pixel(new Point(1, 2), Shape.Square, 3);
        Assert.Equal(new Pixel(new Point(1, 2), Shape.Triangle, 3), ops.Reshape(p, Shape.Triangle));
        var bad = new Pixel(new Point(0, 0), (Shape)9, 1);
        Assert.Contains("not a valid `Shape`", Assert.Throws<RustFfiException>(() => ops.Reshape(bad, Shape.Circle)).Message);

        Pixel[] pixels = [p, new Pixel(new Point(5, 5), Shape.Circle, 9), new Pixel(default, Shape.Triangle, 4)];
        Assert.Equal(pixels[1], ops.Heaviest(pixels));
        Assert.Throws<RustFfiException>(() => ops.Heaviest([p, bad]));
        Assert.Equal("no pixels", Assert.Throws<RustFfiException>(() => ops.Heaviest([])).Message);

        using (var made = ops.Pixels(4))
        {
            Assert.Equal(new Pixel(new Point(3, 0), Shape.Triangle, 3), made.Memory.Span[3]);
            Assert.Equal(Shape.Square, made.Memory.Span[0].Shape);
        }

        Assert.Null(ops.MaybePixel(null));
        Assert.Equal((ushort)4, ops.MaybePixel(p)!.Value.Weight);
        Assert.Throws<RustFfiException>(() => ops.MaybePixel(bad));
    }

    [Fact]
    public void OptionalStrings_NullEmptyShortAndLong_RoundTrip()
    {
        using var ops = TypeOps.Create();
        Assert.Null(ops.Shout(null));
        Assert.Equal("", ops.Shout(""));
        Assert.Equal("SS", ops.Shout("ß"));
        string longText = new('q', 5000);
        Assert.Equal(longText.ToUpperInvariant(), ops.Shout(longText));
    }
}
