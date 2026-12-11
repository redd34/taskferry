using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Threading.Tasks.Sources;

namespace Taskferry.Runtime;

/// <summary>
/// Pull-based cursor over a Rust <c>Stream</c>. Each <see cref="MoveNextAsync"/> asks Rust
/// for exactly one item (backpressure); <see cref="DisposeAsync"/> drops the Rust stream
/// immediately. No <see cref="Task"/> is allocated per item (reusable <see cref="IValueTaskSource{T}"/>),
/// and one GCHandle serves every pull. An item the stream already has ready is delivered
/// synchronously (Rust polls it on the calling thread), so <see cref="MoveNextAsync"/> often
/// returns a completed <see cref="ValueTask{T}"/>. Like any enumerator, it must not be used concurrently.
/// </summary>
public sealed unsafe class RustAsyncEnumerator<TNative, T, TConv> : RustStreamEnumerator<T>
    where TNative : unmanaged
    where TConv : IFfiConverter<TNative, T>
{
    /// <param name="cursor">Pointer returned by a generated stream-open shim; ownership is taken.</param>
    public RustAsyncEnumerator(RustLibrary library, nint cursor, CancellationToken cancellationToken)
        : base(library, cursor, cancellationToken) { }

    private protected override void Pull() => Cursor.Next(this);

    private protected override Exception? Deliver(void* outcome, bool disposed, out bool hasItem)
    {
        // SAFETY: Rust passes a pointer to a live FfiOutcome<TNative> for the
        // duration of the callback; we copy it out before returning.
        FfiOutcome<TNative> result = *(FfiOutcome<TNative>*)outcome;
        hasItem = result.IsOk != 0;
        if (disposed)
        {
            // Nobody will read Current any more: return the item (or error message) to Rust.
            if (hasItem) FreeNative(ref result.Value);
            else result.Err.Free();
            hasItem = false;
            return null;
        }
        if (hasItem) Current = TConv.Convert(result.Value);
        else if (result.Err.Code != (int)RustErrorCode.EndOfStream) return result.Err.ToException(CancellationToken);
        else result.Err.Free();
        return null;
    }
}

/// <summary>
/// <see cref="RustAsyncEnumerator{TNative, T, TConv}"/> that moves several items per native round
/// trip into a native buffer; <see cref="RustStreamEnumerator{T}.MoveNextAsync"/> serves buffered
/// items without calling Rust. A pull waits only for its first item; the rest are items the stream
/// already had ready (bounded prefetch, so backpressure still holds).
/// </summary>
/// <remarks>
/// A buffered item stays a native value, owned by this enumerator, until <see cref="RustStreamEnumerator{T}.MoveNextAsync"/>
/// converts it (a <c>String</c> is decoded and freed then, a <c>Vec</c> becomes its own
/// <see cref="System.Buffers.IMemoryOwner{T}"/>). Items still buffered at <see cref="RustStreamEnumerator{T}.DisposeAsync"/>
/// (an early break, cancellation or an error) are returned to Rust unconverted; an exported object is
/// wrapped and disposed, releasing its strong reference.
/// </remarks>
public sealed unsafe class RustBatchAsyncEnumerator<TNative, T, TConv> : RustStreamEnumerator<T>
    where TNative : unmanaged
    where TConv : IFfiConverter<TNative, T>
{
    /// <summary>Most items per native pull: 64 for plain values, 16 for items that own Rust memory
    /// (strings, vectors, exported objects), which bounds how much a fast producer can have prefetched.</summary>
    public static int BatchSize { get; } = OwnsMemory<TNative>() || IsObject<T>() ? 16 : 64;

    private TNative* _buffer;
    private int _index, _count;

    /// <param name="cursor">Pointer returned by a generated stream-open shim; ownership is taken.</param>
    public RustBatchAsyncEnumerator(RustLibrary library, nint cursor, CancellationToken cancellationToken)
        : base(library, cursor, cancellationToken)
        => _buffer = (TNative*)NativeMemory.Alloc((nuint)BatchSize, (nuint)sizeof(TNative));

    private protected override bool TryBuffered(out Exception? error)
    {
        error = null;
        if (_index == _count) return false;
        // The slot is consumed before converting: a converter owns its input even when it throws.
        // SAFETY: items [_index, _count) were written by the last completed pull and not yet consumed.
        ref TNative item = ref _buffer[_index++];
        // Plain values cannot fail to convert: no exception handling on that path (JIT-time constant).
        if (!OwnsMemory<TNative>())
        {
            Current = TConv.Convert(item);
            return true;
        }
        try
        {
            Current = TConv.Convert(item);
        }
        catch (Exception e)
        {
            error = e;
        }
        return true;
    }

    private protected override void Pull() => Cursor.NextBatch(this, _buffer, BatchSize);

    private protected override Exception? Deliver(void* outcome, bool disposed, out bool hasItem)
    {
        // SAFETY: a batch pull resolves an FfiOutcome<usize>, live for the callback. Read through
        // the pointer: the 104-byte error part is only touched when the pull failed.
        var result = (FfiOutcome<nuint>*)outcome;
        hasItem = false;
        if (result->IsOk != 0)
        {
            int count = checked((int)result->Value);
            if (disposed)
            {
                // Nobody will read these items: return them to Rust.
                // SAFETY: Rust wrote `count` items before the callback; none was handed out.
                FreeItems(0, count);
                return null;
            }
            // Recorded before converting, so a throwing converter leaves the rest for later pulls / dispose.
            (_index, _count) = (1, count);
            hasItem = true;
            // SAFETY: Rust wrote `_count >= 1` items before the callback.
            Current = TConv.Convert(_buffer[0]);
            return null;
        }
        if (disposed || result->Err.Code == (int)RustErrorCode.EndOfStream)
        {
            result->Err.Free();
            return null;
        }
        return result->Err.ToException(CancellationToken);
    }

    private void FreeItems(int from, int to)
    {
        for (int i = from; i < to; i++) Discard<TNative, T, TConv>(ref _buffer[i]);
    }

    private protected override void ReleaseUnmanaged()
    {
        base.ReleaseUnmanaged();
        if (_buffer == null) return;
        // SAFETY: [_index, _count) are unconsumed items this enumerator owns; no pull is in flight.
        (int from, int to) = (_index, _count);
        _index = _count = 0;
        try
        {
            FreeItems(from, to);
        }
        finally
        {
            NativeMemory.Free(_buffer);
            _buffer = null;
        }
    }
}

