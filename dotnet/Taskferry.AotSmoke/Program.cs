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
// Option<&str> / Option<&[T]>: null is None, empty is not, and async calls pin the memory.
using (var optional = OptionBorrowedOps.Create())
using (var gate = Gate.Create())
{
    if (optional.Describe(null, null) != "None None") return Fail("Option<&str> / Option<&[T]>, null");
    if (optional.Describe("", ReadOnlyMemory<byte>.Empty) != "Some(\"\") Some([])") return Fail("Option<&str> / Option<&[T]>, empty");
    var pinned = gate.DescribeWhenOpenAsync("aot", input);
    gate.Open();
    if (!(await pinned).StartsWith("Some(\"aot\") Some([1, 2, 3])")) return Fail("async Option<&str> / Option<&[T]>");
}
if (TaskferryExample.Geometry.Geo.Distance(new Point(0, 0), new Point(3, 4)) != 5) return Fail("free function");

// Callbacks: inline, from Tokio workers, and with a string argument; string arrays; enums in records.
using (var callbacks = CallbackOps.Create())
{
    uint inline = 0;
    callbacks.CountTo(4, v => inline += v);
    if (inline != 6) return Fail("inline callback");
    long fanned = 0;
    if (await callbacks.FanOutAsync(v => Interlocked.Add(ref fanned, v), 100, 4) != 100 || fanned != 4950) return Fail("callback from Tokio");
    string? greeting = null;
    callbacks.Greet("AOT", s => greeting = s);
    if (greeting != "Hello, AOT!") return Fail("string callback");
    uint optional = 0;
    if (callbacks.MaybeCountTo(3, null) != 0 || callbacks.MaybeCountTo(3, v => optional += v) != 3 || optional != 3) return Fail("Option<Callback<u32>>");
}
// Func callbacks: values, strings and exceptions returned to Rust.
using (var funcs = FuncOps.Create())
{
    if (funcs.SumMapped(4, i => (int)i * 2) != 12) return Fail("Func<u32, i32>");
    if (await funcs.SumMappedAsync(10, i => (int)i) != 45) return Fail("Func from Tokio");
    if (funcs.Transform("ä", s => s + "ö") != "äö") return Fail("Func<String, String>");
    if (funcs.CheckedCall(1, _ => throw new InvalidOperationException("x")) != "exception:System.InvalidOperationException: x") return Fail("Func exception");
    using (var some = funcs.FilterMap(4, i => i % 2 == 0 ? i : null))
        if (!some.Memory.Span.SequenceEqual(new uint[] { 0, 2 })) return Fail("Func<u32, Option<u32>>");
    if (funcs.MaybeName(1, _ => null) != null || funcs.MaybeName(1, _ => "x") != "x") return Fail("Func<u32, Option<String>>");
    using (var values = funcs.Values(3, n => new uint[n]))
        if (values.Memory.Length != 3) return Fail("Func<u32, Vec<u32>>");
    using (var shapes = funcs.Shapes(() => new[] { Shape.Square }))
        if (shapes.Memory.Span[0] != Shape.Square) return Fail("Func<(), Vec<Shape>>");
    if (funcs.Words(0, _ => ["a", "b"]) is not ["a", "b"]) return Fail("Func<u32, Vec<String>>");
    NativeMethods.Library.SetBacktraceCapture(true);
    if (funcs.DescribeFailure(() => throw new FormatException("x")) is not [".NET callback threw System.FormatException: x", { Length: > 0 }]) return Fail("Func stack trace");
    NativeMethods.Library.ResetBacktraceCapture();
    if (funcs.MaybeMap(1, null) != null || funcs.MaybeMap(1, v => v + 1) != 2) return Fail("Option<Func<u32, u32>>");
}
// AsyncFunc callbacks: awaited by Rust, completing synchronously and later; cancellation reaches the delegate.
using (var asyncFuncs = AsyncCallbackOps.Create())
{
    if (await asyncFuncs.MapAsync(2, (v, ct) => ValueTask.FromResult((int)v * 3)) != 6) return Fail("AsyncFunc, synchronous");
    if (await asyncFuncs.MapAsync(2, async (v, ct) => { await Task.Delay(1, ct); return (int)v * 4; }) != 8) return Fail("AsyncFunc, after an await");
    if (await asyncFuncs.TransformAsync("ä", async (s, ct) => { await Task.Yield(); return s + "ö"; }) != "äö") return Fail("AsyncFunc<String, String>");
    if (await asyncFuncs.MaybeMapAsync(1, null) != null || await asyncFuncs.MaybeMapAsync(1, (v, ct) => ValueTask.FromResult(v + 1)) != 2) return Fail("Option<AsyncFunc<u32, u32>>");
    using var cts = new CancellationTokenSource();
    var started = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
    var tokenCancelled = new TaskCompletionSource();
    var pending = asyncFuncs.MapAsync(1, async (v, ct) =>
    {
        ct.Register(() => tokenCancelled.TrySetResult());
        started.SetResult();
        await Task.Delay(Timeout.Infinite, ct);
        return 0;
    }, cts.Token);
    await started.Task.WaitAsync(TimeSpan.FromSeconds(10));
    cts.Cancel();
    try { await pending; return Fail("AsyncFunc cancellation"); } catch (OperationCanceledException) { }
    await tokenCancelled.Task.WaitAsync(TimeSpan.FromSeconds(10));
}
if (Taskferry.Runtime.RustCallbacks.LiveCallbacks != 0) return Fail("callback not released");
using (var surface = SurfaceOps.Create())
{
    if (surface.Join(["a", "b"], "+") != "a+b") return Fail("string array");
    if (surface.Reshape(new Pixel(new Point(1, 1), Shape.Circle, 1), Shape.Square).Shape != Shape.Square) return Fail("enum in record");
}
// Data structs: strings, nested lists and maps, without reflection.
var options = new SearchOptions
{
    Query = "aot", Limit = 1, Exact = false, Fields = ["a"], Weights = [], Shape = Shape.Square, Shapes = [], Origin = default,
    Headers = new Dictionary<string, string> { ["k"] = "v" }, Buckets = new Dictionary<ushort, long[]> { [1] = [2] },
    Filter = new Filter { Field = "f", Any = [new Filter { Field = "g", Any = [] }] },
};
SearchOptions echoed = TaskferryExampleFunctions.EchoOptions(options);
if (echoed.Headers["k"] != "v" || echoed.Buckets[1][0] != 2 || echoed.Filter?.Any[0].Field != "g" || echoed.Language is not null)
    return Fail("data struct");
