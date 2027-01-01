using System.ComponentModel;
using System.Buffers;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading.Tasks.Sources;

namespace Taskferry.Runtime;

// The types in this file exist for generated bindings; members that mirror a Rust field or implement an
// interface member one to one carry no XML comment of their own.
#pragma warning disable CS1591

/// <summary>Mirror of Rust <c>FfiOutcome&lt;T&gt;</c>.</summary>
[StructLayout(LayoutKind.Sequential)]
[EditorBrowsable(EditorBrowsableState.Never)]
public struct FfiOutcome<T> where T : unmanaged
{
    public byte IsOk;
    public T Value;
    /// <summary>Written by Rust only when <see cref="IsOk"/> is 0; left uninitialised on success, so interpret it only on failure.</summary>
    public FfiError Err;

    /// <summary>Returns the value or throws the marshaled error. Call at most once.</summary>
    public readonly T Unwrap() => IsOk != 0 ? Value : throw Err.ToException();
}

/// <summary>Converts a C-ABI value into its managed representation (statically dispatched).</summary>
[EditorBrowsable(EditorBrowsableState.Never)]
public interface IFfiConverter<TNative, T> where TNative : unmanaged
{
    static abstract T Convert(TNative value);
}

[EditorBrowsable(EditorBrowsableState.Never)]
public readonly struct IdentityConverter<T> : IFfiConverter<T, T> where T : unmanaged
{
    public static T Convert(T value) => value;
}

[EditorBrowsable(EditorBrowsableState.Never)]
public readonly struct BoolConverter : IFfiConverter<byte, bool>
{
    public static bool Convert(byte value) => value != 0;
}

/// <summary>Decodes a Rust <c>String</c> and immediately frees it.</summary>
[EditorBrowsable(EditorBrowsableState.Never)]
public readonly unsafe struct StringConverter : IFfiConverter<FfiOwnedSlice, string>
{
    public static string Convert(FfiOwnedSlice value)
    {
        try
        {
            // SAFETY: Rust-owned UTF-8 buffer, valid until Free() below.
            return Encoding.UTF8.GetString((byte*)value.Ptr, checked((int)value.Len));
        }
        finally
        {
            value.Free();
        }
    }
}

/// <summary>Wraps a Rust <c>Vec&lt;T&gt;</c> as zero-copy <see cref="IMemoryOwner{T}"/>.</summary>
[EditorBrowsable(EditorBrowsableState.Never)]
public readonly struct OwnedSliceConverter<T> : IFfiConverter<FfiOwnedSlice, IMemoryOwner<T>> where T : unmanaged
{
    public static IMemoryOwner<T> Convert(FfiOwnedSlice value) => new RustMemoryManager<T>(value);
}

/// <summary>
/// An object Rust calls back through <see cref="RustTaskBridge.Callback"/>, exactly once per
/// <see cref="BeginCall"/>. Only this assembly can derive from it: <c>Complete</c> runs inside an
/// <c>[UnmanagedCallersOnly]</c> callback, where an escaping exception kills the process.
/// </summary>
/// <remarks>
/// Each context owns one long-lived <see cref="GCHandle"/>, reused for every call it makes.
/// Its target is set only while Rust holds it (from <see cref="BeginCall"/> to the callback),
/// so an idle context that is dropped is collectable; the finalizer then frees the handle.
/// </remarks>
[EditorBrowsable(EditorBrowsableState.Never)]
public abstract unsafe class RustCallContext
{
    internal static long s_liveHandles;

    private GCHandle _handle;

    private protected RustCallContext() { }

    /// <summary>
    /// Returns the GCHandle passed to Rust as <c>state</c> for one call. Every value returned
    /// MUST be handed to Rust, which guarantees exactly one callback for it.
    /// </summary>
    public nint BeginCall()
    {
        if (_handle.IsAllocated) _handle.Target = this;
        else _handle = GCHandle.Alloc(this, GCHandleType.Normal);
        Interlocked.Increment(ref s_liveHandles);
        return GCHandle.ToIntPtr(_handle);
    }

    /// <summary>Frees the handle. Only when no call is in flight and none will start.</summary>
    private protected void FreeHandle()
    {
        if (_handle.IsAllocated) _handle.Free();
        _handle = default;
    }

    /// <summary>Frees native resources owned by an idle context (finalizer / pool trim).</summary>
    private protected virtual void ReleaseUnmanaged() => FreeHandle();