/// <summary>Shared pull / dispose state machine of the stream enumerators.</summary>
public abstract unsafe class RustStreamEnumerator<T> : RustCallContext, IAsyncEnumerator<T>, IValueTaskSource<bool>
{
    // _state values. Native resources (GCHandle, buffers) are freed by the transition into Disposed.
    private const int Idle = 0, Pulling = 1, Disposed = 2, DisposedWhilePulling = 3;

    private readonly CancellationTokenRegistration _registration;
    // RunContinuationsAsynchronously: never run .NET continuations on a Tokio worker.
    private ManualResetValueTaskSourceCore<bool> _source = new() { RunContinuationsAsynchronously = true };
    private int _state;

    private protected RustStreamEnumerator(RustLibrary library, nint cursor, CancellationToken cancellationToken)
    {
        Cursor = new RustStreamCursor(library, cursor);
        CancellationToken = cancellationToken;
        _registration = cancellationToken.UnsafeRegister(static s => ((RustStreamCursor)s!).Cancel(), Cursor);
    }

    private protected RustStreamCursor Cursor { get; }

    private protected CancellationToken CancellationToken { get; }

    public T Current { get; private protected set; } = default!;

    /// <summary>Serves an already-fetched item without a native call; a conversion failure is
    /// returned in <paramref name="error"/> (the item is consumed either way).</summary>
    private protected virtual bool TryBuffered(out Exception? error)
    {
        error = null;
        return false;
    }

    /// <summary>Starts one native pull (exactly one callback follows unless this throws).</summary>
    private protected abstract void Pull();

    /// <summary>Converts the outcome (or frees it when <paramref name="disposed"/>); returns the error to report.</summary>
    private protected abstract Exception? Deliver(void* outcome, bool disposed, out bool hasItem);

    /// <exception cref="InvalidOperationException">A previous <see cref="MoveNextAsync"/> has not completed.</exception>
    public ValueTask<bool> MoveNextAsync()
    {
        // A second pull would Reset the source under the first one, and the first completion's
        // SetResult would then throw inside the native callback.
        switch (Interlocked.CompareExchange(ref _state, Pulling, Idle))
        {
            case Idle: break;
            case Pulling: throw new InvalidOperationException("MoveNextAsync was called while a previous call is still in progress.");
            default: throw new ObjectDisposedException(GetType().Name);
        }
        if (TryBuffered(out Exception? error))
        {
            Volatile.Write(ref _state, Idle);
            return error is null ? new ValueTask<bool>(true) : ValueTask.FromException<bool>(error);
        }
        try
        {
            _source.Reset();
            // May complete synchronously: the callback can run before Pull returns.
            Pull();
        }
        catch
        {
            // No pull was started (e.g. disposed cursor): no callback will come.
            Interlocked.CompareExchange(ref _state, Idle, Pulling);
            throw;
        }
        return new ValueTask<bool>(this, _source.Version);
    }

