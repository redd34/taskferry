using System.ComponentModel;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;

namespace Taskferry.Runtime;

/// <summary>
/// .NET delegates passed to Rust <c>Callback&lt;A&gt;</c> parameters. Generated bindings call
/// <see cref="Alloc"/> for each delegate argument and pass Rust the handle, a generated
/// <c>[UnmanagedCallersOnly]</c> trampoline for the argument shape, and <see cref="Release"/>.
/// Rust owns the handle from then on and releases it exactly once, when its last clone of the
/// callback is dropped. Releases that arrive after <see cref="AppDomain.ProcessExit"/> are skipped.
/// </summary>
/// <remarks>
/// <para>Threads: Rust calls the delegate synchronously on whichever thread it is running on: a
/// Tokio worker, a blocking-pool thread, or the .NET thread inside a synchronous call. Delegates
/// must be thread-safe and should return quickly; a delegate that blocks also blocks that Rust
/// thread (and a blocked Tokio worker delays other Rust tasks).</para>
/// <para>Exceptions: an exception thrown by an <c>Action</c> (Rust <c>Callback&lt;A&gt;</c>) never propagates
/// into Rust. The trampoline catches it and raises <see cref="UnhandledException"/> (or writes it to standard
/// error when nothing is subscribed); the Rust call then returns normally. A <c>Func</c> (Rust <c>Func&lt;A, R&gt;</c>)
/// exception is returned to Rust as an error instead, and is not raised here.</para>
/// <para>Async delegates (Rust <c>AsyncFunc&lt;A, R&gt;</c>, C# <c>Func&lt;.., CancellationToken, ValueTask&lt;R&gt;&gt;</c>)
/// are started on the Rust thread that calls them and complete on whichever .NET thread finishes their task; see
/// <see cref="CompleteAsyncCall{T}"/>.</para>
/// </remarks>
public static unsafe partial class RustCallbacks
{
    private static long s_live;
    private static volatile bool s_shutdown;

    static RustCallbacks()
    {
        // Rust may release a delegate it still holds (in a Rust object, a Tokio task, a static)
        // while the process exits; from then on releases are skipped (B17).
        AppDomain.CurrentDomain.ProcessExit += (_, _) => s_shutdown = true;
    }

    /// <summary>
    /// True once <see cref="AppDomain.ProcessExit"/> has been raised. From then on <see cref="Release"/>
    /// leaves the handle alone (the process is exiting; nothing is leaked for long) instead of
    /// touching runtime state that may be torn down, and generated trampolines no longer run
    /// delegates: an <c>Action</c> call returns at once, a <c>Func</c> call returns an error to Rust
    /// (see <see cref="RefuseAfterExit(FfiStringSink*)"/>). Settable by tests.
    /// </summary>
    [EditorBrowsable(EditorBrowsableState.Never)]
    public static bool ShutdownStarted
    {
        get => s_shutdown;
        internal set => s_shutdown = value;
    }

    /// <summary>Message of the error a <c>Func</c> trampoline returns to Rust after <see cref="ShutdownStarted"/>.</summary>
    [EditorBrowsable(EditorBrowsableState.Never)]
    public const string ProcessExitingMessage = "the .NET process is exiting; the delegate was not called";

    /// <summary>
    /// Writes <see cref="ProcessExitingMessage"/> into <paramref name="error"/> and returns 1 (the
    /// trampoline's "threw" status). Never throws: generated <c>Func</c> trampolines call it in place of
    /// the delegate once <see cref="ShutdownStarted"/> is set.
    /// </summary>
    [EditorBrowsable(EditorBrowsableState.Never)]
    public static byte RefuseAfterExit(FfiStringSink* error)
    {
        try
        {
            FfiStringSink.Set(error, ProcessExitingMessage);
        }
        catch
        {
            // Nothing may unwind into Rust; Rust still sees the failure (status 1), without text.
        }
        return 1;
    }

    /// <summary>Delegates currently held by Rust (leak diagnostics).</summary>
    public static long LiveCallbacks => Interlocked.Read(ref s_live);

    /// <summary>
    /// Raised, on the thread that called the delegate, for every exception a delegate threw while
    /// Rust called it. <see cref="UnhandledExceptionEventArgs.IsTerminating"/> is always false.
    /// Exceptions thrown by handlers are ignored.
    /// </summary>
    public static event UnhandledExceptionEventHandler? UnhandledException;

    /// <summary>Rust's release function for handles from <see cref="Alloc"/>.</summary>
    [EditorBrowsable(EditorBrowsableState.Never)]
    public static delegate* unmanaged[Cdecl]<nint, void> Release => &OnRelease;

