using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using System.Text;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.Text;

namespace Taskferry.Generator;

/// <summary>
/// Reads <c>taskferry-bindings.json</c> (emitted by <c>#[dotnet_export]</c>, passed as
/// AdditionalFiles) and generates one partial SafeHandle class per exported Rust struct.
///
/// Native calls use unmanaged function pointers instead of [LibraryImport]: a source generator
/// cannot feed another generator, so emitted [LibraryImport] partials would never be
/// implemented. All signatures are blittable, so there are no marshalling stubs and no runtime
/// reflection (NativeAOT-safe). Each export is resolved on first use and cached, so a manifest
/// that does not match the loaded library fails only the affected call, with a clear message.
///
/// Generated code fully qualifies every type (<c>global::</c>) so exported structs may be named
/// <c>Task</c>, <c>Encoding</c>, <c>RustLibrary</c>, ... without breaking the build.
/// </summary>
[Generator]
public sealed class BindingGenerator : IIncrementalGenerator
{
    private const string Rt = "global::Taskferry.Runtime.";
    private const string Callback = "delegate* unmanaged[Cdecl]<nint, void*, void>";
    /// <summary>Holds the function pointers; deliberately not a name a Rust struct would have.</summary>
    private const string Native = "__TaskferryNative";
    private const int ManifestVersion = 2;

    internal static readonly DiagnosticDescriptor InvalidManifest = new(
        "TFY001", "Invalid taskferry manifest", "Could not generate bindings from '{0}': {1}",
        "Taskferry", DiagnosticSeverity.Error, isEnabledByDefault: true);

    internal static readonly DiagnosticDescriptor MemberClash = new(
        "TFY002", "Rust method name not usable in C#",
        "Rust method '{0}' maps to the C# member '{1}', which {2}; rename it in Rust",
        "Taskferry", DiagnosticSeverity.Error, isEnabledByDefault: true);

    internal static readonly DiagnosticDescriptor OrphanImpl = new(
        "TFY003", "#[dotnet_export] impl without exported struct",
        "#[dotnet_export] impl block for '{0}' in crate '{1}' has no #[dotnet_export] struct, so its methods are not bound; add #[dotnet_export] to the struct",
        "Taskferry", DiagnosticSeverity.Warning, isEnabledByDefault: true);

    internal static readonly DiagnosticDescriptor NoMatchingLibrary = new(
        "TFY004", "No exports for TaskferryLibrary",
        "The manifest has no exports for TaskferryLibrary '{0}' (it has: {1}); fix TaskferryLibrary or the #[dotnet_export(library = ..)] attribute",
        "Taskferry", DiagnosticSeverity.Warning, isEnabledByDefault: true);

    /// <summary>
    /// Members of <c>SafeHandle</c> / <c>object</c>: a Rust method mapping to one would hide it
    /// (<c>Dispose</c> would call Rust and never release the handle) or fail to compile.
    /// </summary>
    private static readonly HashSet<string> Reserved = new(StringComparer.Ordinal)
    {
        "Close", "Dispose", "DangerousAddRef", "DangerousGetHandle", "DangerousRelease", "IsClosed",
        "IsInvalid", "ReleaseHandle", "SetHandle", "SetHandleAsInvalid",
        "Equals", "GetHashCode", "GetType", "ToString", "Finalize", "MemberwiseClone", "ReferenceEquals",
    };

