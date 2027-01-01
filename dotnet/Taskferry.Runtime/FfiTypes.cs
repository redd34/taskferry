using System.ComponentModel;
using System.Buffers;
using System.Runtime.InteropServices;
using System.Text;

namespace Taskferry.Runtime;

// The types in this file exist for generated bindings; members that mirror a Rust field or implement an
// interface member one to one carry no XML comment of their own.
#pragma warning disable CS1591

/// <summary>
/// Mirror of Rust <c>FfiOption&lt;T&gt;</c> (an <c>Option&lt;T&gt;</c> return value):
/// <see cref="Value"/> is only meaningful when <see cref="HasValue"/> is 1.
/// </summary>
[StructLayout(LayoutKind.Sequential)]
[EditorBrowsable(EditorBrowsableState.Never)]
public struct FfiOption<T> where T : unmanaged
{
    public byte HasValue;
    public T Value;
}

/// <summary><c>Option&lt;T&gt;</c> of a primitive, record or enum -> <c>T?</c>.</summary>
[EditorBrowsable(EditorBrowsableState.Never)]
public readonly struct NullableConverter<T> : IFfiConverter<FfiOption<T>, T?> where T : unmanaged
{
    public static T? Convert(FfiOption<T> value) => value.HasValue != 0 ? value.Value : null;
}

/// <summary><c>Option&lt;bool&gt;</c> -> <c>bool?</c>.</summary>
[EditorBrowsable(EditorBrowsableState.Never)]
public readonly struct NullableBoolConverter : IFfiConverter<FfiOption<byte>, bool?>
{
    public static bool? Convert(FfiOption<byte> value) => value.HasValue != 0 ? value.Value != 0 : null;
}

/// <summary><c>Option&lt;String&gt;</c> -> <c>string?</c>; the Rust buffer is freed immediately.</summary>
[EditorBrowsable(EditorBrowsableState.Never)]
public readonly struct OptionalStringConverter : IFfiConverter<FfiOption<FfiOwnedSlice>, string?>
{
    public static string? Convert(FfiOption<FfiOwnedSlice> value) =>
        value.HasValue != 0 ? StringConverter.Convert(value.Value) : null;
}

/// <summary><c>Option&lt;Vec&lt;T&gt;&gt;</c> -> zero-copy <c>IMemoryOwner&lt;T&gt;?</c>.</summary>
[EditorBrowsable(EditorBrowsableState.Never)]
public readonly struct OptionalOwnedSliceConverter<T> : IFfiConverter<FfiOption<FfiOwnedSlice>, IMemoryOwner<T>?> where T : unmanaged
{
    public static IMemoryOwner<T>? Convert(FfiOption<FfiOwnedSlice> value) =>
        value.HasValue != 0 ? new RustMemoryManager<T>(value.Value) : null;
}

/// <summary>
/// <c>Vec&lt;String&gt;</c> -> <c>string[]</c>: an owned slice of UTF-8 owned slices. Every string is
/// decoded, then the outer slice is freed once (which frees the strings too).
/// </summary>
[EditorBrowsable(EditorBrowsableState.Never)]
public readonly unsafe struct StringArrayConverter : IFfiConverter<FfiOwnedSlice, string[]>
{
    public static string[] Convert(FfiOwnedSlice value)
    {
        try
        {
            int count = checked((int)value.Len);
            if (count == 0) return [];
            var result = new string[count];
            // SAFETY: Rust guarantees Ptr points to Len FfiOwnedSlice items, each a valid
            // UTF-8 buffer, all alive until Free() below.
            var items = (FfiOwnedSlice*)value.Ptr;
            for (int i = 0; i < count; i++)
            {
                result[i] = Encoding.UTF8.GetString((byte*)items[i].Ptr, checked((int)items[i].Len));
            }
            return result;
        }
        finally
        {
            value.Free();
        }
    }
}

/// <summary>
/// <c>Vec&lt;Arc&lt;T&gt;&gt;</c> of exported objects -> <typeparamref name="T"/>[]: an owned slice of handles,
/// each a strong reference. Every handle is wrapped (<typeparamref name="TConv"/>) and its slot zeroed,
/// then the slice is freed once, which releases any handle not taken over.
/// </summary>
[EditorBrowsable(EditorBrowsableState.Never)]
public readonly unsafe struct ObjectArrayConverter<T, TConv> : IFfiConverter<FfiOwnedSlice, T[]>
    where T : RustSafeHandle
    where TConv : IFfiConverter<nint, T>
{
    public static T[] Convert(FfiOwnedSlice value)
    {
        try
        {
            int count = checked((int)value.Len);
            if (count == 0) return [];
            var result = new T[count];
            // SAFETY: Rust guarantees Ptr points to Len handles, owned by this slice until Free() below.
            var handles = (nint*)value.Ptr;
            for (int i = 0; i < count; i++)
            {
                result[i] = TConv.Convert(handles[i]);
                handles[i] = 0; // now owned by the wrapper
            }
            return result;
        }
        finally
        {
            value.Free();
        }
    }
}

