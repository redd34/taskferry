using System.Collections.Immutable;
using System.Reflection;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.Diagnostics;
using Microsoft.CodeAnalysis.Text;
using Xunit;

namespace Taskferry.Generator.Tests;

public class BindingGeneratorTests
{
    private const string ManifestPath = "/cargo/target/release/taskferry-bindings.json";

    // ---- manifest builders (shape written by taskferry-macros codegen_meta.rs) ----

    private static string B(bool b) => b ? "true" : "false";

    private static string Struct(string name, string library = "demo", string? crate = null, bool cdylib = true, bool attr = false) =>
        $$"""{"kind":"struct","crate":"{{crate ?? library}}","library":"{{library}}","library_attr":{{B(attr)}},"cdylib":{{B(cdylib)}},"name":"{{name}}","free":"tfy_{{crate ?? library}}__{{name}}__free","doc":"A <doc> & more"}""";

    private static string Impl(string name, string crate, params string[] methods) =>
        $$"""{"kind":"impl","crate":"{{crate}}","struct":"{{name}}","methods":[{{string.Join(",", methods)}}]}""";

    private static string M(string name, string kind = "sync", bool self = true, string ret = "i32", params (string Name, string Type)[] ps) =>
        $$"""{"name":"{{name}}","symbol":"tfy_demo__X__{{name}}_0123abcd","kind":"{{kind}}","has_self":{{B(self)}},"params":[{{string.Join(",", ps.Select(p => $$"""{"name":"{{p.Name}}","type":"{{p.Type}}"}"""))}}],"ret":"{{ret}}","doc":""}""";

    private static readonly string Ctor = M("new", "ctor", self: false, ret: "self");

    private static string Lib(string library, string ns) =>
        $"\"crate\":\"{library}\",\"library\":\"{library}\",\"library_attr\":false,\"cdylib\":true,\"namespace\":\"{ns}\"";

    private static string Record(string name, string ns = "", params (string Name, string Type)[] fields) =>
        $$"""{"kind":"record",{{Lib("demo", ns)}},"name":"{{name}}","layout":"tfy_demo__{{name}}__layout","check":"tfy_demo__{{name}}__schema_0123abcd","fields":[{{string.Join(",", fields.Select(f => $$"""{"name":"{{f.Name}}","type":"{{f.Type}}","doc":"field <doc>"}"""))}}],"doc":"A record"}""";

    private static string Enum(string name, string repr, string ns = "", params (string Name, string Value)[] variants) =>
        $$"""{"kind":"enum",{{Lib("demo", ns)}},"name":"{{name}}","check":"tfy_demo__{{name}}__schema_0123abcd","repr":"{{repr}}","variants":[{{string.Join(",", variants.Select(v => $$"""{"name":"{{v.Name}}","value":"{{v.Value}}","doc":""}"""))}}],"doc":""}""";

    private static string Data(string name, params (string Name, string Type)[] fields) =>
        $$"""{"kind":"data",{{Lib("demo", "")}},"name":"{{name}}","check":"tfy_demo__{{name}}__schema_0123abcd","fields":[{{string.Join(",", fields.Select(f => $$"""{"name":"{{f.Name}}","type":"{{f.Type}}","doc":""}"""))}}],"doc":"Some <data>"}""";

    private static string Function(string method, string ns = "", string cls = "", string library = "demo") =>
        $$"""{"kind":"function",{{Lib(library, ns)}},"class":"{{cls}}","method":{{method}}}""";

    /// <summary>Records, enums, options, string arrays and free functions.</summary>
    private static string[] TypeShapes() =>
    [
        Record("Point", fields: [("x", "f64"), ("y", "f64")]),
        Record("Segment", fields: [("kind", "u8"), ("from", "Point"), ("to", "Point")]),
        Enum("Shape", "u8", variants: [("Circle", "1"), ("Square", "4")]),
        Enum("Level", "i64", ns: "Demo.Levels", variants: [("Low", "-9223372036854775808"), ("High", "9223372036854775807")]),
        Enum("Big", "u64", variants: [("Max", "18446744073709551615")]),
        Struct("Engine"),
        Impl("Engine", "demo",
            Ctor,
            M("move_by", ret: "Point", ps: [("p", "Point"), ("seg", "Segment")]),
            M("points", ret: "vec<Point>", ps: [("ps", "slice<Point>"), ("more", "vec<Point>")]),
            M("points_async", "async", ret: "vec<Point>", ps: [("ps", "slice<Point>"), ("more", "vec<Point>")]),
            M("shape", ret: "Shape", ps: [("s", "Shape"), ("l", "Level")]),
            M("level_async", "async", ret: "Level", ps: [("s", "Shape")]),
            M("opt", ret: "option<i32>", ps: [("a", "option<i32>"), ("b", "option<bool>"), ("c", "option<string>"), ("d", "option<vec<u8>>"), ("e", "option<Point>"), ("f", "option<Shape>")]),
            M("opt_async", "async", ret: "option<string>", ps: [("a", "option<i32>"), ("c", "option<string>"), ("d", "option<vec<u8>>")]),
            M("opt_bool", ret: "option<bool>"),
            M("opt_bytes", ret: "option<vec<u8>>"),
            M("opt_points", ret: "option<vec<Point>>"),
            M("opt_point_async", "async", ret: "option<Point>"),
            M("opt_shape", ret: "option<Shape>"),
            M("words", ret: "vec<string>", ps: [("s", "str")]),
            M("words_async", "async", ret: "vec<string>"),
            M("points_stream", "stream", ret: "Point", ps: [("n", "option<u32>")]),
            M("names_stream", "stream", ret: "option<string>")),
        Function(M("version", self: false, ret: "string")),
        Function(M("add_async", "async", self: false, ret: "i32", ps: [("a", "i32"), ("b", "i32")])),
        Function(M("origin", self: false, ret: "Point"), ns: "Demo.Geometry", cls: "Geo"),
    ];

    private static string Manifest(params string[] entries) =>
        $$"""{"version":6,"default_library":"demo","entries":[{{string.Join(",\n", entries)}}]}""";

    // ---- driver ----

    private sealed record Result(Compilation Output, ImmutableArray<Diagnostic> GeneratorDiagnostics, ImmutableArray<SyntaxTree> Generated)
    {
        public IEnumerable<Diagnostic> CompileDiagnostics =>
            Output.GetDiagnostics().Where(d => d.Severity >= DiagnosticSeverity.Warning);

        public string Source => string.Join("\n", Generated.Select(t => t.ToString()));
    }

    private static readonly MetadataReference[] References =
        ((string)AppContext.GetData("TRUSTED_PLATFORM_ASSEMBLIES")!).Split(Path.PathSeparator)
        .Append(typeof(Taskferry.Runtime.RustLibrary).Assembly.Location)
        .Select(p => (MetadataReference)MetadataReference.CreateFromFile(p))
        .ToArray();

    private static Result Run(string manifest, string? taskferryLibrary = null, string userCode = "", string? taskferryNamespace = null, string? taskferryVisibility = null,
        DocumentationMode documentation = DocumentationMode.Parse, LanguageVersion language = LanguageVersion.Latest)
    {
        var parse = new CSharpParseOptions(language, documentation);
        var compilation = CSharpCompilation.Create(
            "Consumer",
            userCode.Length == 0 ? [] : [CSharpSyntaxTree.ParseText(userCode, parse)],
            References,
            new CSharpCompilationOptions(OutputKind.DynamicallyLinkedLibrary, allowUnsafe: true,
                nullableContextOptions: NullableContextOptions.Enable, warningLevel: 9999));
        GeneratorDriver driver = CSharpGeneratorDriver.Create(
            [new BindingGenerator().AsSourceGenerator()],
            [new Text(ManifestPath, manifest)],
            parse,
            new Options(taskferryLibrary, taskferryNamespace, taskferryVisibility));
        driver = driver.RunGeneratorsAndUpdateCompilation(compilation, out var output, out var diagnostics);
        return new Result(output, diagnostics, driver.GetRunResult().GeneratedTrees);
    }

    private static void AssertClean(Result r)
    {
        Assert.Empty(r.GeneratorDiagnostics);
        Assert.True(!r.CompileDiagnostics.Any(), string.Join("\n", r.CompileDiagnostics) + "\n\n" + r.Source);
    }

    private sealed class Text(string path, string text) : AdditionalText
    {
        public override string Path => path;
        public override SourceText GetText(CancellationToken cancellationToken = default) => SourceText.From(text);
    }

    private sealed class Options(string? library, string? ns, string? visibility) : AnalyzerConfigOptionsProvider
    {
        private sealed class Values(Dictionary<string, string> values) : AnalyzerConfigOptions
        {
            public override bool TryGetValue(string key, out string value) => values.TryGetValue(key, out value!);
        }

        private static readonly Values Empty = new([]);

        public override AnalyzerConfigOptions GlobalOptions { get; } = new Values(new Dictionary<string, string?>
            {
                ["build_property.TaskferryLibrary"] = library,
                ["build_property.TaskferryNamespace"] = ns,
                ["build_property.TaskferryVisibility"] = visibility,
            }.Where(kv => kv.Value is not null).ToDictionary(kv => kv.Key, kv => kv.Value!));

        public override AnalyzerConfigOptions GetOptions(SyntaxTree tree) => Empty;
        public override AnalyzerConfigOptions GetOptions(AdditionalText textFile) => Empty;
    }

    /// <summary>Every method shape, so name clashes with BCL / runtime types surface anywhere.</summary>
    private static string[] AllShapes() =>
    [
        Ctor,
        M("add", ps: [("a", "i32"), ("b", "i32")]),
        M("flag", ret: "bool", ps: [("on", "bool")]),
        M("name", ret: "string", ps: [("prefix", "str"), ("owned", "string")]),
        M("bytes", ret: "vec<u8>", ps: [("data", "slice<u8>"), ("more", "vec<u32>")]),
        M("touch", ret: "unit"),
        M("encode", "async", ret: "vec<u32>", ps: [("text", "slice<u8>"), ("s", "str"), ("o", "string"), ("v", "vec<u8>")]),
        M("fire", "async", ret: "unit"),
        M("tokens", "stream", ret: "u32", ps: [("prompt", "string"), ("n", "u64")]),
    ];

    // ---- tests ----

    [Theory]
    [InlineData("Task")]
    [InlineData("Encoding")]
    [InlineData("CancellationToken")]
    [InlineData("Memory")]
    [InlineData("RustLibrary")]
    [InlineData("RustSafeHandle")]
    [InlineData("FfiOutcome")]
    [InlineData("NativeMethods")]
    [InlineData("IMemoryOwner")]
    [InlineData("String")]
    public void StructNamedLikeAFrameworkType_Compiles(string name)
    {
        var r = Run(Manifest(Struct(name), Impl(name, "demo", AllShapes())));
        AssertClean(r);
        Assert.Contains($"public sealed partial class {name} : global::Taskferry.Runtime.RustSafeHandle", r.Source);
    }

    [Fact]
    public void AllShapes_Compile_AndExposeIdiomaticApi()
    {
        const string user = """
            using Demo;
            static class Use
            {
                static async System.Threading.Tasks.Task Go(System.Threading.CancellationToken ct)
                {
                    using var e = Engine.Create();
                    int sum = e.Add(1, 2);
                    bool f = e.Flag(true);
                    string s = e.Name("a", "b");
                    using System.Buffers.IMemoryOwner<byte> b = e.Bytes(new byte[1], new uint[1]);
                    e.Touch();
                    using var tokens = await e.EncodeAsync(new byte[3], "s", "o", new byte[1], ct);
                    await e.FireAsync();
                    await foreach (uint t in e.Tokens("p", 3, ct)) { }
                    System.GC.KeepAlive(NativeMethods.Library);
                }
            }
            """;
        AssertClean(Run(Manifest(Struct("Engine"), Impl("Engine", "demo", AllShapes())), userCode: user));
    }