    public void Initialize(IncrementalGeneratorInitializationContext context)
    {
        var manifests = context.AdditionalTextsProvider
            .Where(static file => file.Path.EndsWith("taskferry-bindings.json", StringComparison.Ordinal))
            .Select(static (file, ct) => (file.Path, Text: file.GetText(ct)?.ToString() ?? ""));
        // build_property.TaskferryLibrary: see CompilerVisibleProperty in Taskferry.Generator.targets.
        var libraries = context.AnalyzerConfigOptionsProvider.Select(static (o, _) =>
            o.GlobalOptions.TryGetValue("build_property.TaskferryLibrary", out var v) ? v : "");

        context.RegisterSourceOutput(manifests.Combine(libraries), static (spc, input) =>
        {
            var ((path, text), library) = input;
            try
            {
                Generate(spc, path, text, library);
            }
            catch (ManifestException e)
            {
                spc.ReportDiagnostic(Diagnostic.Create(InvalidManifest, e.Location(path, text), path, e.Message));
            }
            catch (Exception e) when (e is InvalidCastException or KeyNotFoundException or NullReferenceException)
            {
                spc.ReportDiagnostic(Diagnostic.Create(InvalidManifest, FileLocation(path, text, 0), path,
                    $"unexpected manifest shape ({e.Message}); rebuild the Rust crate with a matching taskferry-macros"));
            }
        });
    }

    private static Location FileLocation(string path, string text, int offset)
    {
        offset = Math.Max(0, Math.Min(offset, text.Length));
        var position = SourceText.From(text).Lines.GetLinePosition(offset);
        return Location.Create(path, new TextSpan(offset, 0), new LinePositionSpan(position, position));
    }

    private sealed class ManifestException : Exception
    {
        private readonly int _offset;

        public ManifestException(string message, int offset = 0) : base(message) => _offset = offset;

        public Location Location(string path, string text) => FileLocation(path, text, _offset);
    }

    private static List<Dictionary<string, object?>> Objects(object? list) =>
        ((List<object?>)list!).Cast<Dictionary<string, object?>>().ToList();

    private static string Str(Dictionary<string, object?> o, string key) =>
        o.TryGetValue(key, out var v) && v is string s ? s : throw new ManifestException($"missing string field '{key}'");

    private static bool Flag(Dictionary<string, object?> o, string key) => o.TryGetValue(key, out var v) && v is true;