    // Reachable only while idle (in flight, the handle target roots the context).
    ~RustCallContext() => ReleaseUnmanaged();

    /// <summary>Handles the outcome. Runs on a Tokio worker or, for a call that completed
    /// inline, on the calling thread. Must not throw or block.</summary>
    private protected abstract void Complete(void* outcome);

    internal void InvokeComplete(void* outcome) => Complete(outcome);

    /// <summary>Whether a <typeparamref name="TNative"/> value owns Rust memory (see <see cref="FreeNative"/>).</summary>
    private protected static bool OwnsMemory<TNative>() where TNative : unmanaged =>
        typeof(TNative) == typeof(FfiOwnedSlice) || typeof(TNative) == typeof(FfiOption<FfiOwnedSlice>);

    /// <summary>Whether <typeparamref name="T"/> is an exported object wrapper (also an optional one).</summary>
    private protected static bool IsObject<T>() => typeof(RustSafeHandle).IsAssignableFrom(typeof(T));

    /// <summary>Releases a native value that will not be delivered (a result nobody receives, a prefetched stream item).</summary>
    private protected static void Discard<TNative, T, TConv>(ref TNative value)
        where TNative : unmanaged
        where TConv : IFfiConverter<TNative, T>
    {
        // An exported object (or `Option` of one): its handle is a strong reference that only the
        // generated wrapper knows how to release, so wrap it and dispose it. (A `Vec<Arc<T>>` slice
        // releases its handles itself when freed.)
        if (IsObject<T>()) (TConv.Convert(value) as IDisposable)?.Dispose();
        else FreeNative(ref value);
    }

    /// <summary>Returns a Rust-owned native value to Rust without converting it.</summary>
    private protected static void FreeNative<TNative>(ref TNative value) where TNative : unmanaged
    {
        // FfiOwnedSlice is the only C-ABI value that owns memory; the check is a JIT-time constant.
        if (typeof(TNative) == typeof(FfiOwnedSlice)) Unsafe.As<TNative, FfiOwnedSlice>(ref value).Free();
        else if (typeof(TNative) == typeof(FfiOption<FfiOwnedSlice>))
        {
            ref var option = ref Unsafe.As<TNative, FfiOption<FfiOwnedSlice>>(ref value);
            if (option.HasValue != 0) option.Value.Free();
        }
    }
}

/// <summary>
/// Entry points of generated async bindings, and the settings of the pool of call contexts they share
/// (<see cref="MaxPooledContexts"/>; see docs/CONFIGURATION.md).
/// </summary>
public static unsafe class RustTaskBridge
{
    /// <summary>Same as <see cref="RustDiagnostics.LiveHandles"/>.</summary>
    public static long LiveHandles => RustDiagnostics.LiveHandles;

    internal static volatile int s_maxPooledContexts = ConfiguredMaxPooledContexts();

    /// <summary>
    /// Most idle async call contexts kept per async signature (generic instantiation) for reuse.
    /// A call beyond that many in flight at once allocates a context (about 190 B plus a
    /// <c>GCHandle</c>) that is discarded when it completes. Pools grow on demand up to this
    /// bound; lowering it releases the idle contexts above the new bound at once.
    /// Default: <see cref="DefaultMaxPooledContexts"/> (1024). A pool only holds as many contexts as
    /// were in flight at once, so the bound costs nothing until that concurrency is reached;
    /// at the bound it retains about 0.2 MB per signature (0.7 MB once string arguments were passed).
    /// Overridden by the
    /// AppContext data / runtimeconfig property <c>Taskferry.MaxPooledContexts</c> or the
    /// environment variable <c>TASKFERRY_MAX_POOLED_CONTEXTS</c>. Takes effect immediately.
    /// </summary>
    public static int MaxPooledContexts
    {
        get => s_maxPooledContexts;
        set
        {
            ArgumentOutOfRangeException.ThrowIfNegative(value);
            s_maxPooledContexts = value;
            Action<int>[] pools;
            lock (s_pools) pools = s_pools.ToArray();
            foreach (Action<int> trim in pools) trim(value);
        }
    }

    /// <summary>Trim functions of every context pool created so far (one per async signature).</summary>
    private static readonly List<Action<int>> s_pools = new();