    /// <summary>
    /// <c>GenerateDocumentationFile=true</c> in the consuming project: undocumented Rust items, enum members and
    /// <c>ReleaseHandle()</c> must not raise CS1591 (an error under <c>TreatWarningsAsErrors</c>).
    /// </summary>
    [Fact]
    public void DocumentationFileOn_GeneratedCodeRaisesNoDocumentationWarnings()
    {
        var r = Run(Manifest([.. TypeShapes(), Struct("Plain"), Impl("Plain", "demo", AllShapes()[1..]),
            Data("Note", ("text", "string"), ("count", "option<u32>"))]), documentation: DocumentationMode.Diagnose);
        AssertClean(r);
        Assert.All(r.Generated, t => Assert.Contains("#pragma warning disable CS1591", t.ToString()));
    }

    [Fact]
    public void StaticMethods_AndUnitReturningAsync_Compile()
    {
        var r = Run(Manifest(Struct("Engine"), Impl("Engine", "demo",
            M("version", self: false, ret: "u32"),
            M("ping", "async", self: false, ret: "unit"),
            M("work", "async", ret: "unit", ps: [("x", "u8")]))));
        AssertClean(r);
        Assert.Contains("public static unsafe uint Version()", r.Source);
        Assert.Contains("public static unsafe global::System.Threading.Tasks.ValueTask PingAsync(", r.Source);
        Assert.Contains("public unsafe global::System.Threading.Tasks.ValueTask WorkAsync(", r.Source);
    }

    [Fact]
    public void KeywordAndRawIdentifierNames_Compile()
    {
        // The macro writes `r#type` / `r#match` unrawed.
        var r = Run(Manifest(Struct("Engine"), Impl("Engine", "demo",
            M("type", ps: [("match", "i32"), ("class", "i32"), ("event", "bool"), ("handle", "i32"), ("out", "str")]),
            M("cancel", "async", ret: "unit", ps: [("cancellation_token", "u32"), ("ctx", "str")]),
            M("lines", "stream", ret: "u8", ps: [("int", "u32"), ("cancellation_token", "u32")]))));
        AssertClean(r);
        Assert.Contains("public unsafe int Type(int @match, int @class, bool @event, int @handle, string @out)", r.Source);
        Assert.DoesNotContain("R#", r.Source);
    }

    [Theory]
    [InlineData("dispose", "Dispose")]
    [InlineData("close", "Close")]
    [InlineData("to_string", "ToString")]
    [InlineData("equals", "Equals")]
    [InlineData("get_hash_code", "GetHashCode")]
    [InlineData("release_handle", "ReleaseHandle")]
    [InlineData("is_invalid", "IsInvalid")]
    [InlineData("dangerous_get_handle", "DangerousGetHandle")]
    public void MethodHidingSafeHandleMember_ReportsTfy002_AndKeepsTheRest(string rust, string member)
    {
        var r = Run(Manifest(Struct("Engine"), Impl("Engine", "demo", Ctor, M(rust, self: rust != "equals"), M("add"))));
        var d = Assert.Single(r.GeneratorDiagnostics);
        Assert.Equal("TFY002", d.Id);
        Assert.Equal(DiagnosticSeverity.Error, d.Severity);
        Assert.Contains($"'{member}'", d.GetMessage());
        Assert.Equal(ManifestPath, d.Location.GetLineSpan().Path);
        Assert.Empty(r.CompileDiagnostics);
        Assert.Contains(" Add()", r.Source);
        Assert.DoesNotContain($"public unsafe int {member}(", r.Source);
        Assert.DoesNotContain($"public static unsafe int {member}(", r.Source);
    }

    [Fact]
    public void DuplicateMemberNames_ReportTfy002()
    {
        var r = Run(Manifest(Struct("Engine"), Impl("Engine", "demo",
            Ctor, M("create", self: false), M("go_async", "async"), M("go", "async"), M("engine"))));
        Assert.Equal(["TFY002", "TFY002", "TFY002"], r.GeneratorDiagnostics.Select(d => d.Id));
        Assert.Empty(r.CompileDiagnostics);
    }

    [Fact]
    public void TaskferryLibrary_FiltersToNamedLibraries()
    {
        string manifest = Manifest(
            Struct("Alpha", "lib_a"), Impl("Alpha", "lib_a", Ctor),
            Struct("Beta", "lib_b"), Impl("Beta", "lib_b", Ctor));

        var both = Run(manifest);
        AssertClean(both);
        Assert.Contains("namespace LibA;", both.Source);
        Assert.Contains("namespace LibB;", both.Source);

        var onlyB = Run(manifest, "lib_b");
        AssertClean(onlyB);
        Assert.DoesNotContain("namespace LibA;", onlyB.Source);
        Assert.Contains("RustLibrary.Load(\"lib_b\"", onlyB.Source);

        var none = Run(manifest, "nope");
        Assert.Equal("TFY004", Assert.Single(none.GeneratorDiagnostics).Id);
        Assert.Empty(none.Generated);
    }

    [Fact]
    public void RlibOnlyExports_BindToTheSingleTaskferryLibrary_UnlessNamedExplicitly()
    {
        // `core` is an rlib re-exported by the thin cdylib `app`; `pinned` names its library itself.
        string manifest = Manifest(
            Struct("Engine", "core", cdylib: false), Impl("Engine", "core", Ctor),
            Struct("Pinned", "other", crate: "pinned", cdylib: false, attr: true), Impl("Pinned", "pinned", Ctor));

        var r = Run(manifest, "app");
        AssertClean(r);
        Assert.Contains("RustLibrary.Load(\"app\"", r.Source);
        Assert.Contains("namespace App;", r.Source);
        Assert.DoesNotContain("Pinned", r.Source);

        var other = Run(manifest, "other");
        Assert.Contains("RustLibrary.Load(\"other\"", other.Source);
        Assert.Contains("class Pinned", other.Source);
    }

    [Fact]
    public void ImplsJoinStructsByCrate()
    {
        // Same struct name in two crates of one library: each impl binds to its own struct only.
        var r = Run(Manifest(
            Struct("Engine", "app", crate: "a"), Impl("Engine", "a", Ctor),
            Struct("Engine2", "app", crate: "b"), Impl("Engine", "b", M("orphan"))));
        Assert.Equal("TFY003", Assert.Single(r.GeneratorDiagnostics).Id);
        Assert.DoesNotContain("Orphan", r.Source);

        // A data struct is not an object. Rust accepts such a block when no method takes `self`.
        r = Run(Manifest(Data("Batch", ("n", "u32")), Impl("Batch", "demo", M("load", "async", self: false, ret: "Batch"))));
        Assert.Contains("'data'", Assert.Single(r.GeneratorDiagnostics, d => d.Id == "TFY003").GetMessage());
        Assert.Empty(r.CompileDiagnostics);
    }

    [Fact]
    public void TypeSurface_Compiles_AndExposesIdiomaticApi()
    {
        const string user = """
            using Demo;
            using Demo.Geometry;
            using Demo.Levels;
            static class Use
            {
                static async System.Threading.Tasks.Task Go(System.Threading.CancellationToken ct)
                {
                    using var e = Engine.Create();
                    var p = new Point(1, 2);
                    p.X += 1;
                    Point moved = e.MoveBy(p, new Segment(3, p, new Point { Y = 5 }));
                    using System.Buffers.IMemoryOwner<Point> pts = e.Points(new[] { p }, new[] { moved });
                    using var pts2 = await e.PointsAsync(new[] { p }, new[] { moved }, ct);
                    Shape s = e.Shape(Shape.Square, Level.Low);
                    Level l = await e.LevelAsync(Shape.Circle, ct);
                    int? half = e.Opt(null, true, null, new byte[] { 1 }, p, Shape.Circle);
                    half = e.Opt(3, null, "x", null, null, null);
                    string? name = await e.OptAsync(1, null, new System.ReadOnlyMemory<byte>(new byte[2]), ct);
                    bool? b = e.OptBool();
                    using System.Buffers.IMemoryOwner<byte>? bytes = e.OptBytes();
                    using System.Buffers.IMemoryOwner<Point>? optPoints = e.OptPoints();
                    Point? op = await e.OptPointAsync(ct);
                    Shape? os = e.OptShape();
                    string[] words = e.Words("a b");
                    words = await e.WordsAsync(ct);
                    await foreach (Point q in e.PointsStream(null, ct)) { }
                    await foreach (string? q in e.NamesStream(ct)) { }
                    string v = DemoFunctions.Version();
                    int sum = await DemoFunctions.AddAsync(1, 2, ct);
                    Point o = Geo.Origin();
                    System.GC.KeepAlive(NativeMethods.Library);
                }
            }
            """;
        var r = Run(Manifest(TypeShapes()), userCode: user);
        AssertClean(r);
    }

    [Fact]
    public void Records_AreSequentialStructs_CheckedAgainstRustAtLoad()
    {
        var r = Run(Manifest(TypeShapes()));
        AssertClean(r);
        Assert.Contains("[global::System.Runtime.InteropServices.StructLayout(global::System.Runtime.InteropServices.LayoutKind.Sequential)]\npublic partial struct Point", r.Source);
        Assert.Contains("private global::Demo.Point _from;", r.Source);
        Assert.Contains("public double X { readonly get => _x; set => _x = value; }", r.Source);
        Assert.Contains("/// field &lt;doc&gt;", r.Source);
        Assert.Contains("return new nuint[] { (nuint)sizeof(Segment), (nuint)((byte*)&value._kind - start), (nuint)((byte*)&value._from - start), (nuint)((byte*)&value._to - start) };", r.Source);
        Assert.Contains("RecordLayout.Check(library, \"tfy_demo__Point__layout\", \"Demo.Point\", global::Demo.Point.__TaskferryLayout());", r.Source);
        // Runtime layout of the generated struct.
        Assert.True(r.Output.Emit(Stream.Null).Success);
    }

    [Fact]
    public void BoolRecordFields_AreBytesBehindBoolProperties()
    {
        var r = Run(Manifest(Record("Flags", fields: [("enabled", "bool"), ("weight", "u32")])));
        AssertClean(r);
        Assert.Contains("private byte _enabled;", r.Source);
        Assert.Contains("public bool Enabled { readonly get => _enabled != 0; set => _enabled = value ? (byte)1 : (byte)0; }", r.Source);
        Assert.Contains("_enabled = @enabled ? (byte)1 : (byte)0;", r.Source);
        Assert.Contains("Enabled = {Enabled}", r.Source);
        Assert.True(r.Output.Emit(Stream.Null).Success);
    }

    [Fact]
    public void Enums_KeepUnderlyingTypeAndValues()
    {
        var r = Run(Manifest(TypeShapes()));
        AssertClean(r);
        Assert.Contains("public enum Shape : byte\n{\n    @Circle = 1,\n    @Square = 4,\n}", r.Source);
        Assert.Contains("public enum Level : long", r.Source);
        Assert.Contains("@Low = -9223372036854775808,", r.Source);
        Assert.Contains("@Max = 18446744073709551615,", r.Source);
        // Enums cross as themselves (blittable), validated on the Rust side.
        Assert.Contains("delegate* unmanaged[Cdecl]<nint, global::Demo.Shape, global::Demo.Levels.Level, global::Taskferry.Runtime.FfiOutcome<global::Demo.Shape>*, void>", r.Source);
    }

