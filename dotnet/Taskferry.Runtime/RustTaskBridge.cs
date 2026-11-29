using System.Buffers;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;

namespace Taskferry.Runtime;

/// <summary>Mirror of Rust <c>FfiOutcome&lt;T&gt;</c>.</summary>
[StructLayout(LayoutKind.Sequential)]
public struct FfiOutcome<T> where T : unmanaged
{
    public byte IsOk;
    public T Value;
    public FfiError Err;

    /// <summary>Returns the value or throws the marshaled error. Call at most once.</summary>
    public readonly T Unwrap() => IsOk != 0 ? Value : throw Err.ToException();
}

/// <summary>Converts a C-ABI value into its managed representation (statically dispatched).</summary>
public interface IFfiConverter<TNative, T> where TNative : unmanaged
{
    static abstract T Convert(TNative value);
}

public readonly struct IdentityConverter<T> : IFfiConverter<T, T> where T : unmanaged
{
    public static T Convert(T value) => value;
}

public readonly struct BoolConverter : IFfiConverter<byte, bool>
{
    public static bool Convert(byte value) => value != 0;
}

/// <summary>Decodes a Rust <c>String</c> and immediately frees it.</summary>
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
public readonly struct OwnedSliceConverter<T> : IFfiConverter<FfiOwnedSlice, IMemoryOwner<T>> where T : unmanaged
{
    public static IMemoryOwner<T> Convert(FfiOwnedSlice value) => new RustMemoryManager<T>(value);
}

/// <summary>
/// An object Rust calls back exactly once through <see cref="RustTaskBridge.Callback"/>.
/// Only this assembly can derive from it: <c>Complete</c> runs inside an
/// <c>[UnmanagedCallersOnly]</c> callback, where an escaping exception kills the process.
/// </summary>
public abstract unsafe class RustCallContext
{
    internal static long s_liveHandles;

    private protected RustCallContext() { }

    /// <summary>
    /// Allocates the GCHandle passed to Rust as <c>state</c>. Every value returned
    /// MUST be handed to Rust, which guarantees exactly one callback (that frees it).
    /// </summary>
    public nint AllocState()
    {
        Interlocked.Increment(ref s_liveHandles);
        return GCHandle.ToIntPtr(GCHandle.Alloc(this, GCHandleType.Normal));
    }

    /// <summary>Handles the outcome. Runs on a Tokio worker thread and must not throw or block.</summary>
    private protected abstract void Complete(void* outcome);

    internal void InvokeComplete(void* outcome) => Complete(outcome);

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

public static unsafe class RustTaskBridge
{
    /// <summary>GCHandles currently held by Rust for pending calls (leak diagnostics).</summary>
    public static long LiveHandles => Interlocked.Read(ref RustCallContext.s_liveHandles);

    /// <summary>The single completion callback for all tasks and stream pulls.</summary>
    public static delegate* unmanaged[Cdecl]<nint, void*, void> Callback => &OnComplete;

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static void OnComplete(nint state, void* outcome)
    {
        try
        {
            // SAFETY: `state` is a GCHandle from AllocState and Rust's CompletionGuard
            // invokes this exactly once per handle, so it is freed exactly once.
            GCHandle handle = GCHandle.FromIntPtr(state);
            var context = (RustCallContext)handle.Target!;
            handle.Free();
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

/// <summary>
/// State of one async Rust call: the <see cref="TaskCompletionSource{T}"/>, the pinned
/// inputs (released only once Rust is done with them) and the cancellation bridge.
/// </summary>
public sealed unsafe class RustTaskContext<TNative, T, TConv> : RustCallContext
    where TNative : unmanaged
    where TConv : IFfiConverter<TNative, T>
{
    // RunContinuationsAsynchronously: never run .NET continuations on a Tokio worker.
    private readonly TaskCompletionSource<T> _tcs = new(TaskCreationOptions.RunContinuationsAsynchronously);
    private readonly CancellationToken _cancellationToken;
    private readonly RustCancellationHandle? _cancel;
    private readonly CancellationTokenRegistration _registration;
    private MemoryHandle[] _pins = [];
    private int _pinCount;

    public RustTaskContext(RustLibrary library, CancellationToken cancellationToken)
    {
        _cancellationToken = cancellationToken;
        if (cancellationToken.CanBeCanceled)
        {
            _cancel = new RustCancellationHandle(library);
            _registration = cancellationToken.UnsafeRegister(static s => ((RustCancellationHandle)s!).Cancel(), _cancel);
        }
    }

    public Task<T> Task => _tcs.Task;

    /// <summary>Rust token pointer for this call, or 0 when the call cannot be cancelled.</summary>
    public nint CancelToken => _cancel?.DangerousGetHandle() ?? 0;

    /// <summary>Pins <paramref name="memory"/> until the call completes (or <see cref="Abort"/>).</summary>
    public FfiReadOnlySlice Pin<TElement>(ReadOnlyMemory<TElement> memory) where TElement : unmanaged
    {
        MemoryHandle pin = memory.Pin();
        if (_pinCount == _pins.Length) Array.Resize(ref _pins, Math.Max(2, _pins.Length * 2));
        _pins[_pinCount++] = pin;
        return new FfiReadOnlySlice(pin.Pointer, memory.Length);
    }

    /// <summary>
    /// Releases resources when the native call was never started. Best effort: the caller is
    /// already propagating the exception that prevented the call, so cleanup failures are dropped.
    /// </summary>
    public void Abort() => Cleanup();

    /// <summary>Releases every resource even if some throw; returns the first failure.</summary>
    private Exception? Cleanup()
    {
        Exception? error = null;
        for (int i = 0; i < _pinCount; i++)
        {
            try { _pins[i].Dispose(); }
            catch (Exception e) { error ??= e; }
        }
        _pinCount = 0;
        try { _registration.Dispose(); }
        catch (Exception e) { error ??= e; }
        try { _cancel?.Dispose(); }
        catch (Exception e) { error ??= e; }
        return error;
    }

    private protected override void Complete(void* outcome)
    {
        // SAFETY: Rust passes a pointer to a live FfiOutcome<TNative> for the
        // duration of the callback; we copy it out before returning.
        FfiOutcome<TNative> result = *(FfiOutcome<TNative>*)outcome;
        try
        {
            // Rust has dropped the future, so the pinned inputs are no longer referenced.
            if (Cleanup() is { } cleanupError)
            {
                // E.g. a user MemoryManager.Unpin that throws: report it, and still return
                // whatever Rust handed over so nothing leaks.
                if (result.IsOk != 0) FreeNative(ref result.Value);
                else result.Err.Message.Free();
                _tcs.TrySetException(cleanupError);
            }
            else if (result.IsOk != 0)
            {
                _tcs.TrySetResult(TConv.Convert(result.Value));
            }
            else if (result.Err.Code == (int)RustErrorCode.Cancelled)
            {
                // No exception object needed: the TCS builds its own TaskCanceledException.
                result.Err.Message.Free();
                _tcs.TrySetCanceled(_cancellationToken);
            }
            else
            {
                _tcs.TrySetException(result.Err.ToException(_cancellationToken));
            }
        }
        catch (Exception e)
        {
            // Nothing may escape into Rust.
            _tcs.TrySetException(e);
        }
    }
}
