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
            else result.Err.Message.Free();
            hasItem = false;
            return null;
        }
        if (hasItem) Current = TConv.Convert(result.Value);
        else if (result.Err.Code != (int)RustErrorCode.EndOfStream) return result.Err.ToException(CancellationToken);
        else result.Err.Message.Free();
        return null;
    }
}

/// <summary>
/// <see cref="RustAsyncEnumerator{TNative, T, TConv}"/> for primitive items: each native round
/// trip moves up to <see cref="BatchSize"/> items into a native buffer, and
/// <see cref="RustStreamEnumerator{T}.MoveNextAsync"/> serves buffered items without calling Rust.
/// A pull waits only for its first item; the rest are items the stream already had ready
/// (bounded prefetch, so backpressure still holds).
/// </summary>
public sealed unsafe class RustBatchAsyncEnumerator<T> : RustStreamEnumerator<T> where T : unmanaged
{
    public const int BatchSize = 64;

    private T* _buffer;
    private int _index, _count;

    /// <param name="cursor">Pointer returned by a generated stream-open shim; ownership is taken.</param>
    public RustBatchAsyncEnumerator(RustLibrary library, nint cursor, CancellationToken cancellationToken)
        : base(library, cursor, cancellationToken)
        => _buffer = (T*)NativeMemory.Alloc(BatchSize, (nuint)sizeof(T));

    private protected override bool TryBuffered()
    {
        if (_index == _count) return false;
        // SAFETY: items [0, _count) were written by the last completed pull.
        Current = _buffer[_index++];
        return true;
    }

    private protected override void Pull() => Cursor.NextBatch(this, _buffer, BatchSize);

    private protected override Exception? Deliver(void* outcome, bool disposed, out bool hasItem)
    {
        // SAFETY: a batch pull resolves an FfiOutcome<usize>, live for the callback.
        FfiOutcome<nuint> result = *(FfiOutcome<nuint>*)outcome;
        hasItem = result.IsOk != 0 && !disposed;
        if (result.IsOk != 0)
        {
            if (disposed) return null; // primitives: nothing to free
            _count = checked((int)result.Value);
            _index = 1;
            // SAFETY: Rust wrote `_count >= 1` items before the callback.
            Current = _buffer[0];
            return null;
        }
        if (disposed || result.Err.Code == (int)RustErrorCode.EndOfStream)
        {
            result.Err.Message.Free();
            return null;
        }
        return result.Err.ToException(CancellationToken);
    }

    private protected override void ReleaseUnmanaged()
    {
        base.ReleaseUnmanaged();
        NativeMemory.Free(_buffer);
        _buffer = null;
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

    /// <summary>Serves an already-fetched item without a native call.</summary>
    private protected virtual bool TryBuffered() => false;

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
        if (TryBuffered())
        {
            Volatile.Write(ref _state, Idle);
            return new ValueTask<bool>(true);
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