    [Fact]
    public void OptionParameters_PassAFlagAndAValue()
    {
        var r = Run(Manifest(TypeShapes()));
        AssertClean(r);
        Assert.Contains("public unsafe int? Opt(int? @a, bool? @b, string? @c, global::System.ReadOnlyMemory<byte>? @d, global::Demo.Point? @e, global::Demo.Shape? @f)", r.Source);
        Assert.Contains("(byte)(@a.HasValue ? 1 : 0), @a.GetValueOrDefault()", r.Source);
        // Option<String>: encoded like `string` (stack or pooled buffer), no byte[] per call (B12).
        Assert.Contains("using var __p_c = new global::Taskferry.Runtime.Utf8Arg(@c ?? \"\", __p_c_stack);", r.Source);
        Assert.Contains("(byte)(@c is null ? 0 : 1), new global::Taskferry.Runtime.FfiReadOnlySlice(__p_c_ptr, __p_c.Length)", r.Source);
        Assert.DoesNotContain("Encoding.UTF8.GetBytes", r.Source);
        Assert.Contains("global::Taskferry.Runtime.FfiOutcome<global::Taskferry.Runtime.FfiOption<int>>", r.Source);
        Assert.Contains("global::Taskferry.Runtime.StringArrayConverter", r.Source);
    }

    /// <summary><c>Option&lt;&amp;str&gt;</c> / <c>Option&lt;&amp;[T]&gt;</c>: like the owned payloads, but kept until an async call completes.</summary>
    [Fact]
    public void OptionBorrowedParameters_PassAFlag_AndArePinnedForAsyncCalls()
    {
        (string, string)[] ps = [("text", "option<str>"), ("data", "option<slice<u8>>"), ("points", "option<slice<Point>>"), ("shapes", "option<slice<Shape>>"), ("flags", "option<slice<bool>>")];
        const string user = """
            using Demo;
            static class Use
            {
                static async System.Threading.Tasks.Task Go(System.Threading.CancellationToken ct)
                {
                    using var e = Engine.Create();
                    int n = e.Use(null, null, null, null, null) + e.Use("", new byte[1], new Point[1], new Shape[1], new bool[1]);
                    n += await e.UseLaterAsync(null, null, null, null, null, ct);
                    n += await e.UseLaterAsync("", new byte[1], new Point[1], new Shape[1], new bool[1]);
                }
            }
            """;
        var r = Run(Manifest(
            Record("Point", fields: [("x", "f64"), ("y", "f64")]),
            Enum("Shape", "u8", variants: [("Circle", "1")]),
            Struct("Engine"),
            Impl("Engine", "demo", Ctor, M("use", ps: ps), M("use_later", "async", ps: ps))), userCode: user);
        AssertClean(r);
        const string Params = "(string? @text, global::System.ReadOnlyMemory<byte>? @data, global::System.ReadOnlyMemory<global::Demo.Point>? @points, global::System.ReadOnlyMemory<global::Demo.Shape>? @shapes, global::System.ReadOnlyMemory<bool>? @flags";
        Assert.Contains($"int Use{Params})", r.Source);
        Assert.Contains($"UseLaterAsync{Params}, ", r.Source);
        const string Slice = "new global::Taskferry.Runtime.FfiReadOnlySlice";
        Assert.Contains($"(byte)(@text is null ? 0 : 1), {Slice}(__p_text_ptr, __p_text.Length), (byte)(@data.HasValue ? 1 : 0), {Slice}(__p_data_ptr, @data.GetValueOrDefault().Length)", r.Source);
        Assert.Contains("(byte)(@text is null ? 0 : 1), __tfy_ctx.PinUtf8(@text ?? \"\"), (byte)(@data.HasValue ? 1 : 0), __tfy_ctx.Pin(@data.GetValueOrDefault())", r.Source);
    }

    /// <summary><c>&amp;[bool]</c> / <c>Vec&lt;bool&gt;</c> (manifest version 6): C# <c>bool</c> elements, one byte each.</summary>
    [Fact]
    public void BoolElements_MapToBoolSpansAndMemoryOwners()
    {
        var shapes = new[]
        {
            Struct("Engine"),
            Impl("Engine", "demo",
                Ctor,
                M("count", ret: "u32", ps: [("flags", "slice<bool>"), ("more", "vec<bool>")]),
                M("negate", ret: "vec<bool>", ps: [("flags", "option<vec<bool>>")]),
                M("maybe", ret: "option<vec<bool>>"),
                M("count_async", "async", ret: "vec<bool>", ps: [("flags", "slice<bool>"), ("more", "vec<bool>")]),
                M("chunks", "stream", ret: "vec<bool>", ps: [("flags", "vec<bool>")])),
        };
        const string user = """
            using Demo;
            static class Use
            {
                static async System.Threading.Tasks.Task Go(System.Threading.CancellationToken ct)
                {
                    using var e = Engine.Create();
                    bool[] flags = { true, false };
                    uint n = e.Count(flags, flags);
                    using System.Buffers.IMemoryOwner<bool> negated = e.Negate(null);
                    using System.Buffers.IMemoryOwner<bool>? maybe = e.Maybe();
                    using System.Buffers.IMemoryOwner<bool> owner = await e.CountAsync(flags, flags, ct);
                    await foreach (System.Buffers.IMemoryOwner<bool> chunk in e.Chunks(flags, ct)) chunk.Dispose();
                }
            }
            """;
        var r = Run(Manifest(shapes), userCode: user);
        AssertClean(r);
        Assert.Contains("public unsafe uint Count(global::System.ReadOnlySpan<bool> @flags, global::System.ReadOnlySpan<bool> @more)", r.Source);
        Assert.Contains("fixed (bool* __p_flags_ptr = @flags)", r.Source);
        Assert.Contains("global::System.ReadOnlyMemory<bool>? @flags", r.Source);
        Assert.Contains("global::Taskferry.Runtime.OwnedSliceConverter<bool>", r.Source);
        Assert.Contains("global::Taskferry.Runtime.OptionalOwnedSliceConverter<bool>", r.Source);
        Assert.Contains("CountAsync(global::System.ReadOnlyMemory<bool> @flags, global::System.ReadOnlyMemory<bool> @more,", r.Source);
        Assert.Contains("__tfy_ctx.Pin(@flags)", r.Source);
        Assert.Contains("IAsyncEnumerable<global::System.Buffers.IMemoryOwner<bool>> Chunks(global::System.ReadOnlyMemory<bool> @flags,", r.Source);
    }

    /// <summary>Callbacks, string arrays and enums inside records / slices (manifest version 4).</summary>
    private static string[] SurfaceShapes() =>
    [
        Record("Point", fields: [("x", "f64"), ("y", "f64")]),
        Enum("Shape", "u8", variants: [("Circle", "1"), ("Square", "4")]),
        Record("Pixel", fields: [("at", "Point"), ("shape", "Shape"), ("weight", "u16")]),
        Struct("Engine"),
        Impl("Engine", "demo",
            Ctor,
            M("tick", ret: "unit", ps: [("cb", "callback<unit>")]),
            M("count", ret: "unit", ps: [("n", "u32"), ("cb", "callback<u32>")]),
            M("count_again", ret: "u32", ps: [("cb", "callback<u32>"), ("other", "callback<u32>")]),
            M("describe", ret: "unit", ps: [("cb", "callback<Pixel,string,bool>")]),
            M("labels", ret: "unit", ps: [("cb", "callback<Shape,string>")]),
            M("fan_out", "async", ret: "u32", ps: [("cb", "callback<u32>"), ("n", "u32")]),
            M("progress", "stream", ret: "u32", ps: [("cb", "callback<u32>")]),
            M("join", ret: "string", ps: [("parts", "slice<str>"), ("more", "vec<string>")]),
            M("join_async", "async", ret: "string", ps: [("parts", "slice<str>"), ("more", "vec<string>")]),
            M("echo", "stream", ret: "string", ps: [("words", "vec<string>")]),
            M("sides", ret: "u32", ps: [("shapes", "slice<Shape>")]),
            M("shapes", ret: "vec<Shape>", ps: [("shapes", "vec<Shape>")]),
            M("shapes_async", "async", ret: "vec<Shape>", ps: [("shapes", "slice<Shape>")]),
            M("heaviest", ret: "Pixel", ps: [("pixels", "slice<Pixel>"), ("p", "option<Pixel>")])),
        Function(M("call_back_with", self: false, ret: "u32", ps: [("cb", "callback<u32>")])),
    ];

    [Fact]
    public void Callbacks_MapToActions_WithOneTrampolinePerShape()
    {
        const string user = """
            using Demo;
            static class Use
            {
                static async System.Threading.Tasks.Task Go(System.Threading.CancellationToken ct)
                {
                    using var e = Engine.Create();
                    e.Tick(() => { });
                    e.Count(3, (uint v) => { });
                    uint n = e.CountAgain(v => { }, v => { });
                    e.Describe((Pixel p, string s, bool b) => { });
                    e.Labels((Shape s, string t) => { });
                    System.Action<uint> stored = v => { };
                    n = await e.FanOutAsync(stored, 10, ct);
                    await foreach (uint i in e.Progress(stored, ct)) { }
                    n = DemoFunctions.CallBackWith(stored);
                }
            }
            """;
        var r = Run(Manifest(SurfaceShapes()), userCode: user);
        AssertClean(r);
        Assert.Contains("public unsafe void Tick(global::System.Action @cb)", r.Source);
        Assert.Contains("public unsafe void Describe(global::System.Action<global::Demo.Pixel, string, bool> @cb)", r.Source);
        // One trampoline per shape and library, however many methods use it.
        Assert.Single(System.Text.RegularExpressions.Regex.Matches(r.Source, @"internal static void __tfy_cb_3u32\("));
        Assert.Contains("internal static void __tfy_cb__unit(nint state, void* args)", r.Source);
        Assert.Contains("global::Taskferry.Runtime.RustCallbacks.Target<global::System.Action<uint>>(state)(*(uint*)args);", r.Source);
        Assert.Contains("internal struct __tfy_cbargs_5Pixel6string4bool\n    {\n        public global::Demo.Pixel Item0;\n        public global::Taskferry.Runtime.FfiReadOnlySlice Item1;\n        public byte Item2;\n    }", r.Source);
        // Argument structs are keyed by name, like func ones: one definition per library (F7).
        Assert.Single(System.Text.RegularExpressions.Regex.Matches(r.Source, @"internal struct __tfy_cbargs_5Pixel6string4bool\b"));
        Assert.Contains("(state)(((__tfy_cbargs_5Pixel6string4bool*)args)->Item0, global::Taskferry.Runtime.RustCallbacks.Utf8(((__tfy_cbargs_5Pixel6string4bool*)args)->Item1), ((__tfy_cbargs_5Pixel6string4bool*)args)->Item2 != 0);", r.Source);
        Assert.Contains("global::Taskferry.Runtime.RustCallbacks.OnUnhandledException(e);", r.Source);
        // B23: no delegate runs once .NET is shutting down.
        Assert.Contains("internal static void __tfy_cb__unit(nint state, void* args)\n    {\n        // .NET is shutting down: the delegate may touch torn-down state (B23).\n        if (global::Taskferry.Runtime.RustCallbacks.ShutdownStarted) return;\n", r.Source);
        // Three native arguments per callback; the handle is freed only if the native call never started.
        Assert.Contains("__TaskferryNative.tfy_demo__X__count_0123abcd(this.handle, @n, __p_cb, &__TaskferryNative.__tfy_cb_3u32, global::Taskferry.Runtime.RustCallbacks.Release, &__tfy_out);", r.Source);
        Assert.Contains("delegate* unmanaged[Cdecl]<nint, uint, nint, delegate* unmanaged[Cdecl]<nint, void*, void>, delegate* unmanaged[Cdecl]<nint, void>, global::Taskferry.Runtime.FfiOutcome<byte>*, void>", r.Source);
        // Every delegate is null-checked before any handle is allocated (no stranded first handle).
        int nullCheck = r.Source.IndexOf("ArgumentNullException.ThrowIfNull(@other);", StringComparison.Ordinal);
        int allocFirst = r.Source.IndexOf("nint __p_cb = global::Taskferry.Runtime.RustCallbacks.Alloc(@cb);\n        nint __p_other", StringComparison.Ordinal);
        Assert.InRange(nullCheck, 0, allocFirst);
        Assert.Contains("nint __p_cb = global::Taskferry.Runtime.RustCallbacks.Alloc(@cb);\n        nint __p_other = global::Taskferry.Runtime.RustCallbacks.Alloc(@other);", r.Source);
        Assert.Contains("catch\n        {\n            // The native call never started: the delegates were not handed to Rust.\n            global::Taskferry.Runtime.RustCallbacks.Free(__p_cb);\n            global::Taskferry.Runtime.RustCallbacks.Free(__p_other);\n            throw;\n        }", r.Source);
        Assert.Contains("__tfy_ctx.Abort();\n            global::Taskferry.Runtime.RustCallbacks.Free(__p_cb);\n            throw;", r.Source);
        Assert.True(r.Output.Emit(Stream.Null).Success);
    }

