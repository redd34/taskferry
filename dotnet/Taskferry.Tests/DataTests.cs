using System.Collections;
using Taskferry.Runtime;
using TaskferryExample;
using Xunit;

namespace Taskferry.Tests;

/// <summary><c>#[dotnet_export(data)]</c> structs (data_ops.rs).</summary>
public class DataTests
{
    private static SearchOptions Full() => new()
    {
        Query = "naïve 🦀",
        Limit = 10,
        Exact = true,
        MinScore = 0.25,
        Language = "",
        Fields = ["title", ""],
        Weights = [1.5f, float.NegativeInfinity],
        Headers = new Dictionary<string, string> { ["k"] = "v", [""] = "empty key" },
        Buckets = new Dictionary<ushort, long[]> { [7] = [long.MinValue, -1], [1] = [] },
        Shape = Shape.Triangle,
        Shapes = [Shape.Circle, Shape.Square],
        Origin = new Point(1, -2),
        Area = [new Point(0.5, 0), new Point(3, 4)],
        Filter = new Filter { Field = "a", Any = [new Filter { Field = "b", Any = [] }] },
    };

    private static SearchOptions Minimal() => new()
    {
        Query = "",
        Limit = 0,
        Exact = false,
        Fields = [],
        Weights = [],
        Headers = new Dictionary<string, string>(),
        Buckets = new Dictionary<ushort, long[]>(),
        Shape = Shape.Circle,
        Shapes = [],
        Origin = default,
    };

    private static Filter F(string field, params Filter[] any) => new() { Field = field, Any = any };

    private static string Show(Filter? f) => f is null ? "-" : $"{f.Field}({string.Join(",", f.Any.Select(Show))})";

    private static string Show(IEnumerable<Filter>? filters) => filters is null ? "-" : string.Join(" ", filters.Select(Show));

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public void EveryFieldKind_SurvivesARoundTrip(bool full)
    {
        SearchOptions sent = full ? Full() : Minimal(), got = TaskferryExampleFunctions.EchoOptions(sent);
        // xUnit compares arrays and dictionaries by content.
        Assert.Equivalent(sent, got, strict: true);
    }

    [Fact]
    public void Rust_SeesTheValuesThatWereSet()
    {
        string seen = TaskferryExampleFunctions.DescribeOptions(Full() with { Headers = new Dictionary<string, string> { ["k"] = "v" } });
        Assert.Equal(
            "SearchOptions { query: \"naïve 🦀\", limit: 10, exact: true, min_score: Some(0.25), language: Some(\"\"), " +
            "fields: [\"title\", \"\"], weights: [1.5, -inf], headers: {\"k\": \"v\"}, buckets: {1: [], 7: [-9223372036854775808, -1]}, " +
            "shape: Triangle, shapes: [Circle, Square], origin: Point { x: 1.0, y: -2.0 }, " +
            "area: Some([Point { x: 0.5, y: 0.0 }, Point { x: 3.0, y: 4.0 }]), " +
            "filter: Some(Filter { field: \"a\", any: [Filter { field: \"b\", any: [] }] }) }", seen);
    }

    [Fact]
    public void OptionsAndLists_CrossInBothDirections()
    {
        Assert.Null(TaskferryExampleFunctions.EchoOptionalFilter(null));
        Assert.Equal("a(b())", Show(TaskferryExampleFunctions.EchoOptionalFilter(F("a", F("b")))));
        Assert.Null(TaskferryExampleFunctions.EchoOptionalFilters(null));
        Assert.Empty(TaskferryExampleFunctions.EchoOptionalFilters([])!);
        Assert.Equal("a() b()", Show(TaskferryExampleFunctions.EchoOptionalFilters([F("a"), F("b")])));
        Assert.Equal(["a", "b"], TaskferryExampleFunctions.FilterFields([F("a"), F("b")]));
        Assert.Empty(TaskferryExampleFunctions.FilterFields([]));
    }

