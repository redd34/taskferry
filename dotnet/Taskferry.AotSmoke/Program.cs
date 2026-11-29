// NativeAOT smoke test: exercises sync, async, zero-copy and streaming bindings.
using TaskferryExample;

using var ops = StressOps.Create();

if (ops.Add(40, 2) != 42) return Fail("sync call");
if (ops.Greet("AOT") != "Hello, AOT!") return Fail("string round-trip");

byte[] input = [1, 2, 3];
using (var owner = await ops.TransformAsync(input))
{
    if (!owner.Memory.Span.SequenceEqual<byte>([0xFE, 0xFD, 0xFC])) return Fail("async zero-copy");
}

uint sum = 0;
await foreach (uint i in ops.CountStream(100)) sum += i;
if (sum != 4950) return Fail("stream");

try
{
    await ops.PanicAsync();
    return Fail("panic was swallowed");
}
catch (Taskferry.Runtime.RustFfiException e) when (e.IsPanic && e.Message.Contains("boom"))
{
}

// Records, enums, Option, string arrays and free functions.
using (var types = TypeOps.Create())
{
    if (types.Translate(new Point(1, 2), 1, 1) != new Point(2, 3)) return Fail("record by value");
    using (var grid = types.Grid(2))
    {
        if (grid.Memory.Span[3] != new Point(1, 1)) return Fail("record slice");
    }
    if (types.NextShape(Shape.Square) != Shape.Triangle) return Fail("enum");
    try
    {
        types.Sides((Shape)2);
        return Fail("invalid enum value accepted");
    }
    catch (Taskferry.Runtime.RustFfiException e) when (e.Message.Contains("not a valid"))
    {
    }
    if (types.Half(9) != 4 || types.Half(null) != null) return Fail("Option<i32>");
    if (await types.ShoutAsync("aot") != "AOT" || await types.MirrorAsync(null) != null) return Fail("async Option");
    if (!types.Words("a b").SequenceEqual(["a", "b"])) return Fail("Vec<String>");
    if ((int)types.LevelOf(-3) != -1) return Fail("enum values");
}
if (TaskferryExample.Geometry.Geo.Distance(new Point(0, 0), new Point(3, 4)) != 5) return Fail("free function");

Console.WriteLine("AOT OK");
return 0;

static int Fail(string what)
{
    Console.Error.WriteLine($"AOT smoke test failed: {what}");
    return 1;
}