    [Fact]
    public void CallbackShapeNames_DoNotCollide_ForRecordsNamedLikeJoinedShapes()
    {
        var r = Run(Manifest(
            Record("A", fields: [("x", "u32")]),
            Record("B", fields: [("y", "u32")]),
            Record("A__B", fields: [("z", "u64")]),
            Struct("Engine"),
            Impl("Engine", "demo", Ctor,
                M("one", ret: "unit", ps: [("cb", "callback<A__B>")]),
                M("two", ret: "unit", ps: [("cb", "callback<A,B>")]))));
        AssertClean(r);
        Assert.Contains("internal static void __tfy_cb_4A__B(nint state, void* args)", r.Source);
        Assert.Contains("internal static void __tfy_cb_1A1B(nint state, void* args)", r.Source);
        Assert.Contains("global::System.Action<global::Demo.A__B>>(state)(*(global::Demo.A__B*)args);", r.Source);
        Assert.Contains("internal struct __tfy_cbargs_1A1B", r.Source);
        Assert.True(r.Output.Emit(Stream.Null).Success);
    }

    // B27: records / enums named like the callback types bind as ordinary value types.
    [Fact]
    public void TypesNamedFuncOrCallback_AreOrdinaryParameters()
    {
        var r = Run(Manifest(
            Record("Func", fields: [("x", "u32")]),
            Enum("Callback", "u8", variants: [("A", "1")]),
            Struct("Engine"),
            Impl("Engine", "demo", Ctor,
                M("take", ps: [("f", "Func"), ("c", "Callback"), ("cb", "callback<Func>"), ("g", "func<Callback->Func>")]))));
        AssertClean(r);
        Assert.Contains("public unsafe int Take(global::Demo.Func @f, global::Demo.Callback @c, global::System.Action<global::Demo.Func> @cb, global::System.Func<global::Demo.Callback, global::Demo.Func> @g)", r.Source);
        Assert.True(r.Output.Emit(Stream.Null).Success);
    }

    [Fact]
    public void CallbackOfUnknownType_ReportsTfy006_AndEmitsNoTrampoline()
    {
        var r = Run(Manifest(Struct("Engine"), Impl("Engine", "demo", Ctor, M("each", ps: [("cb", "callback<u32,Ghost>")]), M("add"))));
        Assert.Equal("TFY006", Assert.Single(r.GeneratorDiagnostics).Id);
        Assert.Empty(r.CompileDiagnostics);
        Assert.DoesNotContain("Ghost", r.Source);
        Assert.Contains(" Add()", r.Source);
    }

    /// <summary><c>Func&lt;A, R&gt;</c> parameters (manifest version 5; option / vec returns: 6).</summary>
    private static string[] FuncShapes() =>
    [
        Record("Point", fields: [("x", "f64"), ("y", "f64")]),
        Enum("Shape", "u8", variants: [("Circle", "1"), ("Square", "4")]),
        Struct("Engine"),
        Impl("Engine", "demo",
            Ctor,
            M("sum", ret: "i64", ps: [("n", "u32"), ("f", "func<u32->i32>")]),
            M("sum_again", ret: "i64", ps: [("f", "func<u32->i32>"), ("g", "func<u32->i32>")]),
            M("pick", ret: "bool", ps: [("f", "func<unit->bool>")]),
            M("name", ret: "string", ps: [("f", "func<string->string>")]),
            M("move_by", ret: "Point", ps: [("f", "func<Point,f64->Point>")]),
            M("both", ret: "unit", ps: [("cb", "callback<Point,f64>"), ("f", "func<Point,f64->Shape>")]),
            M("each", ret: "u32", ps: [("f", "func<u32->unit>")]),
            M("sum_async", "async", ret: "i64", ps: [("f", "func<u32->i32>")]),
            M("mapped", "stream", ret: "u32", ps: [("f", "func<u32->u32>")])),
        Function(M("apply", self: false, ret: "u32", ps: [("f", "func<u32->u32>")])),
    ];

    [Fact]
    public void Funcs_MapToFuncDelegates_WithOneTrampolinePerShape()
    {
        const string user = """
            using Demo;
            static class Use
            {
                static async System.Threading.Tasks.Task Go(System.Threading.CancellationToken ct)
                {
                    using var e = Engine.Create();
                    long s = e.Sum(3, v => (int)v);
                    s = e.SumAgain(v => 1, v => 2);
                    bool b = e.Pick(() => true);
                    string n = e.Name(x => x + "!");
                    Point p = e.MoveBy((pt, by) => new Point(pt.X + by, pt.Y));
                    e.Both((pt, by) => { }, (pt, by) => Shape.Square);
                    uint failed = e.Each(v => { });
                    s = await e.SumAsync(v => (int)v, ct);
                    await foreach (uint i in e.Mapped(v => v, ct)) { }
                    failed = DemoFunctions.Apply(v => v + 1);
                }
            }
            """;
        var r = Run(Manifest(FuncShapes()), userCode: user);
        AssertClean(r);
        Assert.Contains("public unsafe long Sum(uint @n, global::System.Func<uint, int> @f)", r.Source);
        Assert.Contains("public unsafe bool Pick(global::System.Func<bool> @f)", r.Source);
        Assert.Contains("public unsafe uint Each(global::System.Action<uint> @f)", r.Source);
        // One trampoline per shape and library; func and callback shapes do not share argument structs.
        Assert.Single(System.Text.RegularExpressions.Regex.Matches(r.Source, @"internal static byte __tfy_fn_3u323i32\("));
        Assert.Contains("internal static byte __tfy_fn_4bool(nint state, void* args, void* ret, global::Taskferry.Runtime.FfiStringSink* error)", r.Source);
        Assert.Contains("*(int*)ret = global::Taskferry.Runtime.RustCallbacks.Target<global::System.Func<uint, int>>(state)(*(uint*)args);\n            return 0;", r.Source);
        Assert.Contains("*(byte*)ret = global::Taskferry.Runtime.RustCallbacks.Target<global::System.Func<bool>>(state)() ? (byte)1 : (byte)0;", r.Source);
        Assert.Contains("global::Taskferry.Runtime.FfiStringSink.Set((global::Taskferry.Runtime.FfiStringSink*)ret, global::Taskferry.Runtime.RustCallbacks.Target<global::System.Func<string, string>>(state)(global::Taskferry.Runtime.RustCallbacks.Utf8(*(global::Taskferry.Runtime.FfiReadOnlySlice*)args)));", r.Source);
        Assert.Contains("*(global::Demo.Point*)ret = global::Taskferry.Runtime.RustCallbacks.Target<global::System.Func<global::Demo.Point, double, global::Demo.Point>>(state)(((__tfy_fnargs_5Point3f64*)args)->Item0, ((__tfy_fnargs_5Point3f64*)args)->Item1);", r.Source);
        Assert.Contains("*(global::Demo.Shape*)ret = ", r.Source);
        Assert.Contains("internal struct __tfy_cbargs_5Point3f64", r.Source);
        Assert.Single(System.Text.RegularExpressions.Regex.Matches(r.Source, @"internal struct __tfy_fnargs_5Point3f64\b"));
        Assert.Contains("global::Taskferry.Runtime.RustCallbacks.Target<global::System.Action<uint>>(state)(*(uint*)args);\n            return 0;", r.Source);
        Assert.Contains("return global::Taskferry.Runtime.FfiStringSink.SetException(error, e);", r.Source);
        Assert.Contains("if (global::Taskferry.Runtime.RustCallbacks.ShutdownStarted) return global::Taskferry.Runtime.RustCallbacks.RefuseAfterExit(error);\n        try", r.Source);
        Assert.DoesNotContain("__tfy_fn_3u324unit(nint state, void* args)\n", r.Source);
        // Same three native arguments as a callback, with the value-returning trampoline type.
        Assert.Contains("__TaskferryNative.tfy_demo__X__sum_0123abcd(this.handle, @n, __p_f, &__TaskferryNative.__tfy_fn_3u323i32, global::Taskferry.Runtime.RustCallbacks.Release, &__tfy_out);", r.Source);
        Assert.Contains("delegate* unmanaged[Cdecl]<nint, uint, nint, delegate* unmanaged[Cdecl]<nint, void*, void*, global::Taskferry.Runtime.FfiStringSink*, byte>, delegate* unmanaged[Cdecl]<nint, void>,", r.Source);
        Assert.True(r.Output.Emit(Stream.Null).Success);
    }

    [Fact]
    public void FuncReturns_OptionsAndVectors_WriteThroughOptionsAndSinks()
    {
        const string user = """
            using Demo;
            static class Use
            {
                static void Go()
                {
                    using var e = Engine.Create();
                    e.Maybe(v => v > 1 ? v : null);
                    e.MaybeBool(() => null);
                    e.MaybeName(() => null);
                    e.MaybeShape(s => Shape.Square);
                    e.MaybePoint(() => new Point(1, 2));
                    e.Values(n => new uint[n]);
                    e.Points(() => new System.ReadOnlyMemory<Point>(new Point[] { new(1, 2), new(3, 4) }, 0, 1));
                    e.Shapes(() => System.Array.Empty<Shape>());
                    e.MaybeBytes(() => null);
                    e.MaybeBytes(() => new byte[] { 1 });
                    e.Words(() => new[] { "a" });
                }
            }
            """;
        var r = Run(Manifest(
            Record("Point", fields: [("x", "f64"), ("y", "f64")]),
            Enum("Shape", "u8", variants: [("Circle", "1"), ("Square", "4")]),
            Struct("Engine"),
            Impl("Engine", "demo",
                Ctor,
                M("maybe", ps: [("f", "func<u32->option<u32>>")]),
                M("maybe_bool", ps: [("f", "func<unit->option<bool>>")]),
                M("maybe_name", ps: [("f", "func<unit->option<string>>")]),
                M("maybe_shape", ps: [("f", "func<Shape->option<Shape>>")]),
                M("maybe_point", ps: [("f", "func<unit->option<Point>>")]),
                M("values", ps: [("f", "func<u32->vec<u32>>")]),
                M("values_again", ps: [("f", "func<u32->vec<u32>>")]),
                M("plain", ps: [("f", "func<u32->u32>")]),
                M("points", ps: [("f", "func<unit->vec<Point>>")]),
                M("shapes", ps: [("f", "func<unit->vec<Shape>>")]),
                M("maybe_bytes", ps: [("f", "func<unit->option<vec<u8>>>")]),
                M("words", ps: [("f", "func<unit->vec<string>>")]))), userCode: user);
        AssertClean(r);
        Assert.Contains("public unsafe int Maybe(global::System.Func<uint, uint?> @f)", r.Source);
        Assert.Contains("public unsafe int MaybeBool(global::System.Func<bool?> @f)", r.Source);
        Assert.Contains("public unsafe int MaybeName(global::System.Func<string?> @f)", r.Source);
        Assert.Contains("public unsafe int MaybePoint(global::System.Func<global::Demo.Point?> @f)", r.Source);
        Assert.Contains("public unsafe int Values(global::System.Func<uint, global::System.ReadOnlyMemory<uint>> @f)", r.Source);
        Assert.Contains("public unsafe int MaybeBytes(global::System.Func<global::System.ReadOnlyMemory<byte>?> @f)", r.Source);
        Assert.Contains("public unsafe int Words(global::System.Func<string[]> @f)", r.Source);

        // Return wrappers are letters in the shape name, so `option<u32>` is not `u32` and never collides
        // with an argument list (every argument name starts with its length).
        Assert.Single(System.Text.RegularExpressions.Regex.Matches(r.Source, @"internal static byte __tfy_fn_3u32V3u32\("));
        Assert.Contains("internal static byte __tfy_fn_3u32O3u32(", r.Source);
        Assert.Contains("internal static byte __tfy_fn_3u323u32(", r.Source);
        Assert.Contains("internal static byte __tfy_fn_OV2u8(", r.Source);
        Assert.Contains("internal static byte __tfy_fn_V6string(", r.Source);

        const string rt = "global::Taskferry.Runtime.";
        Assert.Contains($"*({rt}FfiOption<uint>*)ret = {rt}RustCallbacks.Target<global::System.Func<uint, uint?>>(state)(*(uint*)args) is {{ }} __v ? new {rt}FfiOption<uint> {{ HasValue = 1, Value = __v }} : default;", r.Source);
        Assert.Contains($"*({rt}FfiOption<byte>*)ret = {rt}RustCallbacks.Target<global::System.Func<bool?>>(state)() is {{ }} __v ? new {rt}FfiOption<byte> {{ HasValue = 1, Value = __v ? (byte)1 : (byte)0 }} : default;", r.Source);
        Assert.Contains($"*({rt}FfiOption<global::Demo.Point>*)ret = ", r.Source);
        Assert.Contains($"if ({rt}RustCallbacks.Target<global::System.Func<string?>>(state)() is {{ }} __v) {rt}FfiStringSink.Set(({rt}FfiStringSink*)ret, __v);", r.Source);
        Assert.Contains($"{rt}FfiSliceSink.Set(({rt}FfiSliceSink*)ret, {rt}RustCallbacks.Target<global::System.Func<uint, global::System.ReadOnlyMemory<uint>>>(state)(*(uint*)args));", r.Source);
        Assert.Contains($"{rt}FfiSliceSink.Set(({rt}FfiSliceSink*)ret, {rt}RustCallbacks.Target<global::System.Func<global::System.ReadOnlyMemory<global::Demo.Shape>>>(state)());", r.Source);
        Assert.Contains($"if ({rt}RustCallbacks.Target<global::System.Func<global::System.ReadOnlyMemory<byte>?>>(state)() is {{ }} __v) {rt}FfiSliceSink.Set(({rt}FfiSliceSink*)ret, __v);", r.Source);
        Assert.Contains($"{rt}FfiStringSink.SetAll(({rt}FfiStringSink*)ret, {rt}RustCallbacks.Target<global::System.Func<string[]>>(state)());", r.Source);
        Assert.True(r.Output.Emit(Stream.Null).Success);
    }

