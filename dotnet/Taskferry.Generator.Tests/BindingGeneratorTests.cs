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

    private static string Manifest(params string[] entries) =>
        $$"""{"version":2,"default_library":"demo","entries":[{{string.Join(",\n", entries)}}]}""";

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

    private static Result Run(string manifest, string? taskferryLibrary = null, string userCode = "")
    {
        var parse = new CSharpParseOptions(LanguageVersion.Latest);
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
            new Options(taskferryLibrary));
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

    private sealed class Options(string? library) : AnalyzerConfigOptionsProvider
    {
        private sealed class Values(Dictionary<string, string> values) : AnalyzerConfigOptions
        {
            public override bool TryGetValue(string key, out string value) => values.TryGetValue(key, out value!);
        }

        private static readonly Values Empty = new([]);

        public override AnalyzerConfigOptions GlobalOptions { get; } =
            new Values(library is null ? [] : new() { ["build_property.TaskferryLibrary"] = library });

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
    }

    [Theory]
    [InlineData("""{"version":2,"entries":[""", "truncated")]
    [InlineData("""{"version":2,"entries":[}""", "unexpected '}'")]
    [InlineData("""{"version":2 "entries":[]}""", "expected ','")]
    [InlineData("""{"version":1,"entries":[]}""", "version 1 is not supported")]
    [InlineData("""{"version":2,"entries":[{"kind":"struct"}]}""", "missing string field 'crate'")]
    [InlineData("""{"version":2,"entries":[]} trailing""", "after the JSON value")]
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