    private static void Generate(SourceProductionContext spc, string path, string json, string libraryProperty)
    {
        if (Json.Parse(json) is not Dictionary<string, object?> root)
            throw new ManifestException("expected a JSON object");
        int version = root.TryGetValue("version", out var v) && v is double d ? (int)d : 0;
        if (version != ManifestVersion)
            throw new ManifestException(
                $"manifest version {version} is not supported (expected {ManifestVersion}); rebuild the Rust crate with the taskferry-macros version matching Taskferry.Generator");
        var entries = Objects(root["entries"]);
        var location = FileLocation(path, json, 0);

        var wanted = libraryProperty.Split(';').Select(s => s.Trim()).Where(s => s.Length > 0).ToList();
        // An rlib-only crate's exports live in whatever cdylib links it (`pub use core::*`), so with a
        // single TaskferryLibrary they bind to it unless #[dotnet_export(library = ..)] says otherwise.
        string LibraryOf(Dictionary<string, object?> s) =>
            !Flag(s, "library_attr") && !Flag(s, "cdylib") && wanted.Count == 1 ? wanted[0] : Str(s, "library");

        var structs = entries.Where(e => Str(e, "kind") == "struct").ToList();
        var impls = entries.Where(e => Str(e, "kind") == "impl").ToList();
        var structKeys = new HashSet<(string, string)>(structs.Select(s => (Str(s, "crate"), Str(s, "name"))));
        foreach (var orphan in impls.Where(i => !structKeys.Contains((Str(i, "crate"), Str(i, "struct")))))
        {
            spc.ReportDiagnostic(Diagnostic.Create(OrphanImpl, location, Str(orphan, "struct"), Str(orphan, "crate")));
        }
        // Inherent impls must live in the struct's crate, so (crate, struct) identifies them.
        var methodsOf = impls
            .GroupBy(e => (Str(e, "crate"), Str(e, "struct")))
            .ToDictionary(g => g.Key, g => g.SelectMany(e => Objects(e["methods"])).ToList());

        var byLibrary = structs.GroupBy(LibraryOf).ToList();
        if (wanted.Count > 0)
        {
            var kept = byLibrary.Where(g => wanted.Contains(g.Key)).ToList();
            if (kept.Count == 0 && byLibrary.Count > 0)
            {
                spc.ReportDiagnostic(Diagnostic.Create(NoMatchingLibrary, location, libraryProperty,
                    string.Join(", ", byLibrary.Select(g => g.Key))));
            }
            byLibrary = kept;
        }

        foreach (var library in byLibrary)
        {
            string ns = Pascal(library.Key);
            var native = new StringBuilder();
            foreach (var s in library)
            {
                string name = Str(s, "name"), free = Str(s, "free");
                var methods = methodsOf.TryGetValue((Str(s, "crate"), name), out var m) ? m : new List<Dictionary<string, object?>>();

                NativeField(native, free, new[] { "nint" });
                var body = new StringBuilder();
                var members = new HashSet<string> { name }; // CS0542: a member cannot be named like its type
                foreach (var method in methods)
                {
                    string kind = Str(method, "kind"), rust = $"{name}::{Str(method, "name")}";
                    string member = MemberName(Str(method, "name"), kind);
                    string? clash =
                        Reserved.Contains(member) ? "is a SafeHandle/object member it would hide" :
                        member == name ? "is the class name" :
                        !members.Add(member) || (kind == "stream" && !members.Add(member + "Open")) ? "is already taken" :
                        null;
                    if (clash != null)
                    {
                        spc.ReportDiagnostic(Diagnostic.Create(MemberClash, location, rust, member, clash));
                        continue;
                    }
                    EmitMethod(body, native, name, method);
                }

                spc.AddSource($"{ns}.{name}.g.cs", $$"""
                    {{Header}}
                    namespace {{ns}};

                    {{Doc(Str(s, "doc"), "")}}public sealed partial class {{name}} : {{Rt}}RustSafeHandle
                    {
                        private {{name}}(nint handle) : base(handle) { }

                        protected override unsafe bool ReleaseHandle()
                        {
                            try
                            {
                                // SAFETY: runs exactly once, after every AddRef'd call has finished;
                                // in-flight async calls hold their own Arc clone on the Rust side.
                                {{Native}}.{{free}}(handle);
                                return true;
                            }
                            catch (global::System.EntryPointNotFoundException)
                            {
                                // Stale bindings: leak the object rather than crash the finalizer thread.
                                return false;
                            }
                        }
                    {{body}}}

                    """);
            }

            // `NativeMethods.Library` is kept for callers (leak diagnostics), unless a struct took the name.
            string alias = library.Any(s => Str(s, "name") == "NativeMethods") ? "" : $$"""

                /// <summary>The <c>{{library.Key}}</c> native library.</summary>
                internal static class NativeMethods
                {
                    internal static {{Rt}}RustLibrary Library => {{Native}}.Library;
                }

                """;
            spc.AddSource($"{ns}.{Native}.g.cs", $$"""
                {{Header}}
                namespace {{ns}};

                /// <summary>Function pointers into the <c>{{library.Key}}</c> native library, each resolved on first use.</summary>
                internal static unsafe class {{Native}}
                {
                    internal static readonly {{Rt}}RustLibrary Library = {{Rt}}RustLibrary.Load("{{library.Key}}", typeof({{Native}}).Assembly);

                    private static nint Resolve(ref nint slot, string symbol)
                    {
                        nint pointer;
                        try
                        {
                            pointer = Library.GetExport(symbol);
                        }
                        catch (global::System.EntryPointNotFoundException e)
                        {
                            throw new global::System.EntryPointNotFoundException(
                                "taskferry: the native library '{{library.Key}}' has no export '" + symbol + "'. The C# bindings were " +
                                "generated from a bindings manifest that does not match the loaded library (stale library or manifest, " +
                                "or a changed Rust signature). Rebuild the Rust crate (cargo build) and then this project.", e);
                        }
                        // Benign race: every thread stores the same pointer.
                        slot = pointer;
                        return pointer;
                    }

                {{native}}}
                {{alias}}
                """);
        }
    }