    [Theory]
    [InlineData("func<u32->option<Ghost>>", "TFY006")]
    [InlineData("func<u32->vec<Ghost>>", "TFY006")]
    [InlineData("func<u32->option<Engine>>", "TFY008")]
    [InlineData("func<u32->vec<Engine>>", "TFY008")]
    public void FuncReturningUnsupportedWrappedTypes_IsReported(string type, string id)
    {
        var r = Run(Manifest(Struct("Engine"), Impl("Engine", "demo", Ctor, M("each", ps: [("f", type)]), M("add"))));
        Assert.Equal(id, Assert.Single(r.GeneratorDiagnostics).Id);
        Assert.Empty(r.CompileDiagnostics);
        Assert.DoesNotContain(" Each(", r.Source);
        Assert.Contains(" Add()", r.Source);
    }

    [Theory]
    [InlineData("func<u32->Ghost>")]
    [InlineData("func<Ghost->u32>")]
    public void FuncOfUnknownType_ReportsTfy006(string type)
    {
        var r = Run(Manifest(Struct("Engine"), Impl("Engine", "demo", Ctor, M("each", ps: [("f", type)]), M("add"))));
        Assert.Equal("TFY006", Assert.Single(r.GeneratorDiagnostics).Id);
        Assert.Empty(r.CompileDiagnostics);
        Assert.DoesNotContain("Ghost", r.Source);
        Assert.Contains(" Add()", r.Source);
    }

    /// <summary><c>AsyncFunc&lt;A, R&gt;</c> parameters (manifest version 6).</summary>
    [Fact]
    public void AsyncFuncs_MapToValueTaskDelegates_WithStartTrampolinesAndSharedWriters()
    {
        const string user = """
            using Demo;
            using System.Threading;
            using System.Threading.Tasks;
            static class Use
            {
                static async Task Go(CancellationToken token)
                {
                    using var e = Engine.Create();
                    int n = await e.MapAsync(3, async (v, ct) => { await Task.Yield(); return (int)v; }, token);
                    n = await e.MapAsync(3, (v, ct) => ValueTask.FromResult(1));
                    await e.RunAsync(ct => ValueTask.CompletedTask);
                    Point p = await e.MoveAsync((pt, by, ct) => ValueTask.FromResult(pt));
                    string? s = await e.NameAsync((x, ct) => ValueTask.FromResult<string?>(null));
                    using var values = await e.ValuesAsync((v, ct) => ValueTask.FromResult(new System.ReadOnlyMemory<uint>(new uint[] { v })));
                    n = e.Sync((v, ct) => ValueTask.FromResult(2), v => 3);
                    await foreach (uint i in e.Mapped((v, ct) => ValueTask.FromResult(v), token)) { }
                }
            }
            """;
        var r = Run(Manifest(
            Record("Point", fields: [("x", "f64"), ("y", "f64")]),
            Struct("Engine"),
            Impl("Engine", "demo",
                Ctor,
                M("map", "async", ret: "i32", ps: [("n", "u32"), ("f", "asyncfunc<u32->i32>")]),
                M("run", "async", ps: [("f", "asyncfunc<unit->unit>")]),
                M("move", "async", ret: "Point", ps: [("f", "asyncfunc<Point,f64->Point>")]),
                M("name", "async", ret: "option<string>", ps: [("f", "asyncfunc<string->option<string>>")]),
                M("values", "async", ret: "vec<u32>", ps: [("f", "asyncfunc<u32->vec<u32>>")]),
                M("sync", ret: "i32", ps: [("f", "asyncfunc<u32->i32>"), ("g", "func<u32->i32>")]),
                M("mapped", "stream", ret: "u32", ps: [("f", "asyncfunc<u32->u32>")]))), userCode: user);
        AssertClean(r);
        const string rt = "global::Taskferry.Runtime.";
        const string ct = "global::System.Threading.CancellationToken";
        Assert.Contains($"MapAsync(uint @n, global::System.Func<uint, {ct}, global::System.Threading.Tasks.ValueTask<int>> @f, {ct} cancellationToken = default)", r.Source);
        Assert.Contains($"RunAsync(global::System.Func<{ct}, global::System.Threading.Tasks.ValueTask> @f", r.Source);
        Assert.Contains($"global::System.Func<global::Demo.Point, double, {ct}, global::System.Threading.Tasks.ValueTask<global::Demo.Point>> @f", r.Source);
        Assert.Contains($"global::System.Func<string, {ct}, global::System.Threading.Tasks.ValueTask<string?>> @f", r.Source);

        // Start trampolines per shape; func and asyncfunc shapes with the same signature do not collide.
        Assert.Single(System.Text.RegularExpressions.Regex.Matches(r.Source, @"internal static void __tfy_afn_3u323i32\("));
        Assert.Contains("internal static byte __tfy_fn_3u323i32(", r.Source);
        Assert.Contains($"internal static void __tfy_afn_4unit(nint state, void* args, nint ctx, delegate* unmanaged[Cdecl]<nint, delegate* unmanaged[Cdecl]<nint, void*, {rt}FfiStringSink*, byte>, nint, void> complete, {rt}FfiCancelToken* token)", r.Source);
        Assert.Contains("internal static void __tfy_afn_6stringO6string(", r.Source);
        Assert.Contains($"__task = {rt}RustCallbacks.Target<global::System.Func<uint, {ct}, global::System.Threading.Tasks.ValueTask<int>>>(state)(*(uint*)args, __source.Token);", r.Source);
        Assert.Contains($"__task = {rt}RustCallbacks.Target<global::System.Func<{ct}, global::System.Threading.Tasks.ValueTask>>(state)(__source.Token);", r.Source);
        Assert.Contains("__task = global::System.Threading.Tasks.ValueTask.FromException<int>(e);", r.Source);
        Assert.Contains("__task = global::System.Threading.Tasks.ValueTask.FromException(e);", r.Source);
        Assert.Contains($"{rt}RustCallbacks.CompleteAsyncCall(__task, ctx, complete, &__tfy_afw_3i32, __source, token);", r.Source);
        Assert.Contains($"if ({rt}RustCallbacks.ShutdownStarted)\n        {{\n            {rt}RustCallbacks.RefuseAfterExit(ctx, complete);", r.Source);
        // The argument struct is shared with func shapes of the same arguments.
        Assert.Single(System.Text.RegularExpressions.Regex.Matches(r.Source, @"internal struct __tfy_fnargs_5Point3f64\b"));

        // One writer per return type, shared by every shape returning it.
        Assert.Single(System.Text.RegularExpressions.Regex.Matches(r.Source, @"internal static byte __tfy_afw_3i32\("));
        Assert.Contains($"*(int*)ret = {rt}RustCallbacks.AsyncResult<int>(source);", r.Source);
        Assert.Contains($"{rt}RustCallbacks.AsyncResult(source);\n            return 0;", r.Source);
        Assert.Contains($"if ({rt}RustCallbacks.AsyncResult<string?>(source) is {{ }} __v) {rt}FfiStringSink.Set(({rt}FfiStringSink*)ret, __v);", r.Source);
        Assert.Contains($"{rt}FfiSliceSink.Set(({rt}FfiSliceSink*)ret, {rt}RustCallbacks.AsyncResult<global::System.ReadOnlyMemory<uint>>(source));", r.Source);
        Assert.Contains($"return {rt}RustCallbacks.SetAsyncException(error, e);", r.Source);

        // Native arguments: the handle, the start trampoline and the release function.
        Assert.Contains($"__p_f, &__TaskferryNative.__tfy_afn_3u323i32, {rt}RustCallbacks.Release", r.Source);
        Assert.True(r.Output.Emit(Stream.Null).Success);
    }

    [Theory]
    [InlineData("asyncfunc<u32->Ghost>", "TFY006")]
    [InlineData("asyncfunc<Ghost->u32>", "TFY006")]
    [InlineData("asyncfunc<u32->option<Engine>>", "TFY008")]
    public void AsyncFuncOfUnsupportedType_IsReported(string type, string id)
    {
        var r = Run(Manifest(Struct("Engine"), Impl("Engine", "demo", Ctor, M("each", "async", ps: [("f", type)]), M("add"))));
        Assert.Equal(id, Assert.Single(r.GeneratorDiagnostics).Id);
        Assert.Empty(r.CompileDiagnostics);
        Assert.DoesNotContain(" EachAsync(", r.Source);
        Assert.Contains(" Add()", r.Source);
    }