    private protected sealed override void Complete(void* outcome)
    {
        // Pulling -> Idle; or, if disposed meanwhile, finish the disposal this pull deferred.
        int state = Interlocked.CompareExchange(ref _state, Idle, Pulling);
        bool disposed = state != Pulling;
        bool hasItem = false;
        Exception? error;
        try
        {
            error = Deliver(outcome, disposed, out hasItem);
        }
        catch (Exception e)
        {
            // Nothing may escape into Rust.
            error = e;
        }
        if (state == DisposedWhilePulling && Interlocked.CompareExchange(ref _state, Disposed, DisposedWhilePulling) == DisposedWhilePulling)
        {
            // OnComplete no longer touches the handle once Complete runs; Rust is done with buffers.
            ReleaseUnmanaged();
            GC.SuppressFinalize(this);
        }
        try
        {
            if (error is null) _source.SetResult(hasItem);
            else _source.SetException(error);
        }
        catch (InvalidOperationException)
        {
            // The source was reset by a misbehaving concurrent caller; the result has nowhere to go.
        }
    }

    public ValueTask DisposeAsync()
    {
        while (true)
        {
            int state = Volatile.Read(ref _state);
            if (state == Idle && Interlocked.CompareExchange(ref _state, Disposed, Idle) == Idle)
            {
                ReleaseUnmanaged();
                GC.SuppressFinalize(this);
                break;
            }
            // A pull is in flight: its callback releases the native resources.
            if (state == Pulling && Interlocked.CompareExchange(ref _state, DisposedWhilePulling, Pulling) == Pulling) break;
            if (state >= Disposed) return default;
        }
        _registration.Dispose();
        Cursor.Dispose();
        return default;
    }

    bool IValueTaskSource<bool>.GetResult(short token) => _source.GetResult(token);
    ValueTaskSourceStatus IValueTaskSource<bool>.GetStatus(short token) => _source.GetStatus(token);
    void IValueTaskSource<bool>.OnCompleted(Action<object?> continuation, object? state, short token, ValueTaskSourceOnCompletedFlags flags)
        => _source.OnCompleted(continuation, state, token, flags);
}

/// <summary>Owns the Rust <c>FfiStreamCursor</c>.</summary>
internal sealed unsafe class RustStreamCursor(RustLibrary library, nint cursor) : RustSafeHandle(cursor)
{
    public void Next(RustCallContext context)
    {
        bool addedRef = false;
        try
        {
            DangerousAddRef(ref addedRef); // throws ObjectDisposedException after DisposeAsync
            // SAFETY: the ref taken above keeps the cursor alive for this call;
            // Rust fires the callback exactly once for the BeginCall made here.
            library.StreamNext(handle, context.BeginCall(), RustTaskBridge.Callback);
        }
        finally
        {
            if (addedRef) DangerousRelease();
        }
    }

    public void NextBatch<T>(RustCallContext context, T* buffer, int max) where T : unmanaged
    {
        bool addedRef = false;
        try
        {
            DangerousAddRef(ref addedRef);
            // SAFETY: as in Next; `buffer` holds `max` items and the enumerator neither reads nor
            // frees it until the callback has fired.
            library.StreamNextBatch(handle, buffer, (nuint)max, context.BeginCall(), RustTaskBridge.Callback);
        }
        finally
        {
            if (addedRef) DangerousRelease();
        }
    }

    public void Cancel()
    {
        bool addedRef = false;
        try
        {
            DangerousAddRef(ref addedRef);
            // SAFETY: the ref taken above keeps the cursor alive for this call.
            library.StreamCancel(handle);
        }
        catch (ObjectDisposedException)
        {
            // Already disposed: the stream is gone, nothing to cancel.
        }
        finally
        {
            if (addedRef) DangerousRelease();
        }
    }

    protected override bool ReleaseHandle()
    {
        // SAFETY: runs exactly once, after every AddRef'd user has finished.
        library.StreamFree(handle);
        return true;
    }
}