// Exported objects: returned, passed (also optional and in arrays), in vectors and streamed.
long accounts = ObjectFunctions.LiveAccounts();
using (Ledger ledger = await Ledger.CreateAsync("aot", 0))
{
    using (Account a = ledger.OpenAccount(1, 10))
    {
        if (ledger.BalanceOr(a, -1) != 10 || ledger.BalanceOr(null, -1) != -1) return Fail("object parameter");
        if (await ledger.BalanceOrAsync(a, -1, 0) != 10) return Fail("async object parameter");
        ledger.Register(a);
    }
    Account[] all = ledger.Accounts();
    if (all.Length != 1 || all[0].Id() != 1) return Fail("Vec<Arc<T>>");
    if (ledger.Total([all[0], all[0]]) != 20 || await ledger.TotalAsync(all, 0) != 10) return Fail("object array parameter");
    if (ledger.CountOr(null) != -1 || ledger.CountOr([]) != 0) return Fail("optional object array parameter");
    if (ledger.FindAll([2]) is not null || ledger.FindAll([]) is not { Length: 0 }) return Fail("Option<Vec<Arc<T>>>");
    all[0].Dispose();
    uint ids = 0;
    await foreach (Account account in ledger.OpenAccounts(1, 40, 0, 0))
    {
        uint id;
        using (account) id = account.Id();
        ids += id;
        if (id == 30) break; // releases the prefetched rest
    }
    if (ids != 465) return Fail("object stream");
    ledger.Clear();
}
if (ObjectFunctions.LiveAccounts() != accounts) return Fail("object leaked");

Console.WriteLine("AOT OK");
return 0;

static int Fail(string what)
{
    Console.Error.WriteLine($"AOT smoke test failed: {what}");
    return 1;
}