    /// <summary><c>Option&lt;Callback&lt;A&gt;&gt;</c> and the like: nullable delegates (manifest version 6).</summary>
    [Fact]
    public void OptionalCallbacks_AreNullableDelegates_WithHandleZeroForNull()
    {
        const string user = """
            using Demo;
            using System.Threading.Tasks;
            static class Use
            {
                static async Task Go()
                {
                    using var e = Engine.Create();
                    e.Count(v => { }, null);
                    e.Count(v => { }, () => { });
                    uint n = e.Map(null);
                    n = e.Map(v => v + 1);
                    n = await e.MapAsync(null);
                    n = await e.MapAsync((v, ct) => ValueTask.FromResult(v));
                    await foreach (uint i in e.Progress(null)) { }
                }
            }
            """;
        var r = Run(Manifest(
            Struct("Engine"),
            Impl("Engine", "demo",
                Ctor,
                M("count", ret: "unit", ps: [("cb", "callback<u32>"), ("done", "option<callback<unit>>")]),
                M("map", ret: "u32", ps: [("f", "option<func<u32->u32>>")]),
                M("map_async", "async", ret: "u32", ps: [("f", "option<asyncfunc<u32->u32>>")]),
                M("progress", "stream", ret: "u32", ps: [("cb", "option<callback<u32>>")]))), userCode: user);
        AssertClean(r);
        const string cbs = "global::Taskferry.Runtime.RustCallbacks";
        Assert.Contains("public unsafe void Count(global::System.Action<uint> @cb, global::System.Action? @done)", r.Source);
        Assert.Contains("public unsafe uint Map(global::System.Func<uint, uint>? @f)", r.Source);
        Assert.Contains("MapAsync(global::System.Func<uint, global::System.Threading.CancellationToken, global::System.Threading.Tasks.ValueTask<uint>>? @f, ", r.Source);
        // Only the required delegate is null-checked; a null optional one registers and frees nothing.
        Assert.Single(System.Text.RegularExpressions.Regex.Matches(r.Source, @"ThrowIfNull\("));
        Assert.Contains("ArgumentNullException.ThrowIfNull(@cb);", r.Source);
        Assert.Contains($"nint __p_cb = {cbs}.Alloc(@cb);\n        nint __p_done = @done is null ? 0 : {cbs}.Alloc(@done);", r.Source);
        Assert.Contains($"{cbs}.Free(__p_cb);\n            if (__p_done != 0) {cbs}.Free(__p_done);\n            throw;", r.Source);
        Assert.Contains($"__tfy_ctx.Abort();\n            if (__p_f != 0) {cbs}.Free(__p_f);\n            throw;", r.Source);
        // The same native arguments and trampolines as the callback inside.
        Assert.Contains($"(this.handle, __p_cb, &__TaskferryNative.__tfy_cb_3u32, {cbs}.Release, __p_done, &__TaskferryNative.__tfy_cb__unit, {cbs}.Release, &__tfy_out);", r.Source);
        Assert.Single(System.Text.RegularExpressions.Regex.Matches(r.Source, @"internal static void __tfy_cb_3u32\("));
        Assert.True(r.Output.Emit(Stream.Null).Success);
    }

    [Theory]
    [InlineData("option<callback<Ghost>>", "TFY006")]
    [InlineData("option<func<u32->option<Engine>>>", "TFY008")]
    public void OptionalCallbackOfUnsupportedType_IsReported(string type, string id)
    {
        var r = Run(Manifest(Struct("Engine"), Impl("Engine", "demo", Ctor, M("each", ps: [("f", type)]), M("add"))));
        Assert.Equal(id, Assert.Single(r.GeneratorDiagnostics).Id);
        Assert.Empty(r.CompileDiagnostics);
        Assert.Contains(" Add()", r.Source);
    }

    [Fact]
    public void AsyncFuncWithoutReturnType_IsAnInvalidManifest()
    {
        var r = Run(Manifest(Struct("Engine"), Impl("Engine", "demo", Ctor, M("each", ps: [("f", "asyncfunc<u32>")]))));
        var d = Assert.Single(r.GeneratorDiagnostics);
        Assert.Equal("TFY001", d.Id);
        Assert.Contains("has no return type", d.GetMessage());
    }

    [Fact]
    public void FuncWithoutReturnType_IsAnInvalidManifest()
    {
        var r = Run(Manifest(Struct("Engine"), Impl("Engine", "demo", Ctor, M("each", ps: [("f", "func<u32>")]))));
        var d = Assert.Single(r.GeneratorDiagnostics);
        Assert.Equal("TFY001", d.Id);
        Assert.Contains("has no return type", d.GetMessage());
    }

    [Fact]
    public void StringArrays_AreSpansOrArrays_EncodedForTheCallOnly()
    {
        const string user = """
            using Demo;
            static class Use
            {
                static async System.Threading.Tasks.Task Go()
                {
                    using var e = Engine.Create();
                    string s = e.Join(["a", "b"], new[] { "c" });
                    s = await e.JoinAsync(["a"], []);
                    await foreach (string w in e.Echo(new[] { "x" })) { }
                }
            }
            """;
        var r = Run(Manifest(SurfaceShapes()), userCode: user);
        AssertClean(r);
        Assert.Contains("public unsafe string Join(global::System.ReadOnlySpan<string> @parts, global::System.ReadOnlySpan<string> @more)", r.Source);
        Assert.Contains("JoinAsync(global::System.ReadOnlySpan<string> @parts, global::System.ReadOnlySpan<string> @more, global::System.Threading.CancellationToken cancellationToken = default)", r.Source);
        Assert.Contains("Echo(string[] @words,", r.Source);
        Assert.Contains("using var __p_parts = new global::Taskferry.Runtime.Utf8ArrayArg(@parts);", r.Source);
        Assert.Contains("(this.handle, __p_parts.Slice, __p_more.Slice, &__tfy_out)", r.Source);
    }

    // H3: sync shims do not zero the outcome (Rust writes all of it) or their stackalloc UTF-8 buffers.
    [Fact]
    public void SyncShims_SkipZeroingTheOutcomeAndStackBuffers()
    {
        var r = Run(Manifest(SurfaceShapes()));
        AssertClean(r);
        Assert.DoesNotContain("__tfy_out = default", r.Source);
        Assert.Contains("global::System.Runtime.CompilerServices.Unsafe.SkipInit(out global::Taskferry.Runtime.FfiOutcome<", r.Source);
        Assert.Contains("[global::System.Runtime.CompilerServices.SkipLocalsInit]\n    public unsafe string Join(", r.Source);
        Assert.Contains("[global::System.Runtime.CompilerServices.SkipLocalsInit]\n    private unsafe nint EchoOpen(", r.Source);
        // Async shims keep the default: their locals outlive nothing Rust writes.
        Assert.DoesNotContain("[global::System.Runtime.CompilerServices.SkipLocalsInit]\n    public unsafe global::System.Threading.Tasks.ValueTask", r.Source);
    }

    [Fact]
    public void EnumsInRecordsAndSlices_AreBlittableMirrors()
    {
        const string user = """
            using Demo;
            static class Use
            {
                static async System.Threading.Tasks.Task Go()
                {
                    using var e = Engine.Create();
                    var p = new Pixel(new Point(1, 2), Shape.Square, 3);
                    p.Shape = Shape.Circle;
                    uint sides = e.Sides([Shape.Circle, p.Shape]);
                    using System.Buffers.IMemoryOwner<Shape> shapes = e.Shapes(new[] { Shape.Square });
                    using var more = await e.ShapesAsync(new[] { Shape.Square });
                    Pixel h = e.Heaviest([p], null);
                }
            }
            """;
        var r = Run(Manifest(SurfaceShapes()), userCode: user);
        AssertClean(r);
        Assert.Contains("private global::Demo.Shape _shape;", r.Source);
        Assert.Contains("public unsafe uint Sides(global::System.ReadOnlySpan<global::Demo.Shape> @shapes)", r.Source);
        Assert.Contains("fixed (global::Demo.Shape* __p_shapes_ptr = @shapes)", r.Source);
        Assert.Contains("global::Taskferry.Runtime.OwnedSliceConverter<global::Demo.Shape>", r.Source);
        Assert.Contains("RecordLayout.Check(library, \"tfy_demo__Pixel__layout\", \"Demo.Pixel\", global::Demo.Pixel.__TaskferryLayout());", r.Source);
        Assert.True(r.Output.Emit(Stream.Null).Success);
    }

    [Fact]
    public void Namespaces_FromAttribute_ThenTaskferryNamespace_ThenLibrary()
    {
        string manifest = Manifest(TypeShapes());
        var byDefault = Run(manifest);
        Assert.Contains("namespace Demo;\n\n/// <summary>Free functions exported by the <c>demo</c> native library.</summary>\npublic static partial class DemoFunctions", byDefault.Source);
        Assert.Contains("namespace Demo.Geometry;\n\n/// <summary>Free functions exported by the <c>demo</c> native library.</summary>\npublic static partial class Geo", byDefault.Source);

        const string user = """
            using Acme.Tokenize;
            static class Use
            {
                static void Go()
                {
                    using var e = Engine.Create();
                    Point p = Demo.Geometry.Geo.Origin();
                    System.GC.KeepAlive(Demo.Levels.Level.High);
                    string v = DemoFunctions.Version();
                    System.GC.KeepAlive(NativeMethods.Library);
                }
            }
            """;
        var overridden = Run(manifest, userCode: user, taskferryNamespace: "Acme.Tokenize");
        AssertClean(overridden);
        Assert.DoesNotContain("namespace Demo;", overridden.Source);
    }

    [Fact]
    public void TypeNamedLikeItsNamespace_ReportsTfy005()
    {
        // crate `tokenizer` + struct `Tokenizer`: `Tokenizer.Create()` would bind to the namespace.
        string manifest = Manifest(Struct("Tokenizer", "tokenizer"), Impl("Tokenizer", "tokenizer", Ctor));
        var r = Run(manifest);
        var d = Assert.Single(r.GeneratorDiagnostics);
        Assert.Equal("TFY005", d.Id);
        Assert.Equal(DiagnosticSeverity.Warning, d.Severity);
        Assert.Contains("TaskferryNamespace", d.GetMessage());

        // The suggested fix: `Tokenizer.Create()` now binds to the class.
        const string user = "using Acme.Text; static class Use { static void Go() { using var t = Tokenizer.Create(); } }";
        AssertClean(Run(manifest, userCode: user, taskferryNamespace: "Acme.Text"));
    }

    /// <summary><c>#[dotnet_export(data)]</c> structs in every position (manifest version 6).</summary>
    private static string[] DataShapes() =>
    [
        Record("Point", fields: [("x", "f64"), ("on", "bool")]),
        Enum("Shape", "u8", variants: [("Circle", "1")]),
        Data("Query", ("text", "string"), ("limit", "u32"), ("language", "option<string>"), ("min", "option<f64>"),
            ("tags", "map<string,vec<option<string>>>"), ("grid", "vec<vec<i32>>"), ("at", "Point"), ("shapes", "vec<Shape>"),
            ("next", "option<vec<Query>>")),
        Data("Empty"),
        Function(M("find", self: false, ret: "Query", ps: [("query", "Query")])),
        Function(M("find_many", self: false, ret: "vec<Query>", ps: [("queries", "slice<Query>"), ("more", "vec<Query>")])),
        Function(M("maybe", self: false, ret: "option<Query>", ps: [("one", "option<Query>"), ("many", "option<vec<Query>>")])),
        Function(M("find_all", "async", self: false, ret: "option<vec<Query>>", ps: [("one", "Query"), ("queries", "slice<Query>"), ("more", "vec<Query>")])),
        Function(M("watch", "stream", self: false, ret: "Query", ps: [("one", "option<Query>"), ("queries", "vec<Query>")])),
    ];