    /// <summary>Registers a pool's trim function, called with the new bound whenever <see cref="MaxPooledContexts"/> is set.</summary>
    internal static bool RegisterPool(Action<int> trim)
    {
        lock (s_pools) s_pools.Add(trim);
        return true;
    }

    /// <summary>The default of <see cref="MaxPooledContexts"/>.</summary>
    public const int DefaultMaxPooledContexts = 1024;

    private static int ConfiguredMaxPooledContexts()
    {
        object? configured = AppContext.GetData("Taskferry.MaxPooledContexts")
            ?? Environment.GetEnvironmentVariable("TASKFERRY_MAX_POOLED_CONTEXTS");
        return configured switch
        {
            int n when n >= 0 => n,
            string text when int.TryParse(text, out int n) && n >= 0 => n,
            _ => DefaultMaxPooledContexts,
        };
    }

    /// <summary>The single completion callback for all tasks and stream pulls.</summary>
    [EditorBrowsable(EditorBrowsableState.Never)]
    public static delegate* unmanaged[Cdecl]<nint, void*, void> Callback => &OnComplete;

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static void OnComplete(nint state, void* outcome)
    {
        try
        {
            // SAFETY: `state` is a context's GCHandle from BeginCall, whose target is that
            // context until here; Rust's CompletionGuard fires exactly once per BeginCall.
            GCHandle handle = GCHandle.FromIntPtr(state);
            var context = (RustCallContext)handle.Target!;
            // Rust is done with the handle: unroot the context (the handle is reused by its next call).
            handle.Target = null;
            Interlocked.Decrement(ref RustCallContext.s_liveHandles);
            context.InvokeComplete(outcome);
        }
        catch (Exception e)
        {
            // Every Complete catches everything, so reaching this is a runtime bug or a corrupted
            // state pointer. Unwinding into Rust is undefined behaviour: fail with a clear message.
            Environment.FailFast($"Taskferry: unhandled exception in the Rust completion callback: {e}", e);
        }
    }
}

/// <summary>UTF-8 copy of a <see cref="string"/> argument used only during a synchronous native call.</summary>
/// <remarks>Generated code passes a <c>stackalloc</c> buffer of <see cref="StackBytes"/> bytes;
/// longer strings are encoded into an <see cref="ArrayPool{T}"/> array returned by <see cref="Dispose"/>.</remarks>
[EditorBrowsable(EditorBrowsableState.Never)]
public ref struct Utf8Arg
{
    /// <summary>Strings up to this many UTF-16 chars are encoded on the stack (at most 512 bytes).</summary>
    private const int MaxStackChars = 512 / 3 - 1;

    private byte[]? _rented;
    private readonly Span<byte> _bytes;

    /// <summary>Stack bytes to reserve for <paramref name="value"/>: enough for any encoding of it, or 0.</summary>
    public static int StackBytes(string? value) =>
        value is { Length: <= MaxStackChars } ? Encoding.UTF8.GetMaxByteCount(value.Length) : 0;

    public Utf8Arg(string value, Span<byte> stack)
    {
        ArgumentNullException.ThrowIfNull(value);
        Span<byte> buffer = stack.Length >= Encoding.UTF8.GetMaxByteCount(value.Length)
            ? stack
            : _rented = ArrayPool<byte>.Shared.Rent(Encoding.UTF8.GetByteCount(value));
        _bytes = buffer[..Encoding.UTF8.GetBytes(value, buffer)];
    }

    public readonly ReadOnlySpan<byte> Bytes => _bytes;

    public readonly int Length => _bytes.Length;

    public void Dispose()
    {
        if (_rented is { } rented) ArrayPool<byte>.Shared.Return(rented);
        _rented = null;
    }
}

