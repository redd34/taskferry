using System.Text;

namespace Taskferry.Runtime;

/// <summary>
/// Settings of a library's Tokio runtime, applied by <see cref="RustLibrary.ConfigureRuntime"/>.
/// Zero / null keeps the default (or the <c>TASKFERRY_WORKER_THREADS</c> /
/// <c>TASKFERRY_MAX_BLOCKING_THREADS</c> environment variable).
/// </summary>
public sealed class RustRuntimeOptions
{
    /// <summary>Async worker threads (default: one per CPU core).</summary>
    public int WorkerThreads { get; init; }

    /// <summary>Upper bound of the blocking pool, which runs <c>#[taskferry(blocking)]</c> bodies (default: 512).</summary>
    public int MaxBlockingThreads { get; init; }

    /// <summary>Stack size of runtime threads, in bytes (default: Rust's, 2 MiB).</summary>
    public long ThreadStackSize { get; init; }

    /// <summary>Name of runtime threads (default: <c>taskferry</c>).</summary>
    public string? ThreadName { get; init; }
}

public sealed unsafe partial class RustLibrary
{
    /// <summary>
    /// Configures the Tokio runtime of this native library. The runtime starts with the first call
    /// into the library, so call this before any generated method (resolving
    /// <c>NativeMethods.Library</c> does not start it).
    /// </summary>
    /// <exception cref="InvalidOperationException">The runtime has already started.</exception>
    /// <exception cref="ArgumentException">A setting is negative.</exception>
    public void ConfigureRuntime(RustRuntimeOptions options)
    {
        ArgumentNullException.ThrowIfNull(options);
        ArgumentOutOfRangeException.ThrowIfNegative(options.WorkerThreads);
        ArgumentOutOfRangeException.ThrowIfNegative(options.MaxBlockingThreads);
        ArgumentOutOfRangeException.ThrowIfNegative(options.ThreadStackSize);
        // Resolved here, not in the constructor: only libraries that are configured need the export.
        var configure = (delegate* unmanaged[Cdecl]<nuint, nuint, nuint, byte*, nuint, int>)GetExport("taskferry_runtime_configure");
        byte[] name = Encoding.UTF8.GetBytes(options.ThreadName ?? "");
        int status;
        fixed (byte* namePtr = name)
        {
            // SAFETY: `name` is pinned for the call and Rust copies it before returning; a null
            // pointer comes only with length 0.
            status = configure((nuint)options.WorkerThreads, (nuint)options.MaxBlockingThreads,
                (nuint)options.ThreadStackSize, namePtr, (nuint)name.Length);
        }
        switch (status)
        {
            case 0: return;
            case 1:
                throw new InvalidOperationException(
                    "Taskferry: the Rust runtime has already started (it starts with the first call into the library); " +
                    "call ConfigureRuntime before any other call.");
            default:
                throw new ArgumentException($"Taskferry: the native library rejected the runtime options (status {status}).", nameof(options));
        }
    }
}