    [Fact]
    public void DataStructs_AreRecords_WithOptionalOptionFields()
    {
        const string user = """
            using Demo;
            static class Use
            {
                static async System.Threading.Tasks.Task Go(System.Threading.CancellationToken ct)
                {
                    var q = new Query
                    {
                        Text = "a", Limit = 1, Grid = [[1], []], At = new Point(1, true), Shapes = [Shape.Circle],
                        Tags = new System.Collections.Generic.Dictionary<string, string?[]> { ["k"] = [null] },
                    };
                    string? language = (q with { Language = "en" }).Language;
                    Query found = DemoFunctions.Find(q);
                    Query[] many = DemoFunctions.FindMany([q], []);
                    Query? maybe = DemoFunctions.Maybe(null, [q]);
                    Query[]? all = await DemoFunctions.FindAllAsync(q, [q], [], ct);
                    await foreach (Query w in DemoFunctions.Watch(null, [q], ct)) { }
                }
            }
            """;
        var r = Run(Manifest(DataShapes()), userCode: user);
        AssertClean(r);
        // Decoded by the Rust future: the buffer has to outlive the native call.
        Assert.Contains("__tfy_ctx.Pin(__p_queries)", r.Source);
        // Also the types it holds, whose size and layout may not show a change.
        foreach (string type in new[] { "Query", "Point", "Shape" })
            Assert.Contains($"RustData.Check(library, \"tfy_demo__{type}__schema_0123abcd\", \"Demo.{type}\");", r.Source);
        // The layout check reads one entry per field, so the fields have to be checked first.
        int schema = r.Source.IndexOf("tfy_demo__Point__schema_0123abcd", StringComparison.Ordinal);
        Assert.InRange(r.Source.IndexOf("tfy_demo__Point__layout", StringComparison.Ordinal), schema, int.MaxValue);

        var missing = Run(Manifest(DataShapes()), userCode: "class Use { object q = new Demo.Query { Text = \"a\" }; }");
        Assert.Contains(missing.CompileDiagnostics, d => d.Id == "CS9035"); // required member not set
    }

    [Theory]
    [InlineData("TFY008", "vec<Engine>")]
    [InlineData("TFY006", "option<Ghost>")]
    [InlineData("TFY002", "u32", "clone")]
    [InlineData("TFY002", "u32", "bad")]
    public void DataFieldsWithoutACSharpForm_AreReported(string id, string type, string name = "field")
    {
        var r = Run(Manifest(Struct("Engine"), Data("Bad", (name, type))));
        Assert.Equal(id, Assert.Single(r.GeneratorDiagnostics).Id);
    }

    [Theory]
    [InlineData("callback<Query>")]
    [InlineData("func<u32->Query>")]
    [InlineData("func<u32->option<Query>>")]
    [InlineData("func<u32->vec<Query>>")]
    [InlineData("asyncfunc<Query->unit>")]
    [InlineData("asyncfunc<u32->option<vec<Query>>>")]
    public void DataStructs_InCallbacks_AreReportedAsTfy008(string type)
    {
        var r = Run(Manifest([.. DataShapes(), Function(M("each", self: false, ps: [("f", type)]))]));
        Assert.Equal("TFY008", Assert.Single(r.GeneratorDiagnostics).Id);
        Assert.Empty(r.CompileDiagnostics);
        Assert.DoesNotContain(" Each(", r.Source);
    }

    [Theory]
    [InlineData(null, true)]
    [InlineData("public", true)]
    [InlineData("internal", false)]
    public void Visibility_AppliesToEveryGeneratedType(string? visibility, bool isPublic)
    {
        var r = Run(Manifest([.. TypeShapes(), Data("Options", ("shape", "Shape"))]), taskferryVisibility: visibility);
        AssertClean(r);
        string[] visible = r.Output.GlobalNamespace.GetNamespaceMembers().Single(n => n.Name == "Demo").GetTypeMembers()
            .Where(t => t.DeclaredAccessibility == Accessibility.Public).Select(t => t.Name).Order().ToArray();
        Assert.Equal(isPublic ? ["Big", "DemoFunctions", "Engine", "Options", "Point", "Segment", "Shape"] : [], visible);
    }

    /// <summary>Internal bindings with every type of manifest version 6, mixed within one method.</summary>
    [Fact]
    public void InternalVisibility_CompilesWithDataDelegatesObjectsAndBoolLists()
    {
        (string, string)[] all =
        [
            ("query", "Query"), ("flags", "slice<bool>"), ("more", "option<vec<bool>>"), ("others", "slice<ref<Engine>>"),
            ("rest", "option<vec<ref<Engine>>>"), ("pick", "func<Point,bool->option<vec<bool>>>"), ("words", "func<unit->vec<string>>"),
            ("ask", "asyncfunc<string,Shape->option<Point>>"), ("load", "asyncfunc<unit->vec<bool>>"), ("done", "callback<bool>"),
        ];
        // Streams have no borrowed parameters.
        (string, string)[] owned = [.. all.Select(p => (p.Item1, p.Item2.StartsWith("slice<") ? "vec<" + p.Item2["slice<".Length..] : p.Item2))];
        var r = Run(Manifest([.. DataShapes(), Data("Mask", ("bits", "vec<bool>"), ("maybe", "option<vec<bool>>")),
            Struct("Engine"),
            Impl("Engine", "demo", Ctor,
                M("run", ret: "option<Query>", ps: all),
                M("run_later", "async", ret: "vec<Mask>", ps: all),
                M("run_each", "stream", ret: "Mask", ps: owned),
                M("engines", ret: "option<vec<Engine>>"),
                M("bits", "stream", ret: "vec<bool>")),
            Function(M("run_free", "async", self: false, ret: "option<vec<Mask>>", ps: all))]),
            taskferryVisibility: "internal");
        AssertClean(r);
        Assert.DoesNotContain(r.Output.GlobalNamespace.GetNamespaceMembers().Single(n => n.Name == "Demo").GetTypeMembers(),
            t => t.DeclaredAccessibility == Accessibility.Public);
    }

    [Fact]
    public void UnknownVisibility_IsReported()
    {
        var d = Assert.Single(Run(Manifest(TypeShapes()), taskferryVisibility: "private").GeneratorDiagnostics);
        Assert.Contains("neither 'public' nor 'internal'", d.GetMessage());
    }

    /// <summary>Below C# 11 the generated code cannot compile: one TFY010 instead of CS8936 / CS8706 in every .g.cs.</summary>
    [Theory]
    [InlineData(LanguageVersion.CSharp10, false)]
    [InlineData(LanguageVersion.CSharp7_3, false)]
    [InlineData(LanguageVersion.CSharp11, true)]
    [InlineData(LanguageVersion.CSharp12, true)]
    public void LanguageVersionBelow11_ReportsTfy010_AndGeneratesNothing(LanguageVersion version, bool supported)
    {
        var r = Run(Manifest(TypeShapes()), language: version);
        if (supported)
        {
            AssertClean(r);
            Assert.NotEmpty(r.Generated);
            return;
        }
        var d = Assert.Single(r.GeneratorDiagnostics);
        Assert.Equal("TFY010", d.Id);
        Assert.Equal(DiagnosticSeverity.Error, d.Severity);
        Assert.Contains($"compiles with C# {version.ToDisplayString()}", d.GetMessage());
        Assert.Empty(r.Generated);
        Assert.Empty(r.CompileDiagnostics);
    }

    /// <summary>Exported objects as returns and parameters, and async constructors (manifest version 5).</summary>
    [Fact]
    public void Objects_ReturnAndPassWrappers_AndAsyncConstructors()
    {
        const string user = """
            using Demo;
            static class Use
            {
                static async System.Threading.Tasks.Task Go(System.Threading.CancellationToken ct)
                {
                    using Engine e = await Engine.CreateAsync("x", ct);
                    using Engine opened = await Engine.OpenAsync(ct);
                    using Session s = e.Session();
                    using Session s2 = await e.SessionAsync(1, ct);
                    using Session? maybe = e.Find(2);
                    using Engine fork = e.Fork();
                    int n = e.Use(s, s2);
                    n = await e.UseAsync(s, ct);
                    bool same = e.Same(fork);
                    using Session made = DemoFunctions.MakeSession();
                    n = await DemoFunctions.TotalAsync(s, ct);
                    await foreach (int i in e.Items(s, ct)) { }
                }
            }
            """;
        var r = Run(Manifest(
            Struct("Engine"),
            Impl("Engine", "demo",
                M("new", "async", self: false, ret: "Engine", ps: [("name", "string")]),
                M("open", "async", self: false, ret: "Engine"),
                M("session", ret: "Session"),
                M("session_async", "async", ret: "Session", ps: [("id", "u32")]),
                M("find", ret: "option<Session>", ps: [("id", "u32")]),
                M("fork", ret: "Engine"),
                M("use", ret: "i32", ps: [("a", "ref<Session>"), ("b", "ref<Session>")]),
                M("use_async", "async", ret: "i32", ps: [("a", "ref<Session>")]),
                M("same", ret: "bool", ps: [("other", "ref<Engine>")]),
                M("items", "stream", ret: "i32", ps: [("s", "ref<Session>")])),
            Struct("Session"),
            Function(M("make_session", self: false, ret: "Session")),
            Function(M("total_async", "async", self: false, ret: "i32", ps: [("s", "ref<Session>")]))), userCode: user);
        AssertClean(r);
        // The wrapper owns the returned handle; arguments are AddRef'd for the native call.
        Assert.Contains("RustTaskContext<nint, global::Demo.Session, global::Demo.Session.__TaskferryConverter>", r.Source);
        Assert.Contains("@a.DangerousAddRef(ref __p_a_ref);", r.Source);
        Assert.Contains("if (__p_a_ref) @a.DangerousRelease();", r.Source);
        Assert.Contains("@a.DangerousGetHandle()", r.Source);
        Assert.Contains("global::System.ArgumentNullException.ThrowIfNull(@a);", r.Source);
    }

    [Fact]
    public void Objects_ByValue_AreReportedAsTfy008()
    {
        var r = Run(Manifest(
            Struct("Engine"), Struct("Session"),
            Impl("Engine", "demo", Ctor,
                M("take", ps: [("s", "Session")]),
                M("opt", ps: [("s", "option<Session>")]),
                M("many", ps: [("s", "slice<Session>")]),
                M("each", ps: [("cb", "callback<Session>")]),
                M("owned", ps: [("s", "vec<Session>")]),
                M("add")),
            Record("Holder", fields: [("s", "Session")])));
        Assert.Equal(["TFY008", "TFY008", "TFY008", "TFY008", "TFY008", "TFY008"], r.GeneratorDiagnostics.Select(d => d.Id));
        Assert.All(r.GeneratorDiagnostics, d => Assert.Contains("'Session' is an exported object", d.GetMessage()));
        Assert.Contains(r.GeneratorDiagnostics, d => d.GetMessage().StartsWith("'Holder.s'", StringComparison.Ordinal));
        Assert.Empty(r.CompileDiagnostics);
        Assert.Contains(" Add()", r.Source);
        Assert.DoesNotContain("Take(", r.Source);
        Assert.DoesNotContain("struct Holder", r.Source);
    }

    /// <summary>Objects as stream items (also optional and in vectors), optional object parameters, and object vectors.</summary>
    [Fact]
    public void Objects_StreamItemsOptionalParametersAndVecs()
    {
        const string user = """
            using Demo;
            static class Use
            {
                static async System.Threading.Tasks.Task Go(Engine e, Session s, System.Threading.CancellationToken ct)
                {
                    await foreach (Session item in e.Sessions(3, ct)) item.Dispose();
                    await foreach (Session? item in e.Maybe(ct)) item?.Dispose();
                    await foreach (Session[] items in e.Batches(ct)) { }
                    int n = e.Use(null) + e.Use(s) + e.Keep(null);
                    n += await e.UseAsync(s, ct) + await e.UseAsync(null, ct);
                    Session[] all = e.All();
                    all = await e.AllAsync(ct);
                    n += DemoFunctions.Count(null);
                }
            }
            """;
        var r = Run(Manifest(
            Struct("Engine"), Struct("Session"),
            Impl("Engine", "demo", Ctor,
                M("sessions", "stream", ret: "Session", ps: [("n", "u32")]),
                M("maybe", "stream", ret: "option<Session>"),
                M("batches", "stream", ret: "vec<Session>"),
                M("use", ret: "i32", ps: [("s", "option<ref<Session>>")]),
                M("keep", ret: "i32", ps: [("s", "option<ref<Engine>>")]),
                M("use_async", "async", ret: "i32", ps: [("s", "option<ref<Session>>")]),
                M("all", ret: "vec<Session>"),
                M("all_async", "async", ret: "vec<Session>")),
            Function(M("count", self: false, ret: "i32", ps: [("s", "option<ref<Session>>")]))), userCode: user);
        AssertClean(r);
        Assert.Contains("RustBatchAsyncEnumerator<nint, global::Demo.Session, global::Demo.Session.__TaskferryConverter>", r.Source);
        Assert.Contains("RustBatchAsyncEnumerator<global::Taskferry.Runtime.FfiOption<nint>, global::Demo.Session?, global::Demo.Session.__TaskferryOptionConverter>", r.Source);
        Assert.Contains("ObjectArrayConverter<global::Demo.Session, global::Demo.Session.__TaskferryConverter>", r.Source);
        // Null passes handle 0 and takes no SafeHandle reference.
        Assert.Contains("(@s is null ? 0 : @s.DangerousGetHandle())", r.Source);
        Assert.Contains("@s?.DangerousAddRef(ref __p_s_ref);", r.Source);
        Assert.Contains("if (__p_s_ref) @s!.DangerousRelease();", r.Source);
        Assert.DoesNotContain("ThrowIfNull(@s)", r.Source);
    }