/// <summary><c>Option&lt;Vec&lt;Arc&lt;T&gt;&gt;&gt;</c> of exported objects -> <typeparamref name="T"/>[]? (see <see cref="ObjectArrayConverter{T, TConv}"/>).</summary>
[EditorBrowsable(EditorBrowsableState.Never)]
public readonly struct OptionalObjectArrayConverter<T, TConv> : IFfiConverter<FfiOption<FfiOwnedSlice>, T[]?>
    where T : RustSafeHandle
    where TConv : IFfiConverter<nint, T>
{
    public static T[]? Convert(FfiOption<FfiOwnedSlice> value) =>
        value.HasValue != 0 ? ObjectArrayConverter<T, TConv>.Convert(value.Value) : null;
}

/// <summary>
/// Handles of an object-array argument (Rust <c>&amp;[Arc&lt;T&gt;]</c> / <c>Vec&lt;Arc&lt;T&gt;&gt;</c>), each
/// AddRef'd until <see cref="Dispose"/> so no object can be freed during the native call (Rust takes its
/// own reference to each before the call returns). A null or disposed element throws before any native
/// call, releasing the references already taken.
/// </summary>
[EditorBrowsable(EditorBrowsableState.Never)]
public unsafe ref struct ObjectArrayArg<T> where T : RustSafeHandle
{
    private readonly T[] _objects;
    private nint* _handles;
    private int _added;

    public ObjectArrayArg(ReadOnlySpan<T> objects, string paramName)
    {
        // A copy: the caller's array may change during the call (e.g. by a delegate Rust calls), but
        // Dispose must release exactly the objects AddRef'd here.
        _objects = objects.ToArray();
        for (int i = 0; i < _objects.Length; i++)
        {
            if (_objects[i] is null) throw new ArgumentNullException(paramName, $"Element {i} is null.");
        }
        if (_objects.Length == 0) return;
        _handles = (nint*)NativeMemory.Alloc((nuint)_objects.Length, (nuint)sizeof(nint));
        try
        {
            for (; _added < _objects.Length; _added++)
            {
                bool added = false;
                // Throws ObjectDisposedException for a closed handle (then `added` stays false).
                _objects[_added].DangerousAddRef(ref added);
                // SAFETY: `_added < Length`, the number of slots allocated above.
                _handles[_added] = _objects[_added].DangerousGetHandle();
            }
        }
        catch
        {
            Dispose();
            throw;
        }
    }

    /// <summary>The handles as Rust receives them.</summary>
    public readonly FfiReadOnlySlice Slice => new(_handles, _objects.Length);

    public void Dispose()
    {
        for (int i = 0; i < _added; i++) _objects[i].DangerousRelease();
        _added = 0;
        if (_handles != null) NativeMemory.Free(_handles);
        _handles = null;
    }
}

/// <summary>Layout check of generated <c>#[repr(C)]</c> record mirrors against the Rust structs.</summary>
[EditorBrowsable(EditorBrowsableState.Never)]
public static unsafe class RecordLayout
{
    /// <summary>
    /// Compares <paramref name="csharp"/> (<c>[sizeof, field offsets..]</c> of the C# struct) with
    /// the table returned by the Rust <c>&lt;record&gt;__layout</c> export, and throws on any
    /// difference: a mismatched record would silently corrupt every call that passes it.
    /// The table has one entry per Rust field, so <see cref="RustData.Check"/> must have confirmed the fields before.
    /// A missing export (stale library) is left to the lazily resolved methods to report.
    /// </summary>
    public static void Check(RustLibrary library, string symbol, string type, nuint[] csharp)
    {
        nint export;
        try
        {
            export = library.GetExport(symbol);
        }
        catch (EntryPointNotFoundException)
        {
            return;
        }
        // SAFETY: the export is `extern "C" fn() -> *const usize`, pointing to a static
        // array of `fields + 1` entries; `csharp` has the same length (both from the manifest).
        nuint* rust = ((delegate* unmanaged[Cdecl]<nuint*>)export)();
        var actual = new nuint[csharp.Length];
        for (int i = 0; i < csharp.Length; i++) actual[i] = rust[i];
        if (!actual.AsSpan().SequenceEqual(csharp))
        {
            throw new InvalidOperationException(
                $"taskferry: the C# mirror of record '{type}' does not match the Rust struct " +
                $"(size, field offsets: C# [{string.Join(", ", csharp)}], Rust [{string.Join(", ", actual)}]). " +
                "The bindings were generated from a manifest that does not match the loaded library; " +
                "rebuild the Rust crate (cargo build) and then this project.");
        }
    }
}