    private const string Header = """
        // <auto-generated by Taskferry.Generator />
        #nullable enable
        """;

    private static void NativeField(StringBuilder native, string symbol, IEnumerable<string> parameters)
    {
        string type = $"delegate* unmanaged[Cdecl]<{string.Join(", ", parameters.Concat(new[] { "void" }))}>";
        native.AppendLine($"    private static nint __s_{symbol};");
        native.AppendLine($"    internal static {type} {symbol} => ({type})(__s_{symbol} != 0 ? __s_{symbol} : Resolve(ref __s_{symbol}, \"{symbol}\"));");
    }

    private static void EmitMethod(StringBuilder sb, StringBuilder native, string cls, Dictionary<string, object?> m)
    {
        string name = Str(m, "name"), symbol = Str(m, "symbol"), kind = Str(m, "kind"), ret = Str(m, "ret");
        bool hasSelf = Flag(m, "has_self");
        bool isAsync = kind == "async";
        // Async and stream methods outlive the call, so they cannot take spans.
        bool deferred = kind is "async" or "stream";

        var decls = new List<string>();     // C# parameter declarations
        var pres = new List<string>();      // statements before the call
        var fixeds = new List<string>();    // `fixed` statements wrapping the call
        var args = new List<string>();      // native call arguments
        var nativeParams = new List<string>();
        if (hasSelf)
        {
            args.Add("this.handle"); // `this.`: a parameter named `handle` must not shadow it
            nativeParams.Add("nint");
        }

        foreach (var p in Objects(m["params"]))
        {
            string camel = Camel(Str(p, "name")), n = "@" + camel, local = "__p_" + camel, type = Str(p, "type");
            if (type == "bool")
            {
                decls.Add($"bool {n}");
                args.Add($"(byte)({n} ? 1 : 0)");
                nativeParams.Add("byte");
            }
            else if (type is "str" or "string")
            {
                decls.Add($"string {n}");
                if (type == "str" && isAsync)
                {
                    // Borrowed by the Rust future: native UTF-8 copy owned by the call context.
                    args.Add($"__tfy_ctx.PinUtf8({n})");
                }
                else
                {
                    // Used (or copied by Rust) before the native call returns: stack or pooled buffer.
                    pres.Add($"global::System.Span<byte> {local}_stack = stackalloc byte[{Rt}Utf8Arg.StackBytes({n})];");
                    pres.Add($"using var {local} = new {Rt}Utf8Arg({n}, {local}_stack);");
                    fixeds.Add($"fixed (byte* {local}_ptr = {local}.Bytes)");
                    args.Add($"new {Rt}FfiReadOnlySlice({local}_ptr, {local}.Length)");
                }
                nativeParams.Add($"{Rt}FfiReadOnlySlice");
            }
            else if (Element(type) is { } element)
            {
                if (type.StartsWith("slice<", StringComparison.Ordinal) && isAsync)
                {
                    decls.Add($"global::System.ReadOnlyMemory<{element}> {n}");
                    args.Add($"__tfy_ctx.Pin({n})");
                }
                else
                {
                    decls.Add($"global::System.{(deferred ? "ReadOnlyMemory" : "ReadOnlySpan")}<{element}> {n}");
                    fixeds.Add($"fixed ({element}* {local}_ptr = {n}{(deferred ? ".Span" : "")})");
                    args.Add($"new {Rt}FfiReadOnlySlice({local}_ptr, {n}.Length)");
                }
                nativeParams.Add($"{Rt}FfiReadOnlySlice");
            }
            else
            {
                decls.Add($"{Prim(type)} {n}");
                args.Add(n);
                nativeParams.Add(Prim(type));
            }
        }

        // (C-ABI type, managed type, converter) of the return value.
        (string Native, string Managed, string Conv) r = ret switch
        {
            "unit" => ("byte", "byte", $"{Rt}IdentityConverter<byte>"),
            "bool" => ("byte", "bool", $"{Rt}BoolConverter"),
            "string" => ($"{Rt}FfiOwnedSlice", "string", $"{Rt}StringConverter"),
            "self" => ("nint", cls, ""),
            _ when Element(ret) is { } e => ($"{Rt}FfiOwnedSlice", $"global::System.Buffers.IMemoryOwner<{e}>", $"{Rt}OwnedSliceConverter<{e}>"),
            _ => (Prim(ret), Prim(ret), $"{Rt}IdentityConverter<{Prim(ret)}>"),
        };

        string member = MemberName(name, kind);
        // A Rust parameter may itself be called `cancellation_token`.
        string ct = decls.Any(d => d.EndsWith(" @cancellationToken", StringComparison.Ordinal))
            ? "__tfy_cancellationToken"
            : "cancellationToken";
        const string Token = "global::System.Threading.CancellationToken";
        string mod = hasSelf ? "" : "static ";
        string doc = Doc(Str(m, "doc"), "    ");
        string pre = string.Concat(pres.Select(s => $"        {s}\n"));
        string fix = string.Concat(fixeds.Select(s => $"            {s}\n"));
        // SafeHandle ref-count: the Rust object cannot be freed during the native call.
        string addRef = hasSelf ? "bool __tfy_ref = false;\n        " : "";
        string enter = hasSelf ? "\n            DangerousAddRef(ref __tfy_ref);" : "";
        string release = hasSelf ? "if (__tfy_ref) DangerousRelease();" : "";

        if (isAsync)
        {
            NativeField(native, symbol, nativeParams.Concat(new[] { "nint*", "nint", Callback }));
            const string Vt = "global::System.Threading.Tasks.ValueTask";
            (string task, string canceled) = ret == "unit"
                ? (Vt, $"{Vt}.FromCanceled({ct})")
                : ($"{Vt}<{r.Managed}>", $"{Vt}.FromCanceled<{r.Managed}>({ct})");
            // Rust writes a cancel cell into `__tfy_cell` only when it is offered a slot.
            string callArgs = string.Join(", ", args.Concat(new[] { $"{ct}.CanBeCanceled ? &__tfy_cell : null", "__tfy_ctx.BeginCall()", $"{Rt}RustTaskBridge.Callback" }));
            sb.Append($$"""

                {{doc}}    public {{mod}}unsafe {{task}} {{member}}({{string.Join(", ", decls.Concat(new[] { $"{Token} {ct} = default" }))}})
                    {
                        // Already cancelled: no encoding, no Rust cancel cell, no native call.
                        if ({{ct}}.IsCancellationRequested) return {{canceled}};
                {{pre}}        var __tfy_ctx = {{Rt}}RustTaskContext<{{r.Native}}, {{r.Managed}}, {{r.Conv}}>.Rent({{Native}}.Library, {{ct}});
                        nint __tfy_cell = 0;
                        {{addRef}}try
                        {{{enter}}
                            // Resolved before BeginCall: a missing export must not strand the call.
                            var __tfy_fn = {{Native}}.{{symbol}};
                {{fix}}            __tfy_fn({{callArgs}});
                        }
                        catch
                        {
                            // The native call never started (e.g. disposed handle): no callback will come.
                            __tfy_ctx.Abort();
                            throw;
                        }
                        finally
                        {
                            {{release}}
                        }
                        // The call may already have completed inline; Start only wires up cancellation.
                        return new {{task}}(__tfy_ctx, __tfy_ctx.Start(__tfy_cell));
                    }

                """);
            return;
        }

        string outNative = kind == "stream" ? "nint" : r.Native;
        NativeField(native, symbol, nativeParams.Concat(new[] { $"{Rt}FfiOutcome<{outNative}>*" }));
        string syncCall = $$"""
            {{pre}}        {{Rt}}FfiOutcome<{{outNative}}> __tfy_out = default;
                    {{addRef}}try
                    {{{enter}}
            {{fix}}            {{Native}}.{{symbol}}({{string.Join(", ", args.Concat(new[] { "&__tfy_out" }))}});
                    }
                    finally
                    {
                        {{release}}
                    }
            """;

        if (kind == "stream")
        {
            string argNames = string.Join(", ", decls.Select(d => d.Substring(d.LastIndexOf(' ') + 1)));
            // Primitive items need no conversion: pull them in batches into a native buffer.
            string enumerator = r.Conv == $"{Rt}IdentityConverter<{r.Native}>"
                ? $"{Rt}RustBatchAsyncEnumerator<{r.Native}>"
                : $"{Rt}RustAsyncEnumerator<{r.Native}, {r.Managed}, {r.Conv}>";
            sb.Append($$"""

                {{doc}}    public {{mod}}async global::System.Collections.Generic.IAsyncEnumerable<{{r.Managed}}> {{member}}({{string.Join(", ", decls.Concat(new[] { $"[global::System.Runtime.CompilerServices.EnumeratorCancellation] {Token} {ct} = default" }))}})
                    {
                        {{ct}}.ThrowIfCancellationRequested();
                        await using var __tfy_e = new {{enumerator}}({{Native}}.Library, {{member}}Open({{argNames}}), {{ct}});
                        while (await __tfy_e.MoveNextAsync().ConfigureAwait(false)) yield return __tfy_e.Current;
                    }

                    private {{mod}}unsafe nint {{member}}Open({{string.Join(", ", decls)}})
                    {
                {{syncCall}}
                        return __tfy_out.Unwrap();
                    }

                """);
            return;
        }

        (string returnType, string result) = kind == "ctor"
            ? (cls, $"return new {cls}(__tfy_out.Unwrap());")
            : ret == "unit"
                ? ("void", "__tfy_out.Unwrap();")
                : (r.Managed, $"return {r.Conv}.Convert(__tfy_out.Unwrap());");
        sb.Append($$"""

            {{doc}}    public {{mod}}unsafe {{returnType}} {{member}}({{string.Join(", ", decls)}})
                {
            {{syncCall}}
                    {{result}}
                }

            """);
    }

