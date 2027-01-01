using System.ComponentModel;
using System.Runtime.InteropServices;

namespace Taskferry.Runtime;

/// <summary>
/// Mirror of Rust <c>FfiStringSink</c>: a Rust <c>String</c> that a .NET string is copied into, used by the
/// generated trampolines of Rust <c>Func&lt;A, R&gt;</c> parameters (the <c>string</c> / <c>string?</c> /
/// <c>string[]</c> a delegate returns and the text of an exception it throws). <see cref="Write"/> copies the UTF-16 characters into memory Rust
/// owns and later frees, so no buffer crosses allocators. Valid only during the trampoline call.
/// </summary>
[StructLayout(LayoutKind.Sequential)]
[EditorBrowsable(EditorBrowsableState.Never)]
public readonly unsafe struct FfiStringSink
{
    /// <summary>The Rust <c>String</c> (opaque, but see <see cref="WantsStackTrace"/>).</summary>
    public readonly nint Target;

    /// <summary>
    /// Bit of <see cref="Target"/> that Rust sets in an exception's sink while its backtrace capture is on: write
    /// the stack trace too, after the text. Never set by a taskferry-core that predates it.
    /// </summary>
    private const nint WantsStackTrace = 1;

    /// <summary>Rust's <c>write(target, chars, len)</c>: replaces the string with a copy of the characters.</summary>
    public readonly delegate* unmanaged[Cdecl]<nint, char*, nuint, void> Write;

    /// <summary>Copies <paramref name="value"/> into the sink (the value of a <c>Func&lt;.., string&gt;</c>).</summary>
    /// <exception cref="InvalidOperationException"><paramref name="value"/> is null (Rust strings cannot be).</exception>
    public static void Set(FfiStringSink* sink, string? value)
    {
        if (value is null)
            throw new InvalidOperationException("a delegate passed to Rust as Func<.., string> returned null");
        fixed (char* chars = value)
        {
            // SAFETY: `sink` is the live sink Rust passed for this call; `chars` is pinned for the
            // write, which copies it before returning.
            sink->Write(sink->Target, chars, (nuint)value.Length);
        }
    }

    /// <summary>
    /// Writes every string of <paramref name="values"/>, in order, into a Rust <c>Vec&lt;String&gt;</c> sink (the
    /// value of a <c>Func&lt;.., string[]&gt;</c>; that sink's <see cref="Write"/> appends).
    /// </summary>
    /// <exception cref="InvalidOperationException"><paramref name="values"/> or one of its strings is null.</exception>
    public static void SetAll(FfiStringSink* sink, string[]? values)
    {
        if (values is null)
            throw new InvalidOperationException("a delegate passed to Rust as Func<.., string[]> returned null");
        foreach (string? value in values)
        {
            if (value is null)
                throw new InvalidOperationException("a delegate passed to Rust as Func<.., string[]> returned an array holding null");
            Set(sink, value);
        }
    }

    /// <summary>
    /// Writes <c>"&lt;exception type&gt;: &lt;message&gt;"</c> into the sink, then the stack trace if Rust wants it
    /// (<see cref="RustLibrary.SetBacktraceCapture"/>), and returns 1 (the trampoline's "threw" status). Never
    /// throws: generated trampolines call it from their <c>catch</c> block.
    /// </summary>
    public static byte SetException(FfiStringSink* sink, Exception exception)
    {
        string text;
        try
        {
            text = $"{exception.GetType().FullName}: {exception.Message}";
        }
        catch
        {
            text = exception.GetType().FullName ?? "exception";
        }
        try
        {
            Set(sink, text);
            if ((sink->Target & WantsStackTrace) != 0 && exception.StackTrace is { } trace) Set(sink, trace);
        }
        catch
        {
            // Nothing may unwind into Rust; Rust still sees the failure (status 1), without what was not written.
        }
        return 1;
    }
}