    /// <summary>
    /// Roots <paramref name="callback"/> for Rust and returns the handle to pass as its state. The
    /// handle must be passed to Rust (which then releases it) or, if the native call never
    /// started, freed with <see cref="Free"/>.
    /// </summary>
    [EditorBrowsable(EditorBrowsableState.Never)]
    public static nint Alloc(Delegate callback)
    {
        ArgumentNullException.ThrowIfNull(callback);
        nint state = GCHandle.ToIntPtr(GCHandle.Alloc(callback));
        Interlocked.Increment(ref s_live);
        return state;
    }

    /// <summary>Frees a handle from <see cref="Alloc"/> that was never passed to Rust.</summary>
    [EditorBrowsable(EditorBrowsableState.Never)]
    public static void Free(nint state)
    {
        GCHandle.FromIntPtr(state).Free();
        Interlocked.Decrement(ref s_live);
    }

    /// <summary>The delegate behind a handle from <see cref="Alloc"/> (used by generated trampolines).</summary>
    [EditorBrowsable(EditorBrowsableState.Never)]
    public static T Target<T>(nint state) where T : Delegate => (T)GCHandle.FromIntPtr(state).Target!;

    /// <summary>Decodes a UTF-8 string Rust lends for the duration of a callback.</summary>
    [EditorBrowsable(EditorBrowsableState.Never)]
    public static string Utf8(FfiReadOnlySlice value) =>
        // SAFETY: Rust passes a valid UTF-8 buffer of Len bytes, alive until the callback returns.
        value.Len == 0 ? "" : Encoding.UTF8.GetString((byte*)value.Ptr, checked((int)value.Len));

    /// <summary>
    /// Reports an exception a delegate threw while Rust called it. Never throws: generated
    /// trampolines call it from their <c>catch</c> block, inside an <c>[UnmanagedCallersOnly]</c> method.
    /// </summary>
    [EditorBrowsable(EditorBrowsableState.Never)]
    public static void OnUnhandledException(Exception exception)
    {
        try
        {
            if (UnhandledException is { } handler)
            {
                handler(typeof(RustCallbacks), new UnhandledExceptionEventArgs(exception, isTerminating: false));
            }
            else
            {
                Console.Error.WriteLine($"Taskferry: unhandled exception in a .NET callback called from Rust: {exception}");
            }
        }
        catch
        {
            // Nothing may unwind into Rust.
        }
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static void OnRelease(nint state)
    {
        if (s_shutdown) return;
        try
        {
            // SAFETY: `state` came from Alloc and Rust releases it exactly once.
            Free(state);
        }
        catch (Exception e)
        {
            // Only a corrupted state pointer gets here; unwinding into Rust is undefined behaviour.
            Environment.FailFast($"Taskferry: invalid callback handle released by Rust: {e}", e);
        }
    }
}

/// <summary>
/// UTF-8 copy of a <c>string[]</c> argument (Rust <c>&amp;[&amp;str]</c> / <c>Vec&lt;String&gt;</c>), in one
/// native block: an array of <see cref="FfiReadOnlySlice"/> followed by the bytes. Used only during the
/// synchronous native call (async shims copy the strings before returning).
/// </summary>
[EditorBrowsable(EditorBrowsableState.Never)]
public unsafe ref struct Utf8ArrayArg
{
    private void* _block;
    private readonly int _count;

    /// <summary>Encodes <paramref name="values"/> into one native block.</summary>
    public Utf8ArrayArg(ReadOnlySpan<string> values)
    {
        int bytes = 0;
        foreach (string value in values)
        {
            ArgumentNullException.ThrowIfNull(value, nameof(values));
            bytes = checked(bytes + Encoding.UTF8.GetByteCount(value));
        }
        _count = values.Length;
        if (_count == 0) return;
        nuint head = (nuint)_count * (nuint)sizeof(FfiReadOnlySlice);
        _block = NativeMemory.Alloc(head + (nuint)bytes);
        var slices = (FfiReadOnlySlice*)_block;
        byte* next = (byte*)_block + head;
        int left = bytes;
        for (int i = 0; i < _count; i++)
        {
            // SAFETY: `left` bytes remain in the block after `next`; GetBytes writes at most the
            // byte count measured above for this string.
            int written = Encoding.UTF8.GetBytes(values[i], new Span<byte>(next, left));
            slices[i] = new FfiReadOnlySlice(next, written);
            next += written;
            left -= written;
        }
    }

    /// <summary>The array as Rust receives it.</summary>
    public readonly FfiReadOnlySlice Slice => new(_block, _count);

    /// <summary>Frees the block; call after the native call returned.</summary>
    public void Dispose()
    {
        if (_block != null) NativeMemory.Free(_block);
        _block = null;
    }
}