    /// <summary>C# member name: <c>new</c> -> <c>Create</c>, async methods get an <c>Async</c> suffix.</summary>
    private static string MemberName(string snake, string kind)
    {
        if (kind == "ctor" && snake == "new") return "Create";
        string name = Pascal(snake);
        return kind != "async" || name.EndsWith("Async", StringComparison.Ordinal) ? name : name + "Async";
    }

    /// <summary>C# element type of <c>slice&lt;T&gt;</c> / <c>vec&lt;T&gt;</c>, else null.</summary>
    private static string? Element(string type)
    {
        int open = type.IndexOf('<');
        return open < 0 ? null : Prim(type.Substring(open + 1, type.Length - open - 2));
    }

    private static string Prim(string rust) => rust switch
    {
        "u8" => "byte",
        "i8" => "sbyte",
        "u16" => "ushort",
        "i16" => "short",
        "u32" => "uint",
        "i32" => "int",
        "u64" => "ulong",
        "i64" => "long",
        "usize" => "nuint",
        "isize" => "nint",
        "f32" => "float",
        "f64" => "double",
        _ => throw new ManifestException($"unsupported type '{rust}'"),
    };

    /// <summary><c>snake_case</c> (or <c>kebab-case</c> / <c>dotted.name</c>) to PascalCase.</summary>
    private static string Pascal(string snake)
    {
        string pascal = string.Concat(snake.Split('_', '-', '.').Where(p => p.Length > 0).Select(p => char.ToUpperInvariant(p[0]) + p.Substring(1)));
        if (pascal.Length == 0) throw new ManifestException($"'{snake}' is not a usable name");
        return char.IsDigit(pascal[0]) ? "_" + pascal : pascal;
    }