    [Fact]
    public async Task AsyncAndBlockingCalls_KeepTheirArguments()
    {
        var calls = Enumerable.Range(0, 200).Select(async i =>
        {
            Assert.Equal($"t:{i}(x()) t:b()", Show(await TaskferryExampleFunctions.TagFiltersAsync([F($"{i}", F("x")), F("b")], F("t"))));
            Assert.Equal($"{i}()", Show(await TaskferryExampleFunctions.FirstFilterAsync([F($"{i}")], null)));
            Assert.Equal($"{i}()", Show(await TaskferryExampleFunctions.FirstFilterAsync([], F($"{i}"))));
        }).ToArray();
        GC.Collect();
        await Task.WhenAll(calls);
        await Assert.ThrowsAsync<RustFfiException>(async () => await TaskferryExampleFunctions.TagFiltersAsync([], F("")));
    }

    [Theory]
    [InlineData(int.MaxValue)]
    [InlineData(5)]
    public async Task Streams_YieldData_AndFreeWhatIsNotConsumed(int take)
    {
        var got = new List<string>();
        await foreach (var filter in TaskferryExampleFunctions.StreamFilters([F("a", F("x")), F("b")], 50))
        {
            got.Add(Show(filter));
            if (got.Count == take) break;
        }
        Assert.Equal(Enumerable.Range(0, Math.Min(take, 100)).Select(i => i % 2 == 0 ? "a(x())" : "b()"), got);
    }

    [Fact]
    public void InvalidInput_ThrowsBeforeRustIsCalled()
    {
        Assert.Throws<ArgumentNullException>(() => TaskferryExampleFunctions.EchoOptions(null!));
        var e = Assert.Throws<ArgumentException>(() => TaskferryExampleFunctions.EchoOptions(Full() with { Fields = null! }));
        Assert.Contains("SearchOptions.Fields is null", e.Message);
        // Rust validates enum values.
        Assert.Contains("not a valid `Shape`",
            Assert.Throws<RustFfiException>(() => TaskferryExampleFunctions.EchoOptions(Full() with { Shape = (Shape)99 })).Message);
    }

    [Fact]
    public void Nesting_IsLimitedInBothDirections()
    {
        static Filter Nest(int depth) => Enumerable.Range(1, depth - 1).Aggregate(F(""), (child, _) => F("", child));

        Assert.NotNull(TaskferryExampleFunctions.EchoOptionalFilter(Nest(RustData.MaxDepth)));
        Assert.Throws<ArgumentException>(() => TaskferryExampleFunctions.EchoOptionalFilter(Nest(RustData.MaxDepth + 1)));
        var self = new Filter[1];
        self[0] = F("loop", self);
        Assert.Throws<ArgumentException>(() => TaskferryExampleFunctions.EchoOptionalFilter(self[0]));
        Assert.Throws<InvalidDataException>(() => TaskferryExampleFunctions.NestedFilter(RustData.MaxDepth + 1));
    }

    /// <summary>Records inside data structs do not count, so both sides stop at the same depth.</summary>
    [Fact]
    public void Nesting_CountsDataStructsOnly()
    {
        static TreeNode Nest(int depth) => Enumerable.Range(1, depth - 1).Aggregate(
            new TreeNode { At = new Point(1, 2), Children = [] }, (child, _) => new TreeNode { At = new Point(3, 4), Children = [child] });

        Assert.Equal(new Point(3, 4), TaskferryExampleFunctions.EchoTree(Nest(RustData.MaxDepth)).At);
        Assert.Throws<ArgumentException>(() => TaskferryExampleFunctions.EchoTree(Nest(RustData.MaxDepth + 1)));
    }

    /// <summary>Two C# keys that Rust considers equal: an error, not a lost entry.</summary>
    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public void KeysThatAreEqualInRust_AreAnError(bool hashed)
    {
        static Dictionary<TermKey, uint> Map(params uint[][] keys) =>
            keys.Select((terms, i) => (terms, i)).ToDictionary(k => new TermKey { Terms = k.terms }, k => (uint)k.i);
        static TermCounts Counts(bool hashed, Dictionary<TermKey, uint> map) =>
            new() { Hashed = hashed ? map : Map(), Sorted = hashed ? Map() : map };

        var got = TaskferryExampleFunctions.EchoTermCounts(Counts(hashed, Map([1], [1, 2])));
        Assert.Equal(2, (hashed ? got.Hashed : got.Sorted).Count);

        var e = Assert.Throws<RustFfiException>(() => TaskferryExampleFunctions.EchoTermCounts(Counts(hashed, Map([1, 2], [1, 2]))));
        Assert.Contains("the same key twice", e.Message);
    }