/// <summary>
/// State of one async Rust call, pooled and reused: the <see cref="IValueTaskSource{T}"/> that
/// generated methods return as <see cref="ValueTask{T}"/>, the pinned inputs (released only
/// once Rust is done with them) and the cancellation bridge.
/// </summary>
/// <remarks>
/// <para>Life cycle: <see cref="Rent"/> → <see cref="Pin{TElement}"/> / <see cref="PinUtf8"/> →
/// native call with <see cref="RustCallContext.BeginCall"/> → <see cref="Start"/> (or
/// <see cref="Abort"/> if the native call never started) → callback → the awaiter's
/// <c>GetResult</c>, which returns the context to a bounded pool. Awaiting the
/// <see cref="ValueTask{T}"/> twice throws <see cref="InvalidOperationException"/> (the
/// version token no longer matches); it never observes another caller's result.</para>
/// <para>Cancellation: when the token can be cancelled the native call receives a pointer to
/// a local slot, into which Rust writes a <c>CancelCell</c> reference owned by .NET. The
/// registration callback calls <c>taskferry_cancel_cell_cancel</c>. The registration is
/// disposed and the cell released by whichever of <see cref="Start"/> and the completion
/// callback finishes last (<c>_parties</c>), so a cancel racing with completion always sees a
/// live cell, and the cell is released exactly once.</para>
/// </remarks>
[EditorBrowsable(EditorBrowsableState.Never)]
public sealed unsafe class RustTaskContext<TNative, T, TConv> : RustCallContext, IValueTaskSource<T>, IValueTaskSource
    where TNative : unmanaged
    where TConv : IFfiConverter<TNative, T>
{
    // Lock-free single slot for the common one-call-at-a-time case, then a stack under a lock
    // that grows on demand up to RustTaskBridge.MaxPooledContexts.
    private static RustTaskContext<TNative, T, TConv>? s_fast;
    private static readonly object s_poolLock = new();
    private static RustTaskContext<TNative, T, TConv>?[] s_pool = [];
    private static int s_pooled;
    private static readonly Action<object?> s_cancel = static s => ((RustTaskContext<TNative, T, TConv>)s!).CancelNative();
    // Runs with the other static initializers, before the pool is first used.
    private static readonly bool s_registered = RustTaskBridge.RegisterPool(Trim);

    /// <summary>Retained UTF-8 scratch buffer for <see cref="PinUtf8"/>.</summary>
    private const int Utf8BufferSize = 512;
    /// <summary>Not a valid (short) version.</summary>
    private const int Claimed = int.MinValue;

    // RunContinuationsAsynchronously: never run .NET continuations on a Tokio worker.
    private ManualResetValueTaskSourceCore<T> _core = new() { RunContinuationsAsynchronously = true };
    private RustLibrary _library = null!;
    private CancellationToken _cancellationToken;
    private CancellationTokenRegistration _registration;
    private nint _cell;
    private int _parties;
    /// <summary>Version a GetResult may still claim; <see cref="Claimed"/> once claimed.</summary>
    private int _claim;
    // Inline storage for the first two pins; overflow array beyond.
    private MemoryHandle _pin0, _pin1;
    private MemoryHandle[]? _morePins;
    private int _pinCount;
    // UTF-8 copies of borrowed string arguments: bump-allocated in the retained buffer, else malloc'd.
    private byte* _utf8;
    private int _utf8Used;
    private List<nint>? _utf8Overflow;

    private RustTaskContext() { }

    /// <summary>Takes a context from the pool (or creates one) for a single call.</summary>
    public static RustTaskContext<TNative, T, TConv> Rent(RustLibrary library, CancellationToken cancellationToken)
    {
        RustTaskContext<TNative, T, TConv> context = TryTake() ?? Create();
        context._library = library;
        context._cancellationToken = cancellationToken;
        context._parties = 2; // Start + completion
        context._claim = context._core.Version;
        return context;
    }

    /// <summary>Pins <paramref name="memory"/> until the call completes (or <see cref="Abort"/>).</summary>
    public FfiReadOnlySlice Pin<TElement>(ReadOnlyMemory<TElement> memory) where TElement : unmanaged
    {
        MemoryHandle pin = memory.Pin();
        switch (_pinCount)
        {
            case 0: _pin0 = pin; break;
            case 1: _pin1 = pin; break;
            default:
                _morePins ??= new MemoryHandle[2];
                if (_pinCount - 2 == _morePins.Length) Array.Resize(ref _morePins, _morePins.Length * 2);
                _morePins[_pinCount - 2] = pin;
                break;
        }
        _pinCount++;
        return new FfiReadOnlySlice(pin.Pointer, memory.Length);
    }

    /// <summary>UTF-8 copy of <paramref name="value"/> in native memory, valid until the call completes.</summary>
    public FfiReadOnlySlice PinUtf8(string value)
    {
        ArgumentNullException.ThrowIfNull(value);
        int max = Encoding.UTF8.GetMaxByteCount(value.Length);
        byte* target;
        int length;
        if (max <= Utf8BufferSize - _utf8Used)
        {
            if (_utf8 == null) _utf8 = (byte*)NativeMemory.Alloc(Utf8BufferSize);
            target = _utf8 + _utf8Used;
            // SAFETY: the `max` bytes from `target` lie inside the retained buffer.
            length = Encoding.UTF8.GetBytes(value, new Span<byte>(target, max));
            _utf8Used += length;
        }
        else
        {
            int count = Encoding.UTF8.GetByteCount(value);
            target = (byte*)NativeMemory.Alloc((nuint)Math.Max(count, 1));
            (_utf8Overflow ??= []).Add((nint)target);
            // SAFETY: freshly allocated `count` bytes, freed in Cleanup.
            length = Encoding.UTF8.GetBytes(value, new Span<byte>(target, count));
        }
        return new FfiReadOnlySlice(target, length);
    }

    /// <summary>
    /// Call after the native call returned: wires up cancellation (<paramref name="cell"/> is
    /// what Rust wrote to the cancel slot, 0 if none) and returns the token for the
    /// <see cref="ValueTask{T}"/> wrapping this context.
    /// </summary>
    public short Start(nint cell)
    {
        short version = _core.Version;
        if (cell != 0)
        {
            _cell = cell;
            try
            {
                // Fires synchronously if the token was cancelled in the meantime.
                _registration = _cancellationToken.UnsafeRegister(s_cancel, this);
            }
            finally
            {
                ReleaseParty();
            }
        }
        else
        {
            ReleaseParty();
        }
        return version;
    }

    /// <summary>
    /// Releases resources when the native call was never started. Best effort: the caller is
    /// already propagating the exception that prevented the call, so cleanup failures are dropped.
    /// </summary>
    public void Abort()
    {
        Cleanup();
        _core.Reset();
        _cancellationToken = default;
        Return(this);
    }

    private void CancelNative()
    {
        // SAFETY: .NET's reference keeps the cell alive until ReleaseCancellation, which runs
        // only after the registration (and so any running callback) has been disposed.
        _library.CancelCellCancel(_cell);
    }

    /// <summary>The last of Start / completion disposes the registration and releases the cell.</summary>
    private Exception? ReleaseParty()
    {
        if (Interlocked.Decrement(ref _parties) != 0) return null;
        Exception? error = null;
        try { _registration.Dispose(); }
        catch (Exception e) { error = e; }
        _registration = default;
        if (_cell != 0)
        {
            // SAFETY: .NET's single reference; no cancel callback can run any more.
            _library.CancelCellRelease(_cell);
            _cell = 0;
        }
        return error;
    }

    /// <summary>Releases every per-call resource even if some throw; returns the first failure.</summary>
    private Exception? Cleanup()
    {
        Exception? error = null;
        for (int i = 0; i < _pinCount; i++)
        {
            try
            {
                switch (i)
                {
                    case 0: _pin0.Dispose(); break;
                    case 1: _pin1.Dispose(); break;
                    default: _morePins![i - 2].Dispose(); _morePins[i - 2] = default; break;
                }
            }
            catch (Exception e) { error ??= e; }
        }
        _pin0 = _pin1 = default;
        _pinCount = 0;
        _utf8Used = 0;
        if (_utf8Overflow is { } overflow)
        {
            foreach (nint p in overflow) NativeMemory.Free((void*)p);
            overflow.Clear();
        }
        return error;
    }

    private protected override void Complete(void* outcome)
    {
        // SAFETY: Rust passes a pointer to a live FfiOutcome<TNative> for the duration of the
        // callback, which this method does not outlive. Read in place (never written): the
        // 104-byte error part is only touched when the call failed.
        var result = (FfiOutcome<TNative>*)outcome;
        T value = default!;
        Exception? error;
        try
        {
            // Rust has dropped the future, so the pinned inputs are no longer referenced.
            // Everything is released before the result is published: once it is, the awaiter
            // may return this context to the pool.
            error = Cleanup();
            error = ReleaseParty() ?? error;
            if (error is not null)
            {
                // E.g. a user MemoryManager.Unpin that throws: report it, and still return
                // whatever Rust handed over so nothing leaks.
                if (result->IsOk != 0) Discard<TNative, T, TConv>(ref result->Value);
                else result->Err.Free();
            }
            else if (result->IsOk != 0)
            {
                value = TConv.Convert(result->Value);
            }
            else if (result->Err.Code == (int)RustErrorCode.Cancelled
                || (result->Err.Code == (int)RustErrorCode.Aborted && _cancellationToken.IsCancellationRequested))
            {
                result->Err.Free();
                error = new TaskCanceledException(null, null, _cancellationToken);
            }
            else
            {
                error = result->Err.ToException(_cancellationToken);
            }
        }
        catch (Exception e)
        {
            // Nothing may escape into Rust.
            error = e;
        }
        if (error is null) _core.SetResult(value);
        else _core.SetException(error);
    }

    public T GetResult(short token)
    {
        // Throws for a stale token (awaited after the context was reused).
        if (_core.GetStatus(token) == ValueTaskSourceStatus.Pending)
            throw new InvalidOperationException("The operation has not completed; await the ValueTask instead of reading its result.");
        if (Interlocked.CompareExchange(ref _claim, Claimed, token) != token)
            throw new InvalidOperationException("A ValueTask returned by a Taskferry async method was awaited more than once.");
        try
        {
            return _core.GetResult(token);
        }
        finally
        {
            // Bumps the version: every outstanding copy of the ValueTask is now stale.
            _core.Reset();
            _cancellationToken = default;
            Return(this);
        }
    }

    void IValueTaskSource.GetResult(short token) => GetResult(token);

    public ValueTaskSourceStatus GetStatus(short token) => _core.GetStatus(token);

    public void OnCompleted(Action<object?> continuation, object? state, short token, ValueTaskSourceOnCompletedFlags flags)
        => _core.OnCompleted(continuation, state, token, flags);

    private protected override void ReleaseUnmanaged()
    {
        FreeHandle();
        if (_utf8 != null) NativeMemory.Free(_utf8);
        _utf8 = null;
    }

    private static RustTaskContext<TNative, T, TConv> Create()
    {
        Interlocked.Increment(ref RustDiagnostics.s_contextsAllocated);
        return new();
    }

    /// <summary>Releases the idle contexts beyond <paramref name="max"/> (the single fast slot is kept).</summary>
    private static void Trim(int max)
    {
        RustTaskContext<TNative, T, TConv>?[] surplus;
        lock (s_poolLock)
        {
            if (s_pooled <= max && s_pool.Length <= max) return;
            surplus = s_pool[Math.Min(max, s_pooled)..s_pooled];
            s_pooled = Math.Min(max, s_pooled);
            Array.Resize(ref s_pool, Math.Min(s_pool.Length, max));
        }
        foreach (RustTaskContext<TNative, T, TConv>? context in surplus)
        {
            Interlocked.Increment(ref RustDiagnostics.s_contextsTrimmed);
            context!.ReleaseUnmanaged();
            GC.SuppressFinalize(context);
        }
    }

    private static RustTaskContext<TNative, T, TConv>? TryTake()
    {
        RustTaskContext<TNative, T, TConv>? context = s_fast;
        if (context != null && Interlocked.CompareExchange(ref s_fast, null, context) == context) return context;
        if (Volatile.Read(ref s_pooled) == 0) return null; // racy pre-check: skip the lock when empty
        lock (s_poolLock)
        {
            if (s_pooled == 0) return null;
            context = s_pool[--s_pooled];
            s_pool[s_pooled] = null;
            return context;
        }
    }

    private static void Return(RustTaskContext<TNative, T, TConv> context)
    {
        if (s_fast == null && Interlocked.CompareExchange(ref s_fast, context, null) == null) return;
        int max = RustTaskBridge.s_maxPooledContexts, pooled = -1;
        lock (s_poolLock)
        {
            if (s_pooled < max)
            {
                // Grows by doubling (never past max): the slots, like the contexts, are kept.
                if (s_pooled == s_pool.Length) Array.Resize(ref s_pool, Math.Min(Math.Max(8, s_pool.Length * 2), max));
                s_pool[s_pooled] = context;
                pooled = ++s_pooled;
            }
        }
        if (pooled >= 0)
        {
            RustDiagnostics.RecordPoolCount(pooled);
            return;
        }
        // Pool full: trim.
        Interlocked.Increment(ref RustDiagnostics.s_contextsTrimmed);
        context.ReleaseUnmanaged();
        GC.SuppressFinalize(context);
    }
}