    private static string Camel(string snake)
    {
        string pascal = Pascal(snake);
        return char.ToLowerInvariant(pascal[0]) + pascal.Substring(1);
    }

    private static string Doc(string doc, string indent)
    {
        if (doc.Length == 0) return "";
        string escaped = doc.Replace("&", "&amp;").Replace("<", "&lt;").Replace(">", "&gt;");
        var lines = new[] { "<summary>" }.Concat(escaped.Split('\n')).Concat(new[] { "</summary>" });
        return string.Concat(lines.Select(l => $"{indent}/// {l}\n"));
    }

    /// <summary>Minimal JSON reader (avoids shipping a JSON dependency with the analyzer).</summary>
    private sealed class Json
    {
        private readonly string _s;
        private int _i;

        private Json(string s) => _s = s;

        public static object? Parse(string s)
        {
            var json = new Json(s);
            object? value = json.Value();
            json.SkipWhitespace();
            if (json._i != s.Length) throw new ManifestException($"unexpected '{s[json._i]}' after the JSON value", json._i);
            return value;
        }

        private char Peek() =>
            _i < _s.Length ? _s[_i] : throw new ManifestException("unexpected end of the file (truncated JSON)", _s.Length);

        private char Next()
        {
            char c = Peek();
            _i++;
            return c;
        }