    [Fact]
    public void InvalidText_IsAnErrorInBothDirections()
    {
        // Replacing the unpaired surrogates would make these keys equal.
        var headers = new Dictionary<string, string> { ["\uD800"] = "a", ["\uD801"] = "b" };
        Assert.ThrowsAny<ArgumentException>(() => TaskferryExampleFunctions.EchoOptions(Full() with { Headers = headers }));
        Assert.Throws<InvalidDataException>(() => Read<string, RustData.Utf8>([.. Count(1), 0xFF]));
    }

    [Fact]
    public void ADictionaryThatGrowsWhileItIsCopied_IsAnError() =>
        Assert.Throws<InvalidOperationException>(() => TaskferryExampleFunctions.EchoOptions(Full() with { Headers = new GrowingDictionary() }));

    /// <summary>Counts and maps from a buffer that does not match the bindings.</summary>
    [Fact]
    public void MalformedBuffers_AreErrors_WithoutLargeAllocations()
    {
        byte[] huge = Count(100_000_000), tooLarge = Count(uint.MaxValue);
        long before = GC.GetAllocatedBytesForCurrentThread();
        foreach (byte[] bytes in new[] { huge, tooLarge })
        {
            Assert.Throws<InvalidDataException>(() => Read<string[], RustData.List<string, RustData.Utf8>>(bytes));
            Assert.Throws<InvalidDataException>(() => Read<long[], RustData.BlittableList<long>>(bytes));
            Assert.Throws<InvalidDataException>(() => Read<string, RustData.Utf8>(bytes));
            Assert.Throws<InvalidDataException>(() =>
                Read<IReadOnlyDictionary<byte, bool>, RustData.Map<byte, bool, RustData.Blittable<byte>, RustData.Bool>>(bytes));
        }
        Assert.InRange(GC.GetAllocatedBytesForCurrentThread() - before, 0, 1_000_000);

        // As in Rust, only 0 and 1 are a bool or the tag of an option.
        Assert.Throws<InvalidDataException>(() => Read<bool, RustData.Bool>([2]));
        Assert.Throws<InvalidDataException>(() => Read<byte?, RustData.NullableValue<byte, RustData.Blittable<byte>>>([2, 42]));

        Assert.Throws<InvalidDataException>(() =>
            Read<IReadOnlyDictionary<byte, bool>, RustData.Map<byte, bool, RustData.Blittable<byte>, RustData.Bool>>([.. Count(2), 7, 1, 7, 0]));
    }

    /// <summary>Bindings generated for other fields or enum values, although the layout may be the same.</summary>
    [Fact]
    public void AStaleSchema_IsReported()
    {
        var e = Assert.Throws<InvalidOperationException>(() =>
            RustData.Check(NativeMethods.Library, "tfy_taskferry_example__Point__schema_00000000", "Point"));
        Assert.Contains("'Point' does not match", e.Message);
    }

    private static byte[] Count(uint count) => BitConverter.GetBytes(count);

    private static T Read<T, TCodec>(byte[] bytes) where TCodec : IRustData<T>
    {
        var reader = new RustDataReader(bytes);
        return TCodec.Read(ref reader);
    }

    /// <summary>Reports one entry, then two, like a concurrent dictionary that grows between the calls.</summary>
    private sealed class GrowingDictionary : IReadOnlyDictionary<string, string>
    {
        private int _reads;

        public int Count => _reads++ == 0 ? 1 : 2;

        public IEnumerator<KeyValuePair<string, string>> GetEnumerator()
        {
            yield return new("a", "1");
            yield return new("b", "2");
        }

        IEnumerator IEnumerable.GetEnumerator() => GetEnumerator();

        public IEnumerable<string> Keys => ["a", "b"];

        public IEnumerable<string> Values => ["1", "2"];

        public string this[string key] => throw new NotSupportedException();

        public bool ContainsKey(string key) => throw new NotSupportedException();

        public bool TryGetValue(string key, out string value) => throw new NotSupportedException();
    }
}
