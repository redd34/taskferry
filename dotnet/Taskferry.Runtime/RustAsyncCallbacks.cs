using System.ComponentModel;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;

namespace Taskferry.Runtime;

/// <summary>
/// Mirror of Rust <c>FfiCancelToken</c>: the <see cref="CancellationTokenSource"/> of a pending Rust
/// <c>AsyncFunc</c> call. Written by <see cref="RustCallbacks.CompleteAsyncCall{T}"/> only when the delegate's task
/// did not finish synchronously (<see cref="Release"/> stays null otherwise); Rust then owns it and calls
/// <c>Release(State, cancel)</c> exactly once. Layout: two pointers.
/// </summary>
[StructLayout(LayoutKind.Sequential)]
[EditorBrowsable(EditorBrowsableState.Never)]
public unsafe struct FfiCancelToken
{
    /// <summary>A <see cref="GCHandle"/> to the <see cref="CancellationTokenSource"/>.</summary>
    public nint State;

    /// <summary><c>release(state, cancel)</c>: frees the handle and, when <c>cancel</c> is 1, cancels the source.</summary>
    public delegate* unmanaged[Cdecl]<nint, byte, void> Release;
}

// Not `unsafe` as a whole: the async methods below cannot be in an unsafe context.
public static partial class RustCallbacks
{
    private static long s_pendingAsync;
    private static long s_liveSources;

    /// <summary>A source kept for the next call on this thread (reset, never cancelled).</summary>
    [ThreadStatic]
    private static CancellationTokenSource? t_spareSource;

    /// <summary>
    /// Async delegate calls (Rust <c>AsyncFunc</c>) started whose result has not been handed to Rust yet
    /// (leak diagnostics).
    /// </summary>
    public static long PendingAsyncCalls => Interlocked.Read(ref s_pendingAsync);

    /// <summary>
    /// Cancellation sources of pending async delegate calls still held by Rust (leak diagnostics): Rust releases
    /// each when the call's result arrives, or cancels and releases it when the call is dropped first.
    /// </summary>
    public static long LiveCancellationSources => Interlocked.Read(ref s_liveSources);

    /// <summary>
    /// The source whose token a generated <c>AsyncFunc</c> trampoline passes to the delegate. Pass it to
    /// <see cref="CompleteAsyncCall{T}"/>, which recycles it when the delegate finishes synchronously.
    /// </summary>
    [EditorBrowsable(EditorBrowsableState.Never)]
    public static CancellationTokenSource RentCancellationSource()
    {
        CancellationTokenSource? spare = t_spareSource;
        if (spare is null) return new CancellationTokenSource();
        t_spareSource = null;
        return spare;
    }

    /// <summary>
    /// Hands the result of an async delegate call to Rust: at once (on this thread, before returning) if
    /// <paramref name="task"/> has finished, otherwise from whichever thread finishes it. Rust's
    /// <paramref name="complete"/> is called exactly once and calls <paramref name="write"/> exactly once with a
    /// pointer to the finished task (read it with <see cref="AsyncResult{T}"/>). If the task has not finished,
    /// <paramref name="token"/> receives a handle to <paramref name="source"/> that Rust releases (cancelling it
    /// when the Rust call is dropped first). Never throws.
    /// </summary>
    /// <remarks>
    /// A task that finished synchronously costs no allocation here (the source is recycled); a pending one costs
    /// a <see cref="GCHandle"/> and the state machine awaiting it (<c>docs/OPEN_ITEMS.md</c> F7).
    /// </remarks>
    [EditorBrowsable(EditorBrowsableState.Never)]
    public static unsafe void CompleteAsyncCall<T>(ValueTask<T> task, nint ctx,
        delegate* unmanaged[Cdecl]<nint, delegate* unmanaged[Cdecl]<nint, void*, FfiStringSink*, byte>, nint, void> complete,
        delegate* unmanaged[Cdecl]<nint, void*, FfiStringSink*, byte> write,
        CancellationTokenSource source, FfiCancelToken* token)
    {
        try
        {
            Interlocked.Increment(ref s_pendingAsync);
            if (task.IsCompleted)
            {
                Deliver(task, ctx, (nint)complete, (nint)write);
                Recycle(source);
                return;
            }
            HandOver(source, token);
            _ = DeliverLater(task, ctx, (nint)complete, (nint)write);
        }
        catch (Exception e)
        {
            // Only an out-of-memory condition gets here; Rust would wait forever, and unwinding into it is
            // undefined behaviour.
            Environment.FailFast($"Taskferry: could not complete an async callback call: {e}", e);
        }
    }

    /// <inheritdoc cref="CompleteAsyncCall{T}"/>
    [EditorBrowsable(EditorBrowsableState.Never)]
    public static unsafe void CompleteAsyncCall(ValueTask task, nint ctx,
        delegate* unmanaged[Cdecl]<nint, delegate* unmanaged[Cdecl]<nint, void*, FfiStringSink*, byte>, nint, void> complete,
        delegate* unmanaged[Cdecl]<nint, void*, FfiStringSink*, byte> write,
        CancellationTokenSource source, FfiCancelToken* token)
    {
        try
        {
            Interlocked.Increment(ref s_pendingAsync);
            if (task.IsCompleted)
            {
                Deliver(task, ctx, (nint)complete, (nint)write);
                Recycle(source);
                return;
            }
            HandOver(source, token);
            _ = DeliverLater(task, ctx, (nint)complete, (nint)write);
        }
        catch (Exception e)
        {
            Environment.FailFast($"Taskferry: could not complete an async callback call: {e}", e);
        }
    }

