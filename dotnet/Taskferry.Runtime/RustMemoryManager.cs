using System.ComponentModel;
using System.Buffers;
using System.Runtime.InteropServices;

namespace Taskferry.Runtime;

/// <summary>Mirror of Rust <c>FfiReadOnlySlice&lt;T&gt;</c>: pinned .NET memory lent to Rust.</summary>
[StructLayout(LayoutKind.Sequential)]
[EditorBrowsable(EditorBrowsableState.Never)]
public unsafe struct FfiReadOnlySlice
{
    /// <summary>First element; valid for the duration of the call (or until the async call completes).</summary>
    public void* Ptr;
    /// <summary>Number of elements.</summary>
    public nuint Len;

    /// <summary>A slice of <paramref name="len"/> elements at <paramref name="ptr"/>.</summary>
    public FfiReadOnlySlice(void* ptr, int len)
    {
        Ptr = ptr;
        Len = (nuint)len;
    }
}

/// <summary>
/// Mirror of Rust <c>FfiOwnedSlice&lt;T&gt;</c>: a <c>Vec&lt;T&gt;</c> whose ownership moved to .NET.
/// The layout does not depend on <c>T</c>, so one non-generic struct serves every element type.
/// </summary>
[StructLayout(LayoutKind.Sequential)]
[EditorBrowsable(EditorBrowsableState.Never)]
public unsafe struct FfiOwnedSlice
{
    /// <summary>First element, or null for a slice that owns nothing.</summary>
    public void* Ptr;
    /// <summary>Number of elements.</summary>
    public nuint Len;
    /// <summary>Capacity of the Rust allocation, in elements.</summary>
    public nuint Cap;
    /// <summary>Rust's destructor for this buffer: <c>drop_fn(ptr, len, cap)</c>.</summary>
    public delegate* unmanaged[Cdecl]<void*, nuint, nuint, void> DropFn;

    /// <summary>Returns the buffer to Rust. Must be called at most once per slice.</summary>
    public readonly void Free()
    {
        // SAFETY: (Ptr, Len, Cap, DropFn) were produced together by Rust; a null
        // Ptr means "owns nothing" and is skipped.
        if (Ptr != null) DropFn(Ptr, Len, Cap);
    }
}

/// <summary>
/// Exposes a Rust-owned buffer as <see cref="Memory{T}"/> without copying.
/// Disposing returns the buffer to Rust once every outstanding <see cref="Pin"/> is released,
/// so an async call that pinned the memory keeps it alive past <c>Dispose</c>.
/// The memory must not be used through <see cref="GetSpan"/> after <c>Dispose</c>.
/// There is no finalizer: an owner that is never disposed leaks its buffer
/// (<see cref="RustDiagnostics.TrackLeaks"/> reports where it was created).
/// </summary>
public sealed unsafe class RustMemoryManager<T> : MemoryManager<T> where T : unmanaged
{
    private readonly FfiOwnedSlice _slice;
    private int _disposed;
    // One reference for the owner plus one per outstanding pin; the buffer is freed at 0.
    private int _refs = 1;
    // Only while RustDiagnostics.TrackLeaks is on: reports this owner if it is collected undisposed.
    private readonly LeakSentinel? _sentinel;

    /// <summary>Takes ownership of <paramref name="slice"/>, a buffer of <typeparamref name="T"/> returned by Rust.</summary>
    public RustMemoryManager(FfiOwnedSlice slice)
    {
        _slice = slice;
        if (RustDiagnostics.TrackLeaks) _sentinel = new LeakSentinel(typeof(T), (long)slice.Len);
    }

    /// <summary>The Rust buffer; throws <see cref="ObjectDisposedException"/> after <c>Dispose</c>.</summary>
    public override Span<T> GetSpan()
    {
        ObjectDisposedException.ThrowIf(Volatile.Read(ref _disposed) != 0, this);
        // SAFETY: Rust guarantees Ptr is valid for Len elements of T until DropFn runs.
        return new Span<T>(_slice.Ptr, checked((int)_slice.Len));
    }

    /// <summary>Native memory never moves; a pin only defers the free until <see cref="Unpin"/>.</summary>
    public override MemoryHandle Pin(int elementIndex = 0)
    {
        ArgumentOutOfRangeException.ThrowIfGreaterThan((uint)elementIndex, _slice.Len);
        int refs;
        do
        {
            refs = Volatile.Read(ref _refs);
            // _refs == 0: already freed. A Dispose racing past this check is still safe:
            // the CAS only succeeds while the buffer is alive and then defers the free.
            ObjectDisposedException.ThrowIf(refs == 0 || Volatile.Read(ref _disposed) != 0, this);
        }
        while (Interlocked.CompareExchange(ref _refs, refs + 1, refs) != refs);
        // SAFETY: bounds checked above; the reference taken above keeps the buffer
        // alive until the returned handle calls Unpin.
        return new MemoryHandle((T*)_slice.Ptr + elementIndex, default, this);
    }

    /// <summary>Called once per <see cref="Pin"/> by <see cref="MemoryHandle.Dispose"/>.</summary>
    public override void Unpin() => Release();

    /// <summary>Returns the buffer to Rust, or defers that to the last <see cref="Unpin"/> while it is pinned. Idempotent.</summary>
    protected override void Dispose(bool disposing)
    {
        if (Interlocked.Exchange(ref _disposed, 1) != 0) return;
        _sentinel?.Disposed();
        Release();
    }

    private void Release()
    {
        int refs = Interlocked.Decrement(ref _refs);
        if (refs == 0) _slice.Free();
        else if (refs < 0) throw new InvalidOperationException("Unpin called more often than Pin.");
    }

    // Deliberately no finalizer (CA2015): a Span<T> does not keep this object alive,
    // so finalizing could free memory still in use. A forgotten Dispose leaks instead; the
    // optional LeakSentinel only reports it.
}
