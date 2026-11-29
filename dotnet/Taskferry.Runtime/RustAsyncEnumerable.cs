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
public sealed unsafe class RustAsyncEnumerator<TNative, T, TConv> : RustCallContext, IAsyncEnumerator<T>, IValueTaskSource<bool>
    where TNative : unmanaged
    where TConv : IFfiConverter<TNative, T>
{
    // _state values. The GCHandle is freed by the transition into Disposed.
    private const int Idle = 0, Pulling = 1, Disposed = 2, DisposedWhilePulling = 3;

    private readonly Cursor _cursor;
    private readonly CancellationToken _cancellationToken;
    private readonly CancellationTokenRegistration _registration;
    // RunContinuationsAsynchronously: never run .NET continuations on a Tokio worker.
    private ManualResetValueTaskSourceCore<bool> _source = new() { RunContinuationsAsynchronously = true };
    private int _state;

    /// <param name="cursor">Pointer returned by a generated stream-open shim; ownership is taken.</param>
    public RustAsyncEnumerator(RustLibrary library, nint cursor, CancellationToken cancellationToken)
    {
        _cursor = new Cursor(library, cursor);
        _cancellationToken = cancellationToken;
        _registration = cancellationToken.UnsafeRegister(static s => ((Cursor)s!).Cancel(), _cursor);
    }

    public T Current { get; private set; } = default!;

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
        try
        {
            _source.Reset();
            // May complete synchronously: the callback can run before Next returns.
            _cursor.Next(this);
        }
        catch
        {
            // No pull was started (e.g. disposed cursor): no callback will come.
            Interlocked.CompareExchange(ref _state, Idle, Pulling);
            throw;
        }
        return new ValueTask<bool>(this, _source.Version);
    }

    private protected override void Complete(void* outcome)
    {
        // SAFETY: Rust passes a pointer to a live FfiOutcome<TNative> for the
        // duration of the callback; we copy it out before returning.
        FfiOutcome<TNative> result = *(FfiOutcome<TNative>*)outcome;
        // Pulling -> Idle; or, if disposed meanwhile, finish the disposal this pull deferred.
        int state = Interlocked.CompareExchange(ref _state, Idle, Pulling);
        bool disposed = state != Pulling;
        if (state == DisposedWhilePulling && Interlocked.CompareExchange(ref _state, Disposed, DisposedWhilePulling) == DisposedWhilePulling)
        {
            // OnComplete no longer touches the handle once Complete runs.
            FreeHandle();
            GC.SuppressFinalize(this);
        }
        bool hasItem = result.IsOk != 0;
        Exception? error = null;
        try
        {
            if (disposed)
            {
                // Nobody will read Current any more: return the item (or error message) to Rust.
                if (hasItem) FreeNative(ref result.Value);
                else result.Err.Message.Free();
                hasItem = false;
            }
            else if (hasItem) Current = TConv.Convert(result.Value);
            else if (result.Err.Code != (int)RustErrorCode.EndOfStream) error = result.Err.ToException(_cancellationToken);
            else result.Err.Message.Free();
        }
        catch (Exception e)
        {
            // Nothing may escape into Rust.
            error = e;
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
                FreeHandle();
                GC.SuppressFinalize(this);
                break;
            }
            // A pull is in flight: its callback frees the handle.
            if (state == Pulling && Interlocked.CompareExchange(ref _state, DisposedWhilePulling, Pulling) == Pulling) break;
            if (state >= Disposed) return default;
        }
        _registration.Dispose();
        _cursor.Dispose();
        return default;
    }

    bool IValueTaskSource<bool>.GetResult(short token) => _source.GetResult(token);
    ValueTaskSourceStatus IValueTaskSource<bool>.GetStatus(short token) => _source.GetStatus(token);
    void IValueTaskSource<bool>.OnCompleted(Action<object?> continuation, object? state, short token, ValueTaskSourceOnCompletedFlags flags)
        => _source.OnCompleted(continuation, state, token, flags);

    /// <summary>Owns the Rust <c>FfiStreamCursor</c>.</summary>
    private sealed class Cursor(RustLibrary library, nint cursor) : RustSafeHandle(cursor)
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
}
