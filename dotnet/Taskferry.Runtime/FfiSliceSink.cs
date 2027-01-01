using System.ComponentModel;
using System.Runtime.InteropServices;

namespace Taskferry.Runtime;

/// <summary>
/// Mirror of Rust <c>FfiSliceSink</c>: a Rust <c>Vec&lt;T&gt;</c> that .NET memory is copied into, used by the
/// generated trampolines of Rust <c>Func&lt;A, Vec&lt;T&gt;&gt;</c> / <c>Func&lt;A, Option&lt;Vec&lt;T&gt;&gt;&gt;</c>
/// parameters. <see cref="Write"/> validates the elements (enum values) and copies them into memory Rust owns,
/// so the .NET memory is only lent for that call. Valid only during the trampoline call.
/// </summary>
[StructLayout(LayoutKind.Sequential)]
[EditorBrowsable(EditorBrowsableState.Never)]
public readonly unsafe struct FfiSliceSink
{
    /// <summary>The Rust <c>Vec</c> (opaque).</summary>
    public readonly nint Target;

    /// <summary>Rust's <c>write(target, items, len)</c>: replaces the vector with a copy of the elements.</summary>
    public readonly delegate* unmanaged[Cdecl]<nint, void*, nuint, void> Write;

    /// <summary>Copies <paramref name="value"/> into the sink (the value of a <c>Func&lt;.., ReadOnlyMemory&lt;T&gt;&gt;</c>).</summary>
    public static void Set<T>(FfiSliceSink* sink, ReadOnlyMemory<T> value) where T : unmanaged
    {
        fixed (T* items = value.Span)
        {
            // SAFETY: `sink` is the live sink Rust passed for this call; `items` (null when empty) is pinned
            // for the write, which copies the `Length` elements before returning.
            sink->Write(sink->Target, items, (nuint)value.Length);
        }
    }
}