    /// <summary>
    /// The result of the finished task behind a generated writer's <c>source</c>; rethrows its exception.
    /// Called once per task.
    /// </summary>
    [EditorBrowsable(EditorBrowsableState.Never)]
    public static unsafe T AsyncResult<T>(nint source) =>
        // SAFETY: `source` points to the ValueTask<T> parameter of Deliver, on the stack of the thread that is
        // inside Rust's `complete` (which calls the writer synchronously), so it is alive and not moved.
        Unsafe.AsRef<ValueTask<T>>((void*)source).GetAwaiter().GetResult();

    /// <inheritdoc cref="AsyncResult{T}"/>
    [EditorBrowsable(EditorBrowsableState.Never)]
    public static unsafe void AsyncResult(nint source) =>
        // SAFETY: as above, for the ValueTask parameter of Deliver.
        Unsafe.AsRef<ValueTask>((void*)source).GetAwaiter().GetResult();

    /// <summary>
    /// Writes the exception's text into <paramref name="error"/> and returns the writer's status: 2 for an
    /// <see cref="OperationCanceledException"/> (the task was cancelled), 1 for any other exception. Never throws.
    /// </summary>
    [EditorBrowsable(EditorBrowsableState.Never)]
    public static unsafe byte SetAsyncException(FfiStringSink* error, Exception exception)
    {
        FfiStringSink.SetException(error, exception);
        return exception is OperationCanceledException ? (byte)2 : (byte)1;
    }

    /// <summary>
    /// Completes an async call with <see cref="ProcessExitingMessage"/> without calling the delegate: generated
    /// <c>AsyncFunc</c> trampolines call it in place of the delegate once <see cref="ShutdownStarted"/> is set.
    /// </summary>
    [EditorBrowsable(EditorBrowsableState.Never)]
    public static unsafe void RefuseAfterExit(nint ctx,
        delegate* unmanaged[Cdecl]<nint, delegate* unmanaged[Cdecl]<nint, void*, FfiStringSink*, byte>, nint, void> complete)
    {
        complete(ctx, &RefuseWrite, 0);
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe byte RefuseWrite(nint source, void* ret, FfiStringSink* error) => RefuseAfterExit(error);

    private static unsafe void Deliver<T>(ValueTask<T> task, nint ctx, nint complete, nint write)
    {
        // SAFETY: `complete` is Rust's completion function and `ctx` its context, called exactly once (here);
        // it calls `write` synchronously with the address of `task`, a local of this frame.
        ((delegate* unmanaged[Cdecl]<nint, nint, nint, void>)complete)(ctx, write, (nint)Unsafe.AsPointer(ref task));
        Interlocked.Decrement(ref s_pendingAsync);
    }

    private static unsafe void Deliver(ValueTask task, nint ctx, nint complete, nint write)
    {
        // SAFETY: as in Deliver<T>.
        ((delegate* unmanaged[Cdecl]<nint, nint, nint, void>)complete)(ctx, write, (nint)Unsafe.AsPointer(ref task));
        Interlocked.Decrement(ref s_pendingAsync);
    }

    // Pointers cannot be parameters of async methods: Rust's functions are passed as nint.
    private static async Task DeliverLater<T>(ValueTask<T> task, nint ctx, nint complete, nint write)
    {
        ValueTask<T> done;
        try
        {
            done = new ValueTask<T>(await task.ConfigureAwait(false));
        }
        catch (Exception e)
        {
            done = ValueTask.FromException<T>(e);
        }
        Deliver(done, ctx, complete, write);
    }

    private static async Task DeliverLater(ValueTask task, nint ctx, nint complete, nint write)
    {
        ValueTask done;
        try
        {
            await task.ConfigureAwait(false);
            done = ValueTask.CompletedTask;
        }
        catch (Exception e)
        {
            done = ValueTask.FromException(e);
        }
        Deliver(done, ctx, complete, write);
    }

    /// <summary>Keeps a source the finished delegate no longer needs for the next call on this thread.</summary>
    private static void Recycle(CancellationTokenSource source)
    {
        // TryReset fails only for a cancelled source, which nobody but Rust can cancel (and Rust never saw it).
        if (source.TryReset()) t_spareSource = source;
    }

    private static unsafe void HandOver(CancellationTokenSource source, FfiCancelToken* token)
    {
        token->State = GCHandle.ToIntPtr(GCHandle.Alloc(source));
        token->Release = &OnReleaseToken;
        Interlocked.Increment(ref s_liveSources);
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static void OnReleaseToken(nint state, byte cancel)
    {
        // As for delegate handles (B17): leave runtime state alone once the process is exiting.
        if (s_shutdown) return;
        CancellationTokenSource source;
        try
        {
            // SAFETY: `state` came from HandOver and Rust releases it exactly once.
            GCHandle handle = GCHandle.FromIntPtr(state);
            source = (CancellationTokenSource)handle.Target!;
            handle.Free();
            Interlocked.Decrement(ref s_liveSources);
        }
        catch (Exception e)
        {
            // Only a corrupted state pointer gets here; unwinding into Rust is undefined behaviour.
            Environment.FailFast($"Taskferry: invalid cancellation handle released by Rust: {e}", e);
            return;
        }
        if (cancel == 0) return;
        try
        {
            // The token's callbacks run on the thread pool, not on this (Rust) thread; their exceptions are
            // reported like a callback's.
            Task cancelled = source.CancelAsync();
            if (!cancelled.IsCompletedSuccessfully)
            {
                cancelled.ContinueWith(static t => OnUnhandledException(t.Exception!), CancellationToken.None,
                    TaskContinuationOptions.OnlyOnFaulted | TaskContinuationOptions.ExecuteSynchronously, TaskScheduler.Default);
            }
        }
        catch (Exception e)
        {
            OnUnhandledException(e);
        }
    }
}