    /// <summary>Object arrays as parameters (also optional) and optional object arrays as returns (manifest version 6).</summary>
    [Fact]
    public void Objects_ArrayParametersAndOptionalArrayReturns()
    {
        const string user = """
            using Demo;
            static class Use
            {
                static async System.Threading.Tasks.Task Go(Engine e, Session s, System.Threading.CancellationToken ct)
                {
                    int n = e.Sum([s, s]) + e.Keep(new[] { s }) + e.Peers([e]);
                    n += await e.SumAsync(new[] { s }, ct) + await e.KeepAsync([], ct);
                    n += e.Count(null) + e.Count([s]) + await e.CountAsync(null, ct);
                    await foreach (int i in e.Each(new[] { s }, ct)) { }
                    Session[]? some = e.Maybe();
                    some = await e.MaybeAsync(ct);
                    await foreach (Session[]? items in e.Maybes(ct)) { }
                    n += DemoFunctions.Total([s]);
                }
            }
            """;
        var r = Run(Manifest(
            Struct("Engine"), Struct("Session"),
            Impl("Engine", "demo", Ctor,
                M("sum", ret: "i32", ps: [("all", "slice<ref<Session>>")]),
                M("keep", ret: "i32", ps: [("all", "vec<ref<Session>>")]),
                M("peers", ret: "i32", ps: [("all", "slice<ref<Engine>>")]),
                M("sum_async", "async", ret: "i32", ps: [("all", "slice<ref<Session>>")]),
                M("keep_async", "async", ret: "i32", ps: [("all", "vec<ref<Session>>")]),
                M("count", ret: "i32", ps: [("all", "option<vec<ref<Session>>>")]),
                M("count_async", "async", ret: "i32", ps: [("all", "option<vec<ref<Session>>>")]),
                M("shadow", ps: [("nameof", "ref<Session>"), ("some", "slice<ref<Session>>"), ("rest", "option<vec<ref<Session>>>")]),
                M("each", "stream", ret: "i32", ps: [("all", "vec<ref<Session>>")]),
                M("maybe", ret: "option<vec<Session>>"),
                M("maybe_async", "async", ret: "option<vec<Session>>"),
                M("maybes", "stream", ret: "option<vec<Session>>")),
            Function(M("total", self: false, ret: "i32", ps: [("all", "slice<ref<Session>>")]))), userCode: user);
        AssertClean(r);
        // Every element is AddRef'd (and released) by the argument helper; streams take an array.
        Assert.Contains("global::System.ReadOnlySpan<global::Demo.Session> @all", r.Source);
        Assert.Contains("using var __p_all = new global::Taskferry.Runtime.ObjectArrayArg<global::Demo.Session>(@all, \"all\");", r.Source);
        Assert.Contains("global::Demo.Session[] @all", r.Source);
        Assert.Contains("global::System.ArgumentNullException.ThrowIfNull(@all);", r.Source);
        Assert.Contains("global::Demo.Session[]? @all", r.Source);
        Assert.Contains("(byte)(@all is null ? 0 : 1)", r.Source);
        Assert.Contains("RustBatchAsyncEnumerator<global::Taskferry.Runtime.FfiOption<global::Taskferry.Runtime.FfiOwnedSlice>, global::Demo.Session[]?, global::Taskferry.Runtime.OptionalObjectArrayConverter<global::Demo.Session, global::Demo.Session.__TaskferryConverter>>", r.Source);
    }

    [Fact]
    public void UnknownType_ReportsTfy006_AndSkipsOnlyThatMember()
    {
        var r = Run(Manifest(Struct("Engine"), Impl("Engine", "demo", Ctor, M("take", ps: [("p", "Ghost")]), M("add")),
            Record("Holder", fields: [("g", "Ghost")]),
            Function(M("ghost", self: false, ret: "option<Ghost>"))));
        Assert.Equal(["TFY006", "TFY006", "TFY006"], r.GeneratorDiagnostics.Select(d => d.Id).Order());
        Assert.Empty(r.CompileDiagnostics);
        Assert.Contains(" Add()", r.Source);
        Assert.DoesNotContain("Take(", r.Source);
        Assert.DoesNotContain("struct Holder", r.Source);
    }

    [Fact]
    public void DuplicateType_ReportsTfy007()
    {
        var r = Run(Manifest(Struct("Engine"), Function(M("f", self: false), cls: "Engine")));
        Assert.Equal(["TFY007"], r.GeneratorDiagnostics.Select(d => d.Id));
        Assert.Empty(r.CompileDiagnostics);
    }

    [Fact]
    public void SameNameInTwoNamespaces_ReportsTfy009_AndBindsNothingThatUsesIt()
    {
        // B21: `Point` used to resolve to whichever entry came last, so `Take(Point)` could pass
        // one namespace's struct where Rust expects the other's layout.
        var r = Run(Manifest(
            Record("Point", ns: "Demo.A", fields: [("x", "f64"), ("y", "f64")]),
            Record("Point", ns: "Demo.B", fields: [("x", "u8")]),
            Record("Line", fields: [("from", "Point"), ("to", "Point")]),
            Function(M("take", self: false, ps: [("p", "Point")])),
            Function(M("points", self: false, ret: "vec<Point>")),
            Function(M("other", self: false))));
        var d = Assert.Single(r.GeneratorDiagnostics);
        Assert.Equal("TFY009", d.Id);
        Assert.Equal(DiagnosticSeverity.Error, d.Severity);
        Assert.Contains("'Point'", d.GetMessage());
        Assert.Contains("namespace 'Demo.A'", d.GetMessage());
        Assert.Contains("namespace 'Demo.B'", d.GetMessage());
        Assert.Empty(r.CompileDiagnostics);
        Assert.DoesNotContain("struct Point", r.Source);
        Assert.DoesNotContain("struct Line", r.Source);
        Assert.DoesNotContain("Take(", r.Source);
        Assert.DoesNotContain("Points(", r.Source);
        Assert.Contains(" Other()", r.Source);
    }

    [Fact]
    public void SameNameAcrossKindsAndCrates_ReportsTfy009()
    {
        // An object in another crate and an enum of the same library, both named `Mode`.
        var r = Run(Manifest(Struct("Mode", crate: "other"), Impl("Mode", "other", Ctor),
            Enum("Mode", "u8", variants: [("A", "0")]), Function(M("mode", self: false, ret: "Mode"))));
        var d = Assert.Single(r.GeneratorDiagnostics);
        Assert.Equal("TFY009", d.Id);
        Assert.Contains("struct in crate 'other'", d.GetMessage());
        Assert.Contains("enum in crate 'demo'", d.GetMessage());
        Assert.Empty(r.CompileDiagnostics);
        Assert.DoesNotContain("class Mode", r.Source);
        Assert.DoesNotContain("enum Mode", r.Source);
        Assert.DoesNotContain(" Mode()", r.Source);
    }

    [Theory]
    [InlineData("""{"version":6,"entries":[""", "truncated")]
    [InlineData("""{"version":6,"entries":[}""", "unexpected '}'")]
    [InlineData("""{"version":2 "entries":[]}""", "expected ','")]
    [InlineData("""{"version":2,"entries":[]}""", "version 2 is not supported")]
    [InlineData("""{"version":3,"entries":[]}""", "version 3 is not supported (expected 6)")]
    [InlineData("""{"version":4,"entries":[]}""", "version 4 is not supported (expected 6)")]
    [InlineData("""{"version":5,"entries":[]}""", "version 5 is not supported (expected 6)")]
    [InlineData("""{"version":6,"entries":[{"kind":"struct"}]}""", "missing string field 'crate'")]
    [InlineData("""{"version":6,"entries":[]} trailing""", "after the JSON value")]
    [InlineData("", "truncated")]
    public void MalformedManifest_ReportsTfy001WithLocation(string manifest, string message)
    {
        var r = Run(manifest);
        var d = Assert.Single(r.GeneratorDiagnostics);
        Assert.Equal("TFY001", d.Id);
        Assert.Contains(message, d.GetMessage());
        Assert.Equal(ManifestPath, d.Location.GetLineSpan().Path);
        Assert.Empty(r.Generated);
    }

    [Fact]
    public void ExportsResolveLazily_AMissingSymbolFailsOnlyItsOwnCall()
    {
        string native = FindExampleLibrary();
        // The real manifest plus one method the library does not export (a stale entry).
        string real = File.ReadAllText(Path.Combine(Path.GetDirectoryName(native)!, "taskferry-bindings.json"));
        int insertAt = real.IndexOf("\"methods\":[", real.IndexOf("\"struct\":\"StressOps\"", StringComparison.Ordinal), StringComparison.Ordinal) + "\"methods\":[".Length;
        string stale = real.Insert(insertAt,
            """{"name":"ghost","symbol":"tfy_taskferry_example__StressOps__ghost_deadbeef","kind":"sync","has_self":true,"params":[],"ret":"i32","doc":""},""");

        var r = Run(stale, "taskferry_example");
        AssertClean(r);
        // NativeLibrary.Load probes next to the assembly, so put both in a fresh directory.
        string dir = Directory.CreateTempSubdirectory("tfy-gen-").FullName;
        File.Copy(native, Path.Combine(dir, Path.GetFileName(native)));
        string dll = Path.Combine(dir, "Consumer.dll");
        Assert.True(r.Output.Emit(dll).Success);
        Assembly asm = Assembly.LoadFrom(dll);

        Type ops = asm.GetType("TaskferryExample.StressOps", throwOnError: true)!;
        using var instance = (IDisposable)ops.GetMethod("Create")!.Invoke(null, null)!;
        Assert.Equal(5, ops.GetMethod("Add")!.Invoke(instance, [2, 3]));

        var e = Assert.Throws<TargetInvocationException>(() => ops.GetMethod("Ghost")!.Invoke(instance, null));
        var missing = Assert.IsType<EntryPointNotFoundException>(e.InnerException);
        Assert.Contains("tfy_taskferry_example__StressOps__ghost_deadbeef", missing.Message);
        Assert.Contains("Rebuild the Rust crate", missing.Message);

        // The library (and every other binding) keeps working.
        Assert.Equal(7, ops.GetMethod("Add")!.Invoke(instance, [3, 4]));
    }

    /// <summary><c>target/release</c> cdylib built by <c>cargo build --release</c> (scripts/verify.sh runs it first).</summary>
    private static string FindExampleLibrary()
    {
        string file = OperatingSystem.IsWindows() ? "taskferry_example.dll"
            : OperatingSystem.IsMacOS() ? "libtaskferry_example.dylib" : "libtaskferry_example.so";
        for (var dir = new DirectoryInfo(AppContext.BaseDirectory); dir != null; dir = dir.Parent)
        {
            if (File.Exists(Path.Combine(dir.FullName, "Cargo.lock")))
            {
                string path = Path.Combine(dir.FullName, "target", "release", file);
                Assert.True(File.Exists(path), $"{path} not found: run `cargo build --release` first");
                return path;
            }
        }
        throw new InvalidOperationException("repository root (Cargo.lock) not found");
    }
}