        private void SkipWhitespace()
        {
            while (_i < _s.Length && char.IsWhiteSpace(_s[_i])) _i++;
        }

        private object? Literal(string word, object? value)
        {
            if (string.CompareOrdinal(_s, _i, word, 0, word.Length) != 0)
                throw new ManifestException($"invalid literal at offset {_i}", _i);
            _i += word.Length;
            return value;
        }

        private object? Value()
        {
            SkipWhitespace();
            switch (Peek())
            {
                case '{':
                {
                    _i++;
                    var map = new Dictionary<string, object?>();
                    SkipWhitespace();
                    if (Peek() == '}') { _i++; return map; }
                    while (true)
                    {
                        SkipWhitespace();
                        string key = String();
                        SkipWhitespace();
                        Expect(':');
                        map[key] = Value();
                        SkipWhitespace();
                        if (Peek() == '}') { _i++; return map; }
                        Expect(',');
                    }
                }
                case '[':
                {
                    _i++;
                    var list = new List<object?>();
                    SkipWhitespace();
                    if (Peek() == ']') { _i++; return list; }
                    while (true)
                    {
                        list.Add(Value());
                        SkipWhitespace();
                        if (Peek() == ']') { _i++; return list; }
                        Expect(',');
                    }
                }
                case '"': return String();
                case 't': return Literal("true", true);
                case 'f': return Literal("false", false);
                case 'n': return Literal("null", null);
                default:
                {
                    int start = _i;
                    while (_i < _s.Length && "+-.eE0123456789".IndexOf(_s[_i]) >= 0) _i++;
                    if (_i == start || !double.TryParse(_s.Substring(start, _i - start), NumberStyles.Float, CultureInfo.InvariantCulture, out double number))
                        throw new ManifestException($"unexpected '{_s[start]}' at offset {start}", start);
                    return number;
                }
            }
        }

        private void Expect(char c)
        {
            int at = _i;
            if (Next() != c) throw new ManifestException($"expected '{c}' at offset {at}", at);
        }

        private string String()
        {
            Expect('"');
            var sb = new StringBuilder();
            while (Peek() != '"')
            {
                char c = Next();
                if (c != '\\') { sb.Append(c); continue; }
                c = Next();
                switch (c)
                {
                    case 'n': sb.Append('\n'); break;
                    case 't': sb.Append('\t'); break;
                    case 'r': sb.Append('\r'); break;
                    case 'u':
                        if (_i + 4 > _s.Length || !int.TryParse(_s.Substring(_i, 4), NumberStyles.HexNumber, CultureInfo.InvariantCulture, out int code))
                            throw new ManifestException($"invalid \\u escape at offset {_i}", _i);
                        sb.Append((char)code);
                        _i += 4;
                        break;
                    default: sb.Append(c); break;
                }
            }
            _i++;
            return sb.ToString();
        }
    }
}
