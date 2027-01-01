using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using System.Text;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.Text;

namespace Taskferry.Generator;

/// <summary>
/// Reads <c>taskferry-bindings.json</c> (emitted by <c>#[dotnet_export]</c>, passed as
/// AdditionalFiles) and generates one partial SafeHandle class per exported Rust struct, a
/// sequential struct per <c>#[repr(C)]</c> record, an enum per Rust enum, and a static class
/// per group of free functions.
///
/// Namespaces: <c>#[dotnet_export(namespace = ..)]</c>, else the MSBuild property
/// <c>TaskferryNamespace</c>, else the PascalCase library name. A type named like a segment of
/// its namespace (crate <c>tokenizer</c>, struct <c>Tokenizer</c>) is reported as TFY005, since
/// <c>Tokenizer.Create()</c> would bind to the namespace.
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
    /// <summary>On synchronous shims: the outcome and <c>stackalloc</c> UTF-8 buffers are written before they are read,
    /// so zeroing them (up to about 650 B per call) is wasted work.</summary>
    private const string SkipLocalsInit = "[global::System.Runtime.CompilerServices.SkipLocalsInit]";
    private const string Callback = "delegate* unmanaged[Cdecl]<nint, void*, void>";
    private const string FuncCall = "delegate* unmanaged[Cdecl]<nint, void*, void*, global::Taskferry.Runtime.FfiStringSink*, byte>";
    /// <summary>Rust's <c>complete(ctx, write, source)</c> for an <c>AsyncFunc</c> call.</summary>
    private const string AsyncComplete = "delegate* unmanaged[Cdecl]<nint, delegate* unmanaged[Cdecl]<nint, void*, global::Taskferry.Runtime.FfiStringSink*, byte>, nint, void>";
    /// <summary>An <c>AsyncFunc</c> trampoline: <c>start(state, args, ctx, complete, token)</c>.</summary>
    private const string AsyncStart = "delegate* unmanaged[Cdecl]<nint, void*, nint, " + AsyncComplete + ", global::Taskferry.Runtime.FfiCancelToken*, void>";
    /// <summary>Holds the function pointers; deliberately not a name a Rust struct would have.</summary>
    private const string Native = "__TaskferryNative";
    private const int ManifestVersion = 6;

    internal static readonly DiagnosticDescriptor InvalidManifest = new(
        "TFY001", "Invalid taskferry manifest", "Could not generate bindings from '{0}': {1}",
        "Taskferry", DiagnosticSeverity.Error, isEnabledByDefault: true);

    internal static readonly DiagnosticDescriptor MemberClash = new(
        "TFY002", "Rust method name not usable in C#",
        "Rust method '{0}' maps to the C# member '{1}', which {2}; rename it in Rust",
        "Taskferry", DiagnosticSeverity.Error, isEnabledByDefault: true);

    internal static readonly DiagnosticDescriptor OrphanImpl = new(
        "TFY003", "#[dotnet_export] impl without exported struct",
        "#[dotnet_export] impl block for '{0}' in crate '{1}' has no exported object, so its methods are not bound; the struct needs #[dotnet_export] without #[repr(C)] or 'data'",
        "Taskferry", DiagnosticSeverity.Warning, isEnabledByDefault: true);

    internal static readonly DiagnosticDescriptor NoMatchingLibrary = new(
        "TFY004", "No exports for TaskferryLibrary",
        "The manifest has no exports for TaskferryLibrary '{0}' (it has: {1}); fix TaskferryLibrary or the #[dotnet_export(library = ..)] attribute",
        "Taskferry", DiagnosticSeverity.Warning, isEnabledByDefault: true);

    internal static readonly DiagnosticDescriptor NamespaceClash = new(
        "TFY005", "Generated type named like its namespace",
        "The generated type '{0}' has the same name as a segment of its namespace '{1}', so code outside the namespace that writes '{0}.Member' binds to the namespace instead of the type; set the MSBuild property TaskferryNamespace or #[dotnet_export(namespace = \"..\")] to a different namespace",
        "Taskferry", DiagnosticSeverity.Warning, isEnabledByDefault: true);

    internal static readonly DiagnosticDescriptor UnknownType = new(
        "TFY006", "Type without bindings",
        "'{0}' uses the type '{1}', which is not a #[dotnet_export] record, enum or struct of the same native library, so it is not bound",
        "Taskferry", DiagnosticSeverity.Error, isEnabledByDefault: true);

    internal static readonly DiagnosticDescriptor DuplicateType = new(
        "TFY007", "Duplicate generated type",
        "'{0}' maps to the C# type '{1}', which is already generated; rename it in Rust or move it with #[dotnet_export(namespace = \"..\")]",
        "Taskferry", DiagnosticSeverity.Error, isEnabledByDefault: true);

    internal static readonly DiagnosticDescriptor UnsupportedTypeUse = new(
        "TFY008", "Exported type used where it is not supported",
        "'{0}' is not bound: {1}",
        "Taskferry", DiagnosticSeverity.Error, isEnabledByDefault: true);

    internal static readonly DiagnosticDescriptor AmbiguousType = new(
        "TFY009", "Exported type name used twice in one library",
        "The native library '{0}' exports more than one type named '{1}' ({2}); the manifest names types by their bare Rust name, so none of them is bound; rename all but one in Rust",
        "Taskferry", DiagnosticSeverity.Error, isEnabledByDefault: true);

    internal static readonly DiagnosticDescriptor LanguageVersionTooLow = new(
        "TFY010", "C# language version too low for the generated bindings",
        "The taskferry bindings need C# 11 or later, but this project compiles with C# {0}, so no bindings are generated; remove <LangVersion> from the project (.NET 8 and later default to C# 12 or later) or set it to 11 or higher",
        "Taskferry", DiagnosticSeverity.Error, isEnabledByDefault: true);

    /// <summary>Kind of a <see cref="NamedType"/> whose bare name several exports share (TFY009): never bound.</summary>
    private const string Ambiguous = "ambiguous";

    /// <summary>A manifest type name that is neither a primitive nor a record / enum of the library.</summary>
    private sealed class UnknownTypeException(string type) : Exception(type)
    {
        public string Type { get; } = type;
    }

    /// <summary>An exported object (opaque struct) where only records / enums / primitives work.</summary>
    private sealed class UnsupportedTypeException(string reason) : Exception(reason);

    /// <summary>Members of <c>object</c>: a generated member with one of these names would hide it.</summary>
    private static readonly HashSet<string> ObjectMembers = new(StringComparer.Ordinal)
    {
        "Equals", "GetHashCode", "GetType", "ToString", "Finalize", "MemberwiseClone", "ReferenceEquals",
    };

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
        // build_property.TaskferryVisibility: "internal" keeps the generated types out of a library's public API.
        // build_property.TaskferryNamespace: default C# namespace (else the PascalCase library name).
        var properties = context.AnalyzerConfigOptionsProvider.Select(static (o, _) => (
            Library: o.GlobalOptions.TryGetValue("build_property.TaskferryLibrary", out var l) ? l : "",
            Namespace: o.GlobalOptions.TryGetValue("build_property.TaskferryNamespace", out var n) ? n : "",
            Visibility: o.GlobalOptions.TryGetValue("build_property.TaskferryVisibility", out var v) ? v : ""));

        // The bindings use C# 11 features (static abstract interface members among them): with an older language
        // version they would be a wall of CS8936 / CS8706 errors in generated files.
        var language = context.ParseOptionsProvider.Select(static (o, _) => (o as CSharpParseOptions)?.LanguageVersion);

        context.RegisterSourceOutput(manifests.Combine(properties).Combine(language), static (spc, all) =>
        {
            var (input, languageVersion) = all;
            var ((path, text), (library, ns, visibility)) = input;
            if (languageVersion < LanguageVersion.CSharp11)
            {
                spc.ReportDiagnostic(Diagnostic.Create(LanguageVersionTooLow, Location.None, languageVersion.Value.ToDisplayString()));
                return;
            }
            try
            {
                Generate(spc, path, text, library, ns, visibility);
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

    /// <summary>A record, enum or exported object (<c>struct</c>) the bindings can name in signatures.</summary>
    private sealed class NamedType(string kind, string fullName)
    {
        public string Kind { get; } = kind;
        public string FullName { get; } = fullName;
    }

    private static readonly string[] BoundKinds = { "struct", "record", "enum", "data", "function" };

    private static string Opt(Dictionary<string, object?> o, string key) => o.TryGetValue(key, out var v) && v is string s ? s : "";

    private static void Generate(SourceProductionContext spc, string path, string json, string libraryProperty, string namespaceProperty, string visibilityProperty)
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
        string? nsProperty = namespaceProperty.Trim().Length > 0 ? namespaceProperty.Trim() : null;
        if (nsProperty != null && !nsProperty.Split('.').All(IsIdentifier))
            throw new ManifestException($"TaskferryNamespace '{nsProperty}' is not a C# namespace");
        string access = visibilityProperty.Trim() switch
        {
            "" or "public" => "public",
            "internal" => "internal",
            var other => throw new ManifestException($"TaskferryVisibility '{other}' is neither 'public' nor 'internal'"),
        };
        // An rlib-only crate's exports live in whatever cdylib links it (`pub use core::*`), so with a
        // single TaskferryLibrary they bind to it unless #[dotnet_export(library = ..)] says otherwise.
        string LibraryOf(Dictionary<string, object?> s) =>
            !Flag(s, "library_attr") && !Flag(s, "cdylib") && wanted.Count == 1 ? wanted[0] : Str(s, "library");

        var bound = entries.Where(e => BoundKinds.Contains(Str(e, "kind"))).ToList();
        var structs = bound.Where(e => Str(e, "kind") == "struct").ToList();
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

        var byLibrary = bound.GroupBy(LibraryOf).ToList();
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

        // `NativeMethods.Library` is kept for callers (leak diagnostics) once per namespace.
        var nativeMethodsIn = new HashSet<string>(StringComparer.Ordinal);
        foreach (var library in byLibrary)
        {
            string defaultNs = nsProperty ?? Pascal(library.Key);
            string NamespaceOf(Dictionary<string, object?> e) => Opt(e, "namespace") is { Length: > 0 } ns ? ns : defaultNs;
            // One native class per library, in the global namespace so types of any namespace reach it.
            string nativeClass = Native + "_" + Pascal(library.Key);
            string header = $"{Header}\nusing {Native} = global::{nativeClass};";

            // Signatures name types by bare Rust name, so a name exported twice (any crate or
            // namespace) cannot be resolved: report it and bind none of them (TFY009).
            var types = new Dictionary<string, NamedType>(StringComparer.Ordinal);
            foreach (var g in library.Where(e => Str(e, "kind") is "record" or "enum" or "struct" or "data").GroupBy(e => Str(e, "name")))
            {
                var e = g.First();
                if (g.Skip(1).Any())
                {
                    spc.ReportDiagnostic(Diagnostic.Create(AmbiguousType, location, library.Key, g.Key,
                        string.Join(", ", g.Select(x => $"{Str(x, "kind")} in crate '{Str(x, "crate")}', namespace '{NamespaceOf(x)}'"))));
                    types[g.Key] = new NamedType(Ambiguous, "");
                }
                else
                {
                    types[g.Key] = new NamedType(Str(e, "kind"), $"global::{NamespaceOf(e)}.{g.Key}");
                }
            }
            bool Bound(Dictionary<string, object?> e) => types[Str(e, "name")].Kind != Ambiguous;

            var emitted = new HashSet<string>(StringComparer.Ordinal); // "Ns.Type"
            bool Claim(string ns, string name, string rust)
            {
                if (emitted.Add($"{ns}.{name}"))
                {
                    if (ns.Split('.').Contains(name))
                        spc.ReportDiagnostic(Diagnostic.Create(NamespaceClash, location, name, ns));
                    return true;
                }
                spc.ReportDiagnostic(Diagnostic.Create(DuplicateType, location, rust, $"{ns}.{name}"));
                return false;
            }

            var native = new StringBuilder();
            var layoutChecks = new StringBuilder();
            void SchemaCheck(Dictionary<string, object?> type, string ns) =>
                layoutChecks.Append($"        {Rt}RustData.Check(library, \"{Str(type, "check")}\", \"{ns}.{Str(type, "name")}\");\n");
            // Callback trampolines already emitted into the native class, by shape.
            var callbackShapes = new HashSet<string>(StringComparer.Ordinal);
            foreach (var s in structs.Where(library.Contains).Where(Bound))
            {
                string name = Str(s, "name"), free = Str(s, "free"), ns = NamespaceOf(s);
                if (!Claim(ns, name, name)) continue;
                var methods = methodsOf.TryGetValue((Str(s, "crate"), name), out var m) ? m : new List<Dictionary<string, object?>>();

                NativeField(native, free, new[] { "nint" });
                var body = new StringBuilder();
                EmitMembers(spc, location, body, native, name, methods, types, Reserved, callbackShapes);

                AddSource(spc, $"{ns}.{name}.g.cs", $$"""
                    {{header}}
                    namespace {{ns}};

                    {{Doc(Str(s, "doc"), "")}}{{access}} sealed partial class {{name}} : {{Rt}}RustSafeHandle
                    {
                        private {{name}}(nint handle) : base(handle) { }

                        /// <summary>Wraps a handle Rust returned (a new strong reference, owned by the wrapper).</summary>
                        internal readonly struct __TaskferryConverter : {{Rt}}IFfiConverter<nint, global::{{ns}}.{{name}}>
                        {
                            public static global::{{ns}}.{{name}} Convert(nint handle) => new(handle);
                        }

                        /// <summary>Wraps an optional handle Rust returned.</summary>
                        internal readonly struct __TaskferryOptionConverter : {{Rt}}IFfiConverter<{{Rt}}FfiOption<nint>, global::{{ns}}.{{name}}?>
                        {
                            public static global::{{ns}}.{{name}}? Convert({{Rt}}FfiOption<nint> value) => value.HasValue != 0 ? new(value.Value) : null;
                        }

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

            foreach (var r in library.Where(e => Str(e, "kind") == "record").Where(Bound))
            {
                string name = Str(r, "name"), ns = NamespaceOf(r);
                if (!Claim(ns, name, name)) continue;
                if (EmitRecord(spc, location, r, ns, access, types) is { } source)
                {
                    AddSource(spc, $"{ns}.{name}.g.cs", $"{Header}\n{source}");
                    // First: the layout check reads as many entries as the C# struct has fields.
                    SchemaCheck(r, ns);
                    layoutChecks.Append($"        {Rt}RecordLayout.Check(library, \"{Str(r, "layout")}\", \"{ns}.{name}\", global::{ns}.{name}.__TaskferryLayout());\n");
                }
            }

            foreach (var data in library.Where(e => Str(e, "kind") == "data").Where(Bound))
            {
                string name = Str(data, "name"), ns = NamespaceOf(data);
                if (!Claim(ns, name, name)) continue;
                if (EmitData(spc, location, data, ns, access, types) is { } source)
                {
                    AddSource(spc, $"{ns}.{name}.g.cs", $"{Header}\n{source}");
                    SchemaCheck(data, ns);
                }
            }

            foreach (var e in library.Where(e => Str(e, "kind") == "enum").Where(Bound))
            {
                string name = Str(e, "name"), ns = NamespaceOf(e);
                if (!Claim(ns, name, name)) continue;
                AddSource(spc, $"{ns}.{name}.g.cs", $"{Header}\n{EmitEnum(e, ns, access)}");
                SchemaCheck(e, ns);
            }

            // Free functions: one static class per (namespace, class).
            var functions = library.Where(e => Str(e, "kind") == "function")
                .GroupBy(e => (Ns: NamespaceOf(e), Class: Opt(e, "class") is { Length: > 0 } c ? c : Pascal(library.Key) + "Functions"));
            foreach (var group in functions)
            {
                var (ns, cls) = group.Key;
                if (!Claim(ns, cls, $"free functions of class {cls}")) continue;
                var body = new StringBuilder();
                // Static classes cannot hide object members, but the names would still be confusing.
                EmitMembers(spc, location, body, native, cls, group.Select(f => (Dictionary<string, object?>)f["method"]!).ToList(), types, ObjectMembers, callbackShapes);
                AddSource(spc, $"{ns}.{cls}.g.cs", $$"""
                    {{header}}
                    namespace {{ns}};

                    /// <summary>Free functions exported by the <c>{{library.Key}}</c> native library.</summary>
                    {{access}} static partial class {{cls}}
                    {{{body}}}

                    """);
            }

            string alias = "";
            if (nativeMethodsIn.Add(defaultNs) && !emitted.Contains($"{defaultNs}.NativeMethods"))
            {
                alias = $$"""

                    namespace {{defaultNs}}
                    {
                        /// <summary>The <c>{{library.Key}}</c> native library.</summary>
                        internal static class NativeMethods
                        {
                            internal static {{Rt}}RustLibrary Library => global::{{nativeClass}}.Library;
                        }
                    }

                    """;
            }
            AddSource(spc, $"{nativeClass}.g.cs", $$"""
                {{header}}

                /// <summary>Function pointers into the <c>{{library.Key}}</c> native library, each resolved on first use.</summary>
                internal static unsafe class {{nativeClass}}
                {
                    internal static readonly {{Rt}}RustLibrary Library = Load();

                    private static {{Rt}}RustLibrary Load()
                    {
                        var library = {{Rt}}RustLibrary.Load("{{library.Key}}", typeof({{Native}}).Assembly);
                        // Record mirrors must match the Rust layout exactly, or every call passing one corrupts memory.
                        // The schema checks come first and also catch a changed field type or enum value of the same size.
                {{layoutChecks}}        return library;
                    }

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

    /// <summary>Emits the methods of one class, reporting (and skipping) unusable ones.</summary>
    private static void EmitMembers(SourceProductionContext spc, Location location, StringBuilder body, StringBuilder native,
        string cls, List<Dictionary<string, object?>> methods, Dictionary<string, NamedType> types, HashSet<string> reserved,
        HashSet<string> callbackShapes)
    {
        var members = new HashSet<string> { cls }; // CS0542: a member cannot be named like its type
        foreach (var method in methods)
        {
            string kind = Str(method, "kind"), rust = $"{cls}::{Str(method, "name")}";
            string member = MemberName(Str(method, "name"), kind, Str(method, "ret") == cls && !Flag(method, "has_self"));
            string? clash =
                reserved.Contains(member) ? "is a SafeHandle/object member it would hide" :
                member == cls ? "is the class name" :
                !members.Add(member) || (kind == "stream" && !members.Add(member + "Open")) ? "is already taken" :
                null;
            if (clash != null)
            {
                spc.ReportDiagnostic(Diagnostic.Create(MemberClash, location, rust, member, clash));
                continue;
            }
            // Emitted into scratch buffers first, so an unknown type drops the whole method.
            var sb = new StringBuilder();
            var nat = new StringBuilder();
            var shapes = new Dictionary<string, string>(StringComparer.Ordinal);
            try
            {
                EmitMethod(sb, nat, cls, method, types, shapes);
            }
            catch (UnknownTypeException e)
            {
                if (!IsAmbiguous(e.Type, types)) spc.ReportDiagnostic(Diagnostic.Create(UnknownType, location, rust, e.Type));
                continue;
            }
            catch (UnsupportedTypeException e)
            {
                spc.ReportDiagnostic(Diagnostic.Create(UnsupportedTypeUse, location, rust, e.Message));
                continue;
            }
            body.Append(sb);
            native.Append(nat);
            foreach (var shape in shapes.Where(s => callbackShapes.Add(s.Key))) native.Append(shape.Value);
        }
    }

    private static bool IsIdentifier(string s) =>
        s.Length > 0 && (char.IsLetter(s[0]) || s[0] == '_') && s.All(c => char.IsLetterOrDigit(c) || c == '_');

    /// <summary>A <c>#[repr(C)]</c> record: a sequential struct with the same fields, plus its layout table.</summary>
    private static string? EmitRecord(SourceProductionContext spc, Location location, Dictionary<string, object?> r, string ns, string access, Dictionary<string, NamedType> types)
    {
        string name = Str(r, "name");
        var fields = Objects(r["fields"]);
        var props = new HashSet<string> { name };
        var sb = new StringBuilder();
        var ctorParams = new List<string>();
        var ctorBody = new StringBuilder();
        var properties = new StringBuilder();
        var offsets = new List<string> { $"(nuint)sizeof({name})" };
        var equals = new List<string>();
        var hash = new StringBuilder();
        var show = new List<string>();
        var dataWrite = new StringBuilder();
        var dataRead = new List<string>();
        foreach (var f in fields)
        {
            string rust = Str(f, "name"), field = "_" + Camel(rust), prop = Pascal(rust), param = "@" + Camel(rust);
            if (ObjectMembers.Contains(prop) || !props.Add(prop))
            {
                spc.ReportDiagnostic(Diagnostic.Create(MemberClash, location, $"{name}.{rust}", prop,
                    prop == name ? "is the struct name" : ObjectMembers.Contains(prop) ? "is an object member it would hide" : "is already taken"));
                return null;
            }
            // A `bool` field is a `byte` (0 / 1) behind a `bool` property: the managed layout of a
            // `bool` field is not guaranteed sequential, and Rust rejects any other byte value.
            bool isBool = Str(f, "type") == "bool";
            string type;
            try
            {
                type = isBool ? "bool" : ValueType(Str(f, "type"), types);
            }
            catch (UnknownTypeException e)
            {
                if (!IsAmbiguous(e.Type, types)) spc.ReportDiagnostic(Diagnostic.Create(UnknownType, location, $"{name}.{rust}", e.Type));
                return null;
            }
            catch (UnsupportedTypeException e)
            {
                spc.ReportDiagnostic(Diagnostic.Create(UnsupportedTypeUse, location, $"{name}.{rust}", e.Message));
                return null;
            }
            string codec = ResolveDataType(Str(f, "type"), types).Codec;
            dataWrite.Append($"            {codec}.Write(ref writer, value.{prop});\n");
            dataRead.Add($"{codec}.Read(ref reader)");
            string storage = isBool ? "byte" : type;
            string store(string v) => isBool ? $"{v} ? (byte)1 : (byte)0" : v;
            sb.Append($"    private {storage} {field};\n");
            ctorParams.Add($"{type} {param}");
            ctorBody.Append($"        {field} = {store(param)};\n");
            string get = isBool ? $"{field} != 0" : field;
            properties.Append($"\n{Doc(Str(f, "doc"), "    ")}    public {type} {prop} {{ readonly get => {get}; set => {field} = {store("value")}; }}\n");
            offsets.Add($"(nuint)((byte*)&value.{field} - start)");
            equals.Add($"{field}.Equals(other.{field})");
            hash.Append($"        hash.Add({field});\n");
            show.Add($"{prop} = {{{(isBool ? prop : field)}}}");
        }
        string self = $"global::{ns}.{name}";
        // `$"Point {{ X = {_x}, Y = {_y} }}"`, like a C# record's ToString.
        string toString = "$\"" + name + " {{ " + string.Join(", ", show) + " }}\"";
        return $$"""
            namespace {{ns}};

            {{Doc(Str(r, "doc"), "")}}[global::System.Runtime.InteropServices.StructLayout(global::System.Runtime.InteropServices.LayoutKind.Sequential)]
            {{access}} partial struct {{name}} : global::System.IEquatable<{{self}}>
            {
            {{sb}}
                public {{name}}({{string.Join(", ", ctorParams)}})
                {
            {{ctorBody}}    }
            {{properties}}
                public readonly bool Equals({{self}} other) => {{string.Join(" && ", equals)}};

                public override readonly bool Equals(object? obj) => obj is {{self}} other && Equals(other);

                public override readonly int GetHashCode()
                {
                    var hash = new global::System.HashCode();
            {{hash}}        return hash.ToHashCode();
                }

                public override readonly string ToString() => {{toString}};

                public static bool operator ==({{self}} left, {{self}} right) => left.Equals(right);

                public static bool operator !=({{self}} left, {{self}} right) => !left.Equals(right);

                /// <summary><c>[sizeof, field offsets..]</c>, checked against the Rust struct when the library loads.</summary>
                internal static unsafe nuint[] __TaskferryLayout()
                {
                    {{name}} value = default;
                    byte* start = (byte*)&value;
                    return new nuint[] { {{string.Join(", ", offsets)}} };
                }

            {{EmitCodec(self, dataWrite, $"new({string.Join(", ", dataRead)})", isData: false)}}            }

            """;
    }

    /// <summary>Members of a C# record class that a property would clash with.</summary>
    private static readonly HashSet<string> RecordMembers = new(ObjectMembers, StringComparer.Ordinal)
    {
        "Clone", "EqualityContract", "PrintMembers",
    };

    /// <summary>A <c>#[dotnet_export(data)]</c> struct: a C# record class, and the codec that copies its fields.</summary>
    private static string? EmitData(SourceProductionContext spc, Location location, Dictionary<string, object?> d, string ns, string access, Dictionary<string, NamedType> types)
    {
        string name = Str(d, "name"), self = $"global::{ns}.{name}";
        var props = new HashSet<string> { name };
        var properties = new List<string>();
        var write = new StringBuilder();
        var read = new List<string>();
        foreach (var f in Objects(d["fields"]))
        {
            string rust = Str(f, "name"), prop = Pascal(rust);
            if (RecordMembers.Contains(prop) || !props.Add(prop))
            {
                spc.ReportDiagnostic(Diagnostic.Create(MemberClash, location, $"{name}.{rust}", prop,
                    prop == name ? "is the struct name" : RecordMembers.Contains(prop) ? "is a member of every C# record" : "is already taken"));
                return null;
            }
            DataType type;
            try
            {
                type = ResolveDataType(Str(f, "type"), types);
            }
            catch (UnknownTypeException e)
            {
                if (!IsAmbiguous(e.Type, types)) spc.ReportDiagnostic(Diagnostic.Create(UnknownType, location, $"{name}.{rust}", e.Type));
                return null;
            }
            catch (UnsupportedTypeException e)
            {
                spc.ReportDiagnostic(Diagnostic.Create(UnsupportedTypeUse, location, $"{name}.{rust}", e.Message));
                return null;
            }
            // An `Option` field may be left out; every other field has to be set.
            properties.Add($"{Doc(Str(f, "doc"), "    ")}    public {(type.IsOption ? "" : "required ")}{type.Managed} {prop} {{ get; init; }}\n");
            string value = $"value.{prop}";
            if (type.IsReference && !type.IsOption) value += $" ?? throw new global::System.ArgumentException(\"{name}.{prop} is null\")";
            write.Append($"            {type.Codec}.Write(ref writer, {value});\n");
            read.Add($"{prop} = {type.Codec}.Read(ref reader)");
        }
        return $$"""
            namespace {{ns}};

            {{Doc(Str(d, "doc"), "")}}{{access}} sealed partial record {{name}}
            {
            {{string.Join("\n", properties)}}
            {{EmitCodec(self, write, $"new {self} {{ {string.Join(", ", read)} }}", isData: true)}}            }

            """;
    }

    /// <summary>
    /// The nested codec of a data struct or record. <paramref name="read"/> constructs the value; C# evaluates its
    /// arguments or initializers left to right, i.e. in declaration order. Only data structs can contain themselves, so only
    /// they count towards the nesting limit; the macro applies the same rule (<c>data_impl</c> in codegen_rust.rs).
    /// </summary>
    private static string EmitCodec(string self, StringBuilder write, string read, bool isData)
    {
        string check = isData ? "            global::System.ArgumentNullException.ThrowIfNull(value);\n" : "";
        string enter(string buffer) => isData ? $"            {buffer}.Enter();\n" : "";
        string leave(string buffer) => isData ? $"            {buffer}.Leave();\n" : "";
        return $$"""
                /// <summary>Copies the fields to and from Rust inside a <c>#[dotnet_export(data)]</c> struct.</summary>
                internal readonly struct __TaskferryData : {{Rt}}IRustData<{{self}}>
                {
                    public static void Write(ref {{Rt}}RustDataWriter writer, {{self}} value)
                    {
            {{check}}{{enter("writer")}}{{write}}{{leave("writer")}}        }

                    public static {{self}} Read(ref {{Rt}}RustDataReader reader)
                    {
            {{enter("reader")}}            {{self}} value = {{read}};
            {{leave("reader")}}            return value;
                    }
                }

            """;
    }

    /// <summary>How a type inside a data struct appears in C#, and the codec that copies it.</summary>
    private readonly struct DataType(string managed, string codec, bool isReference, bool isOption = false)
    {
        public string Managed { get; } = managed;
        public string Codec { get; } = codec;
        public bool IsReference { get; } = isReference;
        public bool IsOption { get; } = isOption;
    }

    private const string Codecs = Rt + "RustData.";

    /// <summary>The C# type and codec for a manifest type inside a data struct, e.g. <c>option&lt;vec&lt;string&gt;&gt;</c>.</summary>
    private static DataType ResolveDataType(string schema, Dictionary<string, NamedType> namedTypes)
    {
        if (schema == "bool") return new("bool", $"{Codecs}Bool", false);
        if (schema == "string") return new("string", $"{Codecs}Utf8", true);
        if (BlittableData(schema, namedTypes) is { } blittable) return new(blittable, $"{Codecs}Blittable<{blittable}>", false);
        if (OptionInner(schema) is { } inner)
        {
            var item = ResolveDataType(inner, namedTypes);
            string codec = item.IsReference ? "NullableReference" : "NullableValue";
            return new($"{item.Managed}?", $"{Codecs}{codec}<{item.Managed}, {item.Codec}>", item.IsReference, isOption: true);
        }
        if (Generic(schema, "vec") is { } element)
        {
            if (BlittableData(element, namedTypes) is { } e) return new($"{e}[]", $"{Codecs}BlittableList<{e}>", true);
            var item = ResolveDataType(element, namedTypes);
            return new($"{item.Managed}[]", $"{Codecs}List<{item.Managed}, {item.Codec}>", true);
        }
        if (Generic(schema, "map") is { } pair)
        {
            // Keys are never generic, so the first comma ends the key.
            int comma = pair.IndexOf(',');
            if (comma < 0) throw new ManifestException($"'{schema}' has no value type");
            var key = ResolveDataType(pair.Substring(0, comma), namedTypes);
            var value = ResolveDataType(pair.Substring(comma + 1), namedTypes);
            return new($"global::System.Collections.Generic.IReadOnlyDictionary<{key.Managed}, {value.Managed}>",
                $"{Codecs}Map<{key.Managed}, {value.Managed}, {key.Codec}, {value.Codec}>", true);
        }
        if (namedTypes.TryGetValue(schema, out var t) && t.Kind is "data" or "record")
            return new(t!.FullName, $"{t.FullName}.__TaskferryData", t.Kind == "data");
        ValueType(schema, namedTypes); // throws: unknown, ambiguous or an object
        throw new UnknownTypeException(schema);
    }

    /// <summary>A primitive or enum: one block of bytes that is the same on both sides.</summary>
    private static string? BlittableData(string type, Dictionary<string, NamedType> types) =>
        PrimOrNull(type) ?? (types.TryGetValue(type, out var t) && t.Kind == "enum" ? t.FullName : null);

    /// <summary>The C# class of a <c>#[dotnet_export(data)]</c> struct, else null.</summary>
    private static string? DataClass(string type, Dictionary<string, NamedType> types) =>
        types.TryGetValue(type, out var t) && t.Kind == "data" ? t.FullName : null;

    private static readonly Dictionary<string, string> EnumRepr = new(StringComparer.Ordinal)
    {
        ["u8"] = "byte", ["i8"] = "sbyte", ["u16"] = "ushort", ["i16"] = "short",
        ["u32"] = "uint", ["i32"] = "int", ["u64"] = "ulong", ["i64"] = "long",
    };

    /// <summary>A fieldless Rust enum: a C# enum with the same underlying type and values.</summary>
    private static string EmitEnum(Dictionary<string, object?> e, string ns, string access)
    {
        string repr = EnumRepr.TryGetValue(Str(e, "repr"), out var r) ? r : throw new ManifestException($"unsupported enum repr '{Str(e, "repr")}'");
        var sb = new StringBuilder();
        foreach (var variant in Objects(e["variants"]))
        {
            string value = Str(variant, "value");
            if (!(value.Length > 0 && (value[0] == '-' ? value.Length > 1 && value.Skip(1).All(char.IsDigit) : value.All(char.IsDigit))))
                throw new ManifestException($"enum value '{value}' is not an integer");
            sb.Append($"{Doc(Str(variant, "doc"), "    ")}    @{Str(variant, "name")} = {value},\n");
        }
        return $$"""
            namespace {{ns}};

            {{Doc(Str(e, "doc"), "")}}{{access}} enum {{Str(e, "name")}} : {{repr}}
            {
            {{sb}}}

            """;
    }

    /// <summary>
    /// Adds generated source with <c>\n</c> line endings, so the output does not depend on how the
    /// generator's own source (raw string templates) was checked out (CRLF on Windows).
    /// </summary>
    private static void AddSource(SourceProductionContext spc, string hintName, string source) =>
        spc.AddSource(hintName, source.Replace("\r\n", "\n"));

    /// <summary>
    /// CS1591: with <c>GenerateDocumentationFile</c> on, members without a Rust doc comment (and overrides such as
    /// <c>ReleaseHandle</c>) must not warn in the consuming project, which cannot fix generated code.
    /// </summary>
    private const string Header = """
        // <auto-generated by Taskferry.Generator />
        #nullable enable
        #pragma warning disable CS1591
        """;

    private static void NativeField(StringBuilder native, string symbol, IEnumerable<string> parameters)
    {
        string type = $"delegate* unmanaged[Cdecl]<{string.Join(", ", parameters.Concat(new[] { "void" }))}>";
        native.AppendLine($"    private static nint __s_{symbol};");
        native.AppendLine($"    internal static {type} {symbol} => ({type})(__s_{symbol} != 0 ? __s_{symbol} : Resolve(ref __s_{symbol}, \"{symbol}\"));");
    }

    /// <param name="shapes">Receives the callback trampolines (by shape) the method needs.</param>
    private static void EmitMethod(StringBuilder sb, StringBuilder native, string cls, Dictionary<string, object?> m,
        Dictionary<string, NamedType> types, Dictionary<string, string> shapes)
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
        // Delegate handles: allocated last before the native call, freed if it never starts.
        var cbAllocs = new List<string>();
        var cbFrees = new List<string>();
        // Object arguments: (parameter, AddRef flag local, null allowed).
        var objectRefs = new List<(string Param, string Flag, bool Optional)>();
        if (hasSelf)
        {
            args.Add("this.handle"); // `this.`: a parameter named `handle` must not shadow it
            nativeParams.Add("nint");
        }

        foreach (var p in Objects(m["params"]))
        {
            string camel = Camel(Str(p, "name")), n = "@" + camel, local = "__p_" + camel, type = Str(p, "type");
            // `Option<Callback<A>>` ..: a nullable delegate, otherwise lowered like the callback inside.
            string callbackType = OptionInner(type) is { } o && CallbackSpec(o) != null ? o : type;
            if (type == "bool")
            {
                decls.Add($"bool {n}");
                args.Add($"(byte)({n} ? 1 : 0)");
                nativeParams.Add("byte");
            }
            else if (CallbackSpec(callbackType) is { } callback)
            {
                bool isFunc = callbackType.StartsWith("func<", StringComparison.Ordinal);
                bool isAsyncFunc = callbackType.StartsWith("asyncfunc<", StringComparison.Ordinal);
                var (action, trampoline, source) = isFunc ? FuncShape(callback, types, shapes)
                    : isAsyncFunc ? AsyncFuncShape(callback, types, shapes)
                    : CallbackShape(callback, types, shapes);
                shapes[trampoline] = source;
                if (callbackType == type)
                {
                    decls.Add($"{action} {n}");
                    // Checked up front: a null second delegate must not strand the first one's handle.
                    pres.Add($"global::System.ArgumentNullException.ThrowIfNull({n});");
                    cbAllocs.Add($"nint {local} = {Rt}RustCallbacks.Alloc({n});");
                    cbFrees.Add($"{Rt}RustCallbacks.Free({local});");
                }
                else
                {
                    // null: handle 0, which Rust reads as None and never releases.
                    decls.Add($"{action}? {n}");
                    cbAllocs.Add($"nint {local} = {n} is null ? 0 : {Rt}RustCallbacks.Alloc({n});");
                    cbFrees.Add($"if ({local} != 0) {Rt}RustCallbacks.Free({local});");
                }
                args.Add(local);
                args.Add($"&{Native}.{trampoline}");
                args.Add($"{Rt}RustCallbacks.Release");
                nativeParams.Add("nint");
                nativeParams.Add(isFunc ? FuncCall : isAsyncFunc ? AsyncStart : Callback);
                nativeParams.Add("delegate* unmanaged[Cdecl]<nint, void>");
            }
            else if (Generic(type, "ref") is { } objectName)
            {
                // `&T` / `Arc<T>` of an exported object: the wrapper's handle, AddRef'd for the native
                // call (a disposed argument throws ObjectDisposedException before Rust sees it).
                // Async shims take their own Arc reference before returning.
                string objectType = ObjectType(objectName, types) ?? throw new UnknownTypeException(objectName);
                decls.Add($"{objectType} {n}");
                pres.Add($"global::System.ArgumentNullException.ThrowIfNull({n});");
                objectRefs.Add((n, $"{local}_ref", false));
                args.Add($"{n}.DangerousGetHandle()");
                nativeParams.Add("nint");
            }
            else if (ObjectArray(type) is { } arrayObject)
            {
                // `&[Arc<T>]` / `Vec<Arc<T>>`: the wrappers' handles, each AddRef'd until the native call
                // returns (a null or disposed element throws first); Rust takes its own reference to each.
                string objectType = ObjectType(arrayObject, types) ?? throw new UnknownTypeException(arrayObject);
                if (kind == "stream")
                {
                    decls.Add($"{objectType}[] {n}");
                    pres.Add($"global::System.ArgumentNullException.ThrowIfNull({n});");
                }
                else
                {
                    decls.Add($"global::System.ReadOnlySpan<{objectType}> {n}");
                }
                pres.Add($"using var {local} = new {Rt}ObjectArrayArg<{objectType}>({n}, \"{camel}\");");
                args.Add($"{local}.Slice");
                nativeParams.Add($"{Rt}FfiReadOnlySlice");
            }
            else if (OptionInner(type) is { } optionalArray && Generic(optionalArray, "vec") is { } optionalElems
                     && Generic(optionalElems, "ref") is { } optionalArrayObject)
            {
                // `Option<Vec<Arc<T>>>`: as above, null for None.
                string objectType = ObjectType(optionalArrayObject, types) ?? throw new UnknownTypeException(optionalArrayObject);
                decls.Add($"{objectType}[]? {n}");
                pres.Add($"using var {local} = new {Rt}ObjectArrayArg<{objectType}>({n}, \"{camel}\");");
                args.Add($"(byte)({n} is null ? 0 : 1)");
                args.Add($"{local}.Slice");
                nativeParams.Add("byte");
                nativeParams.Add($"{Rt}FfiReadOnlySlice");
            }
            else if (OptionInner(type) is { } optional && Generic(optional, "ref") is { } optionalObject)
            {
                // `Option<&T>` / `Option<Arc<T>>`: as above, null (handle 0) for None.
                string objectType = ObjectType(optionalObject, types) ?? throw new UnknownTypeException(optionalObject);
                decls.Add($"{objectType}? {n}");
                objectRefs.Add((n, $"{local}_ref", true));
                args.Add($"({n} is null ? 0 : {n}.DangerousGetHandle())");
                nativeParams.Add("nint");
            }
            else if (type is "slice<str>" or "vec<string>")
            {
                // Copied by Rust before the native call returns (async shims copy them first thing).
                decls.Add(kind == "stream" ? $"string[] {n}" : $"global::System.ReadOnlySpan<string> {n}");
                pres.Add($"using var {local} = new {Rt}Utf8ArrayArg({n});");
                args.Add($"{local}.Slice");
                nativeParams.Add($"{Rt}FfiReadOnlySlice");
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
            else if (OptionInner(type) is { } inner)
            {
                LowerOption(inner, n, local, isAsync, types, decls, pres, fixeds, args, nativeParams);
            }
            else if (DataClass(type, types) is { } data)
            {
                // Copied into a buffer, which Rust decodes before the native call returns.
                decls.Add($"{data} {n}");
                pres.Add($"using var {local} = {Codecs}Encode<{data}, {data}.__TaskferryData>({n});");
                fixeds.Add($"fixed (byte* {local}_ptr = {local}.Bytes)");
                args.Add($"new {Rt}FfiReadOnlySlice({local}_ptr, {local}.Length)");
                nativeParams.Add($"{Rt}FfiReadOnlySlice");
            }
            else if (DataClass(Generic(type, "slice") ?? Generic(type, "vec") ?? "", types) is { } item)
            {
                decls.Add(kind == "stream" ? $"{item}[] {n}" : $"global::System.ReadOnlySpan<{item}> {n}");
                if (kind == "stream") pres.Add($"global::System.ArgumentNullException.ThrowIfNull({n});");
                if (type.StartsWith("slice<", StringComparison.Ordinal) && isAsync)
                {
                    // Decoded by the Rust future, so the buffer lives as long as the call.
                    pres.Add($"var {local} = {Codecs}EncodeListForAsync<{item}, {item}.__TaskferryData>({n});");
                    args.Add($"__tfy_ctx.Pin({local})");
                }
                else
                {
                    pres.Add($"using var {local} = {Codecs}EncodeList<{item}, {item}.__TaskferryData>({n});");
                    fixeds.Add($"fixed (byte* {local}_ptr = {local}.Bytes)");
                    args.Add($"new {Rt}FfiReadOnlySlice({local}_ptr, {local}.Length)");
                }
                nativeParams.Add($"{Rt}FfiReadOnlySlice");
            }
            else if (Element(type, types) is { } element)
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
                // Primitives, records (blittable structs) and enums (their underlying integer).
                string t = ValueType(type, types);
                decls.Add($"{t} {n}");
                args.Add(n);
                nativeParams.Add(t);
            }
        }

        (string Native, string Managed, string Conv) r = ReturnType(ret, cls, types);

        string member = MemberName(name, kind, ret == cls && !hasSelf);
        // A Rust parameter may itself be called `cancellation_token`.
        string ct = decls.Any(d => d.EndsWith(" @cancellationToken", StringComparison.Ordinal))
            ? "__tfy_cancellationToken"
            : "cancellationToken";
        const string Token = "global::System.Threading.CancellationToken";
        string mod = hasSelf ? "" : "static ";
        string doc = Doc(Str(m, "doc"), "    ");
        string pre = string.Concat(pres.Select(s => $"        {s}\n"));
        string fix = string.Concat(fixeds.Select(s => $"            {s}\n"));
        // SafeHandle ref-count: the Rust objects (this and object arguments) cannot be freed
        // during the native call; a closed one throws ObjectDisposedException here.
        string addRef = (hasSelf ? "bool __tfy_ref = false;\n        " : "")
            + string.Concat(objectRefs.Select(o => $"bool {o.Flag} = false;\n        "));
        string enter = (hasSelf ? "\n            DangerousAddRef(ref __tfy_ref);" : "")
            + string.Concat(objectRefs.Select(o => $"\n            {o.Param}{(o.Optional ? "?" : "")}.DangerousAddRef(ref {o.Flag});"));
        string release = string.Join("\n            ", (hasSelf ? new[] { "if (__tfy_ref) DangerousRelease();" } : new string[0])
            .Concat(objectRefs.Select(o => $"if ({o.Flag}) {o.Param}{(o.Optional ? "!" : "")}.DangerousRelease();")));
        // Rust owns a delegate handle once the native call starts; nothing in the `try` can throw after that.
        string cbAlloc = string.Concat(cbAllocs.Select(s => $"{s}\n        "));
        string cbFree = string.Concat(cbFrees.Select(s => $"\n            {s}"));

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
                        {{cbAlloc}}{{addRef}}try
                        {{{enter}}
                            // Resolved before BeginCall: a missing export must not strand the call.
                            var __tfy_fn = {{Native}}.{{symbol}};
                {{fix}}            __tfy_fn({{callArgs}});
                        }
                        catch
                        {
                            // The native call never started (e.g. disposed handle): no callback will come.
                            __tfy_ctx.Abort();{{cbFree}}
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
        string syncCatch = cbFrees.Count == 0 ? "" : $$"""

                    catch
                    {
                        // The native call never started: the delegates were not handed to Rust.{{cbFree}}
                        throw;
                    }
            """;
        string syncCall = $$"""
            {{pre}}        // Not zeroed (with [SkipLocalsInit]): Rust writes the whole outcome before it is read.
                    global::System.Runtime.CompilerServices.Unsafe.SkipInit(out {{Rt}}FfiOutcome<{{outNative}}> __tfy_out);
                    {{cbAlloc}}{{addRef}}try
                    {{{enter}}
            {{fix}}            {{Native}}.{{symbol}}({{string.Join(", ", args.Concat(new[] { "&__tfy_out" }))}});
                    }{{syncCatch}}
                    finally
                    {
                        {{release}}
                    }
            """;

        if (kind == "stream")
        {
            string argNames = string.Join(", ", decls.Select(d => d.Substring(d.LastIndexOf(' ') + 1)));
            // Items are pulled in batches into a native buffer and converted as they are consumed.
            string enumerator = $"{Rt}RustBatchAsyncEnumerator<{r.Native}, {r.Managed}, {r.Conv}>";
            sb.Append($$"""

                {{doc}}    public {{mod}}async global::System.Collections.Generic.IAsyncEnumerable<{{r.Managed}}> {{member}}({{string.Join(", ", decls.Concat(new[] { $"[global::System.Runtime.CompilerServices.EnumeratorCancellation] {Token} {ct} = default" }))}})
                    {
                        {{ct}}.ThrowIfCancellationRequested();
                        await using var __tfy_e = new {{enumerator}}({{Native}}.Library, {{member}}Open({{argNames}}), {{ct}});
                        while (await __tfy_e.MoveNextAsync().ConfigureAwait(false)) yield return __tfy_e.Current;
                    }

                    {{SkipLocalsInit}}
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

            {{doc}}    {{SkipLocalsInit}}
                public {{mod}}unsafe {{returnType}} {{member}}({{string.Join(", ", decls)}})
                {
            {{syncCall}}
                    {{result}}
                }

            """);
    }

    /// <summary>
    /// C# member name: <c>new</c> -> <c>Create</c> (<c>CreateAsync</c> for an async constructor, i.e. an
    /// async <c>new</c> without <c>self</c> returning its own struct), async methods get an <c>Async</c> suffix.
    /// </summary>
    private static string MemberName(string snake, string kind, bool constructs)
    {
        if (kind == "ctor" && snake == "new") return "Create";
        if (kind == "async" && snake == "new" && constructs) return "CreateAsync";
        string name = Pascal(snake);
        return kind != "async" || name.EndsWith("Async", StringComparison.Ordinal) ? name : name + "Async";
    }

    /// <summary><c>T</c> of <c>&lt;prefix&gt;&lt;T&gt;</c>, else null.</summary>
    private static string? Generic(string type, string prefix) =>
        type.StartsWith(prefix + "<", StringComparison.Ordinal) && type.EndsWith(">", StringComparison.Ordinal)
            ? type.Substring(prefix.Length + 1, type.Length - prefix.Length - 2)
            : null;

    private static string? OptionInner(string type) => Generic(type, "option");

    /// <summary>What is inside a <c>callback&lt;..&gt;</c>, <c>func&lt;..&gt;</c> or <c>asyncfunc&lt;..&gt;</c> type, else null.</summary>
    private static string? CallbackSpec(string type) => Generic(type, "callback") ?? Generic(type, "func") ?? Generic(type, "asyncfunc");

    /// <summary><c>T</c> of an object-array parameter <c>slice&lt;ref&lt;T&gt;&gt;</c> / <c>vec&lt;ref&lt;T&gt;&gt;</c>, else null.</summary>
    private static string? ObjectArray(string type) =>
        (Generic(type, "slice") ?? Generic(type, "vec")) is { } e ? Generic(e, "ref") : null;

    /// <summary>
    /// C# element type of <c>slice&lt;T&gt;</c> / <c>vec&lt;T&gt;</c> (a primitive, <c>bool</c>, record or enum; Rust
    /// validates enum and <c>bool</c> values in place), else null. <c>slice&lt;str&gt;</c> / <c>vec&lt;string&gt;</c>
    /// are handled before this. A C# <c>bool</c> element is one byte, like Rust's; Rust only ever writes 0 / 1.
    /// </summary>
    private static string? Element(string type, Dictionary<string, NamedType> types) =>
        (Generic(type, "slice") ?? Generic(type, "vec")) is { } e ? (e == "bool" ? "bool" : ValueType(e, types)) : null;

    /// <summary>A by-value type: a primitive, record or enum (also record fields and slice / vec elements).</summary>
    private static string ValueType(string type, Dictionary<string, NamedType> types) =>
        PrimOrNull(type) ?? (types.TryGetValue(type, out var t) ? t.Kind switch
        {
            "record" or "enum" => t.FullName,
            "struct" => throw new UnsupportedTypeException(
                $"'{type}' is an exported object, which is passed as &T / Arc<T> / Option<&T> / Option<Arc<T>> / &[Arc<T>] / Vec<Arc<T>> / Option<Vec<Arc<T>>> and returned as T / Arc<T> / Option<Arc<T>> / Vec<Arc<T>> / Option<Vec<Arc<T>>> (also as stream items), never by value as a parameter, slice element, record field or callback argument"),
            "data" => throw new UnsupportedTypeException(
                $"'{type}' is a #[dotnet_export(data)] struct, which cannot be a record field, callback argument or callback return value; make the record a data struct too"),
            _ => throw new UnknownTypeException(type),
        } : throw new UnknownTypeException(type));

    /// <summary>Already reported as TFY009, so a member using it is skipped without a TFY006.</summary>
    private static bool IsAmbiguous(string type, Dictionary<string, NamedType> types) =>
        types.TryGetValue(type, out var t) && t.Kind == Ambiguous;

    /// <summary>The C# class of an exported object (<c>#[dotnet_export]</c> opaque struct), else null.</summary>
    private static string? ObjectType(string type, Dictionary<string, NamedType> types) =>
        types.TryGetValue(type, out var t) && t.Kind == "struct" ? t.FullName : null;

    /// <summary>A returned data struct or <c>Vec</c> of them, else null.</summary>
    private static DataType? DataResult(string type, Dictionary<string, NamedType> types) =>
        DataClass(type, types) != null || DataClass(Generic(type, "vec") ?? "", types) != null ? ResolveDataType(type, types) : null;

    private const string MemoryOwner = "global::System.Buffers.IMemoryOwner";

    /// <summary>(C-ABI type, managed type, converter) of a return value or stream item.</summary>
    private static (string Native, string Managed, string Conv) ReturnType(string ret, string cls, Dictionary<string, NamedType> types)
    {
        switch (ret)
        {
            case "unit": return ("byte", "byte", $"{Rt}IdentityConverter<byte>");
            case "bool": return ("byte", "bool", $"{Rt}BoolConverter");
            case "string": return ($"{Rt}FfiOwnedSlice", "string", $"{Rt}StringConverter");
            case "self": return ("nint", cls, "");
            case "vec<string>": return ($"{Rt}FfiOwnedSlice", "string[]", $"{Rt}StringArrayConverter");
        }
        // Exported objects: Rust hands over a new strong reference, owned by the wrapper.
        if (ObjectType(ret, types) is { } obj) return ("nint", obj, $"{obj}.__TaskferryConverter");
        if (OptionInner(ret) is { } optional && ObjectType(optional, types) is { } optObj)
            return ($"{Rt}FfiOption<nint>", $"{optObj}?", $"{optObj}.__TaskferryOptionConverter");
        // `Vec<Arc<T>>`: one wrapper per handle; handles not taken over are released with the slice.
        if (Generic(ret, "vec") is { } items && ObjectType(items, types) is { } itemObj)
            return ($"{Rt}FfiOwnedSlice", $"{itemObj}[]", $"{Rt}ObjectArrayConverter<{itemObj}, {itemObj}.__TaskferryConverter>");
        if (OptionInner(ret) is { } optionalVec && Generic(optionalVec, "vec") is { } optItems && ObjectType(optItems, types) is { } optItemObj)
            return ($"{Rt}FfiOption<{Rt}FfiOwnedSlice>", $"{optItemObj}[]?", $"{Rt}OptionalObjectArrayConverter<{optItemObj}, {optItemObj}.__TaskferryConverter>");
        if (DataResult(OptionInner(ret) ?? ret, types) is { } data)
        {
            return OptionInner(ret) is null
                ? ($"{Rt}FfiOwnedSlice", data.Managed, $"{Rt}RustDataConverter<{data.Managed}, {data.Codec}>")
                : ($"{Rt}FfiOption<{Rt}FfiOwnedSlice>", $"{data.Managed}?", $"{Rt}OptionalRustDataConverter<{data.Managed}, {data.Codec}>");
        }
        if (OptionInner(ret) is { } inner)
        {
            string slice = $"{Rt}FfiOption<{Rt}FfiOwnedSlice>";
            if (inner == "bool") return ($"{Rt}FfiOption<byte>", "bool?", $"{Rt}NullableBoolConverter");
            if (inner == "string") return (slice, "string?", $"{Rt}OptionalStringConverter");
            if (Element(inner, types) is { } oe) return (slice, $"{MemoryOwner}<{oe}>?", $"{Rt}OptionalOwnedSliceConverter<{oe}>");
            string v = ValueType(inner, types);
            return ($"{Rt}FfiOption<{v}>", $"{v}?", $"{Rt}NullableConverter<{v}>");
        }
        if (Element(ret, types) is { } e) return ($"{Rt}FfiOwnedSlice", $"{MemoryOwner}<{e}>", $"{Rt}OwnedSliceConverter<{e}>");
        string value = ValueType(ret, types);
        return (value, value, $"{Rt}IdentityConverter<{value}>");
    }

    /// <summary>
    /// <c>Option&lt;T&gt;</c> parameter: two native arguments, a <c>byte</c> has-value flag and the value
    /// (<c>default</c> / an empty slice when null). Owned payloads are copied by Rust before the call returns;
    /// <c>&amp;str</c> / <c>&amp;[T]</c> are kept for the Rust future by the call context, like the plain types.
    /// </summary>
    private static void LowerOption(string inner, string n, string local, bool isAsync, Dictionary<string, NamedType> types,
        List<string> decls, List<string> pres, List<string> fixeds, List<string> args, List<string> nativeParams)
    {
        nativeParams.Add("byte");
        if (inner == "bool")
        {
            decls.Add($"bool? {n}");
            args.Add($"(byte)({n}.HasValue ? 1 : 0)");
            args.Add($"(byte)({n} == true ? 1 : 0)");
            nativeParams.Add("byte");
        }
        else if (inner == "str" && isAsync)
        {
            decls.Add($"string? {n}");
            args.Add($"(byte)({n} is null ? 0 : 1)");
            args.Add($"__tfy_ctx.PinUtf8({n} ?? \"\")");
            nativeParams.Add($"{Rt}FfiReadOnlySlice");
        }
        else if (inner is "str" or "string")
        {
            // Used (or copied by Rust) before the call returns: stack or pooled buffer, like `string` parameters.
            decls.Add($"string? {n}");
            pres.Add($"global::System.Span<byte> {local}_stack = stackalloc byte[{Rt}Utf8Arg.StackBytes({n})];");
            pres.Add($"using var {local} = new {Rt}Utf8Arg({n} ?? \"\", {local}_stack);");
            fixeds.Add($"fixed (byte* {local}_ptr = {local}.Bytes)");
            args.Add($"(byte)({n} is null ? 0 : 1)");
            args.Add($"new {Rt}FfiReadOnlySlice({local}_ptr, {local}.Length)");
            nativeParams.Add($"{Rt}FfiReadOnlySlice");
        }
        else if (DataResult(inner, types) is not null)
        {
            var optional = ResolveDataType($"option<{inner}>", types);
            decls.Add($"{optional.Managed} {n}");
            // Encoded with its has-value byte, which is passed separately.
            pres.Add($"using var {local} = {Codecs}Encode<{optional.Managed}, {optional.Codec}>({n});");
            fixeds.Add($"fixed (byte* {local}_ptr = {local}.Bytes)");
            args.Add($"(byte)({n} is null ? 0 : 1)");
            args.Add($"new {Rt}FfiReadOnlySlice({local}_ptr + 1, {local}.Length - 1)");
            nativeParams.Add($"{Rt}FfiReadOnlySlice");
        }
        else if (Element(inner, types) is { } e)
        {
            // The flag alone says None: empty memory may be pinned at a null pointer too.
            decls.Add($"global::System.ReadOnlyMemory<{e}>? {n}");
            args.Add($"(byte)({n}.HasValue ? 1 : 0)");
            if (inner.StartsWith("slice<", StringComparison.Ordinal) && isAsync)
            {
                args.Add($"__tfy_ctx.Pin({n}.GetValueOrDefault())");
            }
            else
            {
                fixeds.Add($"fixed ({e}* {local}_ptr = {n}.GetValueOrDefault().Span)");
                args.Add($"new {Rt}FfiReadOnlySlice({local}_ptr, {n}.GetValueOrDefault().Length)");
            }
            nativeParams.Add($"{Rt}FfiReadOnlySlice");
        }
        else
        {
            string t = ValueType(inner, types);
            decls.Add($"{t}? {n}");
            args.Add($"(byte)({n}.HasValue ? 1 : 0)");
            args.Add($"{n}.GetValueOrDefault()");
            nativeParams.Add(t);
        }
    }

    /// <summary>
    /// A <c>callback&lt;..&gt;</c> shape (<c>unit</c> or comma-separated argument types): the C# delegate
    /// type, the trampoline's name and source; the argument struct (2-3 arguments) goes into <paramref name="shapes"/>.
    /// The trampoline reads Rust's arguments through <c>args</c> (the argument itself, or a
    /// <c>#[repr(C)]</c> tuple struct), calls the delegate and reports, never rethrows, its exceptions.
    /// </summary>
    private static (string Action, string Name, string Source) CallbackShape(string spec, Dictionary<string, NamedType> types, Dictionary<string, string> shapes)
    {
        string[] parts = spec == "unit" ? new string[0] : spec.Split(',');
        var (managed, invoke) = LowerCallbackArgs(parts, "__tfy_cbargs_", types, shapes);
        string name = parts.Length == 0 ? "__tfy_cb__unit" : "__tfy_cb_" + Mangle(parts);
        string action = parts.Length == 0 ? "global::System.Action" : $"global::System.Action<{string.Join(", ", managed)}>";
        string source = $$"""

                /// <summary>Calls an <c>{{action.Replace("<", "&lt;").Replace(">", "&gt;")}}</c> for Rust (not once process exit started); its exceptions are reported, never rethrown.</summary>
                [global::System.Runtime.InteropServices.UnmanagedCallersOnly(CallConvs = new[] { typeof(global::System.Runtime.CompilerServices.CallConvCdecl) })]
                internal static void {{name}}(nint state, void* args)
                {
                    // .NET is shutting down: the delegate may touch torn-down state (B23).
                    if ({{Rt}}RustCallbacks.ShutdownStarted) return;
                    try
                    {
                        // SAFETY: Rust passes the handle from RustCallbacks.Alloc and a pointer to this shape's
                        // arguments (strings borrowed), both valid until this call returns.
                        {{Rt}}RustCallbacks.Target<{{action}}>(state)({{invoke}});
                    }
                    catch (global::System.Exception e)
                    {
                        // Unwinding into Rust is undefined behaviour.
                        {{Rt}}RustCallbacks.OnUnhandledException(e);
                    }
                }

            """;
        return (action, name, source);
    }

    /// <summary>
    /// A <c>func&lt;args-&gt;ret&gt;</c> shape (<c>args</c> as for <see cref="CallbackShape"/>; <c>ret</c> is
    /// <c>unit</c>, a primitive, <c>bool</c>, <c>string</c>, a record, an enum, <c>option&lt;..&gt;</c> of one of
    /// those, <c>vec&lt;T&gt;</c> / <c>option&lt;vec&lt;T&gt;&gt;</c> or <c>vec&lt;string&gt;</c>): the C# delegate type
    /// (<c>Func&lt;.., R&gt;</c>, or <c>Action&lt;..&gt;</c> for <c>unit</c>), the trampoline's name and source; the argument struct (2-3 arguments) goes into <paramref name="shapes"/>.
    /// The trampoline writes the result through <c>ret</c> (see <see cref="FuncReturn"/>) and returns 0, or
    /// writes the exception's text into <c>error</c> and returns 1: the exception goes to Rust as an error and
    /// is not raised on <c>RustCallbacks.UnhandledException</c>.
    /// </summary>
    private static (string Delegate, string Name, string Source) FuncShape(string spec, Dictionary<string, NamedType> types, Dictionary<string, string> shapes)
    {
        int arrow = spec.LastIndexOf("->", StringComparison.Ordinal);
        if (arrow < 0) throw new ManifestException($"'func<{spec}>' has no return type");
        string argSpec = spec.Substring(0, arrow), ret = spec.Substring(arrow + 2);
        string[] parts = argSpec == "unit" ? new string[0] : argSpec.Split(',');
        var (managed, invoke) = LowerCallbackArgs(parts, "__tfy_fnargs_", types, shapes);
        // The return type is always the last name.
        string name = "__tfy_fn_" + Mangle(parts) + MangleReturn(ret);
        var (returned, storeOf) = FuncReturn(ret, types);
        string del = returned == null
            ? (parts.Length == 0 ? "global::System.Action" : $"global::System.Action<{string.Join(", ", managed)}>")
            : $"global::System.Func<{string.Join(", ", managed.Concat(new[] { returned }))}>";
        string store = storeOf($"{Rt}RustCallbacks.Target<{del}>(state)({invoke})");
        string source = $$"""

                /// <summary>Calls a <c>{{del.Replace("<", "&lt;").Replace(">", "&gt;")}}</c> for Rust; returns 1 with the exception's text in <c>error</c> if it throws, or without calling it once process exit started.</summary>
                [global::System.Runtime.InteropServices.UnmanagedCallersOnly(CallConvs = new[] { typeof(global::System.Runtime.CompilerServices.CallConvCdecl) })]
                internal static byte {{name}}(nint state, void* args, void* ret, {{Rt}}FfiStringSink* error)
                {
                    // .NET is shutting down: the delegate may touch torn-down state (B23).
                    if ({{Rt}}RustCallbacks.ShutdownStarted) return {{Rt}}RustCallbacks.RefuseAfterExit(error);
                    try
                    {
                        // SAFETY: Rust passes the handle from RustCallbacks.Alloc, a pointer to this shape's
                        // arguments (strings borrowed) and a slot for the result, all valid until this call returns.
                        {{store}}
                        return 0;
                    }
                    catch (global::System.Exception e)
                    {
                        // Unwinding into Rust is undefined behaviour: Rust gets the exception as an error instead.
                        return {{Rt}}FfiStringSink.SetException(error, e);
                    }
                }

            """;
        return (del, name, source);
    }

    /// <summary>
    /// An <c>asyncfunc&lt;args-&gt;ret&gt;</c> shape (as for <see cref="FuncShape"/>): the C# delegate type
    /// (<c>Func&lt;.., CancellationToken, ValueTask&lt;R&gt;&gt;</c>, <c>ValueTask</c> for <c>unit</c>), the start
    /// trampoline's name and source; the argument struct and the writer for <c>ret</c> (shared by every shape
    /// returning it) go into <paramref name="shapes"/>. The trampoline calls the delegate with a token and hands its
    /// task to <c>RustCallbacks.CompleteAsyncCall</c>, which calls Rust's <c>complete</c> exactly once; the writer
    /// then writes the task's result as a <c>Func</c> trampoline would (status 1: it faulted, 2: it was cancelled).
    /// </summary>
    private static (string Delegate, string Name, string Source) AsyncFuncShape(string spec, Dictionary<string, NamedType> types, Dictionary<string, string> shapes)
    {
        int arrow = spec.LastIndexOf("->", StringComparison.Ordinal);
        if (arrow < 0) throw new ManifestException($"'asyncfunc<{spec}>' has no return type");
        string argSpec = spec.Substring(0, arrow), ret = spec.Substring(arrow + 2);
        string[] parts = argSpec == "unit" ? new string[0] : argSpec.Split(',');
        var (managed, invoke) = LowerCallbackArgs(parts, "__tfy_fnargs_", types, shapes);
        var (returned, storeOf) = FuncReturn(ret, types);
        string task = returned == null ? "global::System.Threading.Tasks.ValueTask" : $"global::System.Threading.Tasks.ValueTask<{returned}>";
        string del = $"global::System.Func<{string.Join(", ", managed.Concat(new[] { "global::System.Threading.CancellationToken", task }))}>";
        string writer = "__tfy_afw_" + MangleReturn(ret);
        string result = returned == null ? $"{Rt}RustCallbacks.AsyncResult(source)" : $"{Rt}RustCallbacks.AsyncResult<{returned}>(source)";
        shapes[writer] = $$"""

                /// <summary>Writes the result of a finished <c>{{Xml(task)}}</c> for Rust; returns 1 (faulted) or 2 (cancelled) with the exception's text in <c>error</c>.</summary>
                [global::System.Runtime.InteropServices.UnmanagedCallersOnly(CallConvs = new[] { typeof(global::System.Runtime.CompilerServices.CallConvCdecl) })]
                internal static byte {{writer}}(nint source, void* ret, {{Rt}}FfiStringSink* error)
                {
                    try
                    {
                        // SAFETY: Rust calls this once, inside its `complete`, with the finished task RustCallbacks passed
                        // and a slot for the result, both valid until this call returns.
                        {{storeOf(result)}}
                        return 0;
                    }
                    catch (global::System.Exception e)
                    {
                        // Unwinding into Rust is undefined behaviour: Rust gets the exception as an error instead.
                        return {{Rt}}RustCallbacks.SetAsyncException(error, e);
                    }
                }

            """;
        string name = "__tfy_afn_" + Mangle(parts) + MangleReturn(ret);
        string args = invoke.Length == 0 ? "__source.Token" : invoke + ", __source.Token";
        string faulted = returned == null
            ? "global::System.Threading.Tasks.ValueTask.FromException(e)"
            : $"global::System.Threading.Tasks.ValueTask.FromException<{returned}>(e)";
        string source = $$"""

                /// <summary>Starts a <c>{{Xml(del)}}</c> for Rust and reports its result exactly once (without calling it once process exit started).</summary>
                [global::System.Runtime.InteropServices.UnmanagedCallersOnly(CallConvs = new[] { typeof(global::System.Runtime.CompilerServices.CallConvCdecl) })]
                internal static void {{name}}(nint state, void* args, nint ctx, {{AsyncComplete}} complete, {{Rt}}FfiCancelToken* token)
                {
                    // .NET is shutting down: the delegate may touch torn-down state (B23).
                    if ({{Rt}}RustCallbacks.ShutdownStarted)
                    {
                        {{Rt}}RustCallbacks.RefuseAfterExit(ctx, complete);
                        return;
                    }
                    global::System.Threading.CancellationTokenSource __source = {{Rt}}RustCallbacks.RentCancellationSource();
                    {{task}} __task;
                    try
                    {
                        // SAFETY: Rust passes the handle from RustCallbacks.Alloc and a pointer to this shape's
                        // arguments (strings borrowed), valid until this call returns; the delegate gets managed copies.
                        __task = {{Rt}}RustCallbacks.Target<{{del}}>(state)({{args}});
                    }
                    catch (global::System.Exception e)
                    {
                        // A synchronous throw is reported like a faulted task.
                        __task = {{faulted}};
                    }
                    // SAFETY: `ctx`, `complete` and `token` are Rust's, for this call; `complete` is called exactly once.
                    {{Rt}}RustCallbacks.CompleteAsyncCall(__task, ctx, complete, &{{writer}}, __source, token);
                }

            """;
        return (del, name, source);
    }

    private static string Xml(string type) => type.Replace("<", "&lt;").Replace(">", "&gt;");

    /// <summary>
    /// The C# type a <c>Func</c> delegate returns for <paramref name="ret"/> (null for <c>unit</c>), and the
    /// statement that writes a call's result through the trampoline's <c>ret</c> pointer, as Rust's
    /// <c>CallbackReturn</c> impl for that type reads it: the value itself (<c>bool</c> as a byte); an
    /// <c>FfiOption&lt;T&gt;</c> for <c>option&lt;T&gt;</c>; for strings and vectors a sink whose <c>write</c> copies
    /// the pinned .NET data into Rust (called only for non-null values of an <c>option</c>, once per element of a
    /// <c>vec&lt;string&gt;</c>).
    /// </summary>
    private static (string? Managed, Func<string, string> Store) FuncReturn(string ret, Dictionary<string, NamedType> types)
    {
        const string strings = "(" + Rt + "FfiStringSink*)ret", slices = "(" + Rt + "FfiSliceSink*)ret";
        switch (ret)
        {
            case "unit": return (null, c => $"{c};");
            case "bool": return ("bool", c => $"*(byte*)ret = {c} ? (byte)1 : (byte)0;");
            case "string": return ("string", c => $"{Rt}FfiStringSink.Set({strings}, {c});");
            case "vec<string>": return ("string[]", c => $"{Rt}FfiStringSink.SetAll({strings}, {c});");
            case "option<string>": return ("string?", c => $"if ({c} is {{ }} __v) {Rt}FfiStringSink.Set({strings}, __v);");
            case "option<bool>":
                return ("bool?", c => $"*({Rt}FfiOption<byte>*)ret = {c} is {{ }} __v ? new {Rt}FfiOption<byte> {{ HasValue = 1, Value = __v ? (byte)1 : (byte)0 }} : default;");
        }
        if (Generic(ret, "vec") is not null)
            return ($"global::System.ReadOnlyMemory<{Element(ret, types)}>", c => $"{Rt}FfiSliceSink.Set({slices}, {c});");
        if (OptionInner(ret) is { } inner)
        {
            if (Generic(inner, "vec") is not null)
                return ($"global::System.ReadOnlyMemory<{Element(inner, types)}>?", c => $"if ({c} is {{ }} __v) {Rt}FfiSliceSink.Set({slices}, __v);");
            string value = ValueType(inner, types);
            return ($"{value}?", c => $"*({Rt}FfiOption<{value}>*)ret = {c} is {{ }} __v ? new {Rt}FfiOption<{value}> {{ HasValue = 1, Value = __v }} : default;");
        }
        string t = ValueType(ret, types);
        return (t, c => $"*({t}*)ret = {c};");
    }

    /// <summary>
    /// A <c>Func</c> return type in a trampoline name: <c>O</c> / <c>V</c> for each <c>option</c> / <c>vec</c>
    /// around the length-prefixed name (<c>OV3u32</c>). A name part never starts with a letter, so these stay
    /// distinct from argument names.
    /// </summary>
    private static string MangleReturn(string ret) =>
        OptionInner(ret) is { } o ? "O" + MangleReturn(o)
        : Generic(ret, "vec") is { } v ? "V" + MangleReturn(v)
        : Mangle(new[] { ret });

    /// <summary>
    /// Arguments of a callback / func shape: their C# types, and the delegate's argument list read from
    /// Rust's <c>args</c> pointer (the argument itself, or for 2-3 arguments a <c>#[repr(C)]</c> tuple struct
    /// <c>&lt;structPrefix&gt;&lt;mangled&gt;</c>, added to <paramref name="shapes"/> under its name so that
    /// every shape with these arguments shares one definition).
    /// </summary>
    private static (List<string> Managed, string Invoke) LowerCallbackArgs(string[] parts, string structPrefix,
        Dictionary<string, NamedType> types, Dictionary<string, string> shapes)
    {
        var natives = new List<string>();
        var managed = new List<string>();
        var convert = new List<Func<string, string>>();
        foreach (string part in parts)
        {
            switch (part)
            {
                case "bool":
                    natives.Add("byte"); managed.Add("bool"); convert.Add(e => $"{e} != 0");
                    break;
                case "string":
                    natives.Add($"{Rt}FfiReadOnlySlice"); managed.Add("string"); convert.Add(e => $"{Rt}RustCallbacks.Utf8({e})");
                    break;
                default:
                    string t = ValueType(part, types);
                    natives.Add(t); managed.Add(t); convert.Add(e => e);
                    break;
            }
        }
        if (parts.Length == 0) return (managed, "");
        if (parts.Length == 1) return (managed, convert[0]($"*({natives[0]}*)args"));
        string s = structPrefix + Mangle(parts);
        shapes[s] = $"\n    [global::System.Runtime.InteropServices.StructLayout(global::System.Runtime.InteropServices.LayoutKind.Sequential)]\n    internal struct {s}\n    {{\n"
            + string.Concat(natives.Select((t, i) => $"        public {t} Item{i};\n")) + "    }\n";
        return (managed, string.Join(", ", parts.Select((_, i) => convert[i]($"(({s}*)args)->Item{i}"))));
    }

    /// <summary>
    /// Type names, each length-prefixed (<c>3u325Pixel</c>): names are identifiers, which never start with a
    /// digit, so distinct shapes get distinct names even for records named like <c>A__B</c>.
    /// </summary>
    private static string Mangle(IEnumerable<string> names) =>
        string.Concat(names.Select(p => p.Length.ToString(System.Globalization.CultureInfo.InvariantCulture) + p));

    private static string? PrimOrNull(string rust) => rust switch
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
        _ => null,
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
