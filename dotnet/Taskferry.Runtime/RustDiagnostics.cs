using System.Collections.Concurrent;
using System.Diagnostics;

namespace Taskferry.Runtime;

/// <summary>
/// Leak and resource diagnostics for every loaded taskferry library, in one place.
/// </summary>
/// <remarks>
/// Native counters (<see cref="LiveBuffers"/>, <see cref="LiveCancelCells"/>) are summed over the
/// distinct native libraries loaded through <see cref="RustLibrary"/> (each cdylib carries its own
/// <c>taskferry-core</c> counters). See <c>docs/CONFIGURATION.md</c>.
/// </remarks>
public static class RustDiagnostics
{
    private static readonly ConcurrentDictionary<nint, RustLibrary> s_libraries = new();
    private static volatile bool s_trackLeaks = ReadSwitch("Taskferry.TrackLeaks", "TASKFERRY_TRACK_LEAKS");
    private static long s_leaksDetected;
    internal static long s_contextsAllocated;
    internal static long s_contextsTrimmed;
    internal static int s_poolHighWater;

    /// <summary>Async calls and stream pulls currently held by Rust (pending callbacks).</summary>
    public static long LiveHandles => Interlocked.Read(ref RustCallContext.s_liveHandles);

    /// <summary>Rust buffers currently owned by .NET, over all loaded libraries.</summary>
    public static long LiveBuffers => s_libraries.Values.Sum(l => l.LiveBuffers);

    /// <summary>Rust cancel cells currently allocated, over all loaded libraries.</summary>
    public static long LiveCancelCells => s_libraries.Values.Sum(l => l.LiveCancelCells);

    /// <summary>
    /// Records where each <see cref="System.Buffers.IMemoryOwner{T}"/> returned by Rust was created,
    /// and raises <see cref="LeakDetected"/> when one is garbage collected without being disposed.
    /// Applies to owners created while it is on. Initially on when the AppContext switch
    /// <c>Taskferry.TrackLeaks</c> is set or the environment variable <c>TASKFERRY_TRACK_LEAKS</c> is
    /// <c>1</c> / <c>true</c>. Off, it costs nothing (no allocation per owner).
    /// </summary>
    /// <remarks>A leaked buffer is still not freed: the owner has no finalizer, because a
    /// <see cref="Span{T}"/> over it does not keep it alive (CA2015). Tracking is for finding the
    /// missing <c>Dispose</c>; each tracked owner captures a stack trace, so keep it to debugging.</remarks>
    public static bool TrackLeaks
    {
        get => s_trackLeaks;
        set => s_trackLeaks = value;
    }

    /// <summary>Tracked owners collected without <c>Dispose</c> so far.</summary>
    public static long LeaksDetected => Interlocked.Read(ref s_leaksDetected);

    /// <summary>
    /// Raised on the finalizer thread for each tracked owner collected without <c>Dispose</c>.
    /// Handlers must be quick; exceptions they throw are ignored.
    /// </summary>
    public static event EventHandler<RustLeakEventArgs>? LeakDetected;

    /// <summary>Pooled async call contexts (see <see cref="RustTaskBridge.MaxPooledContexts"/>).</summary>
    public static RustPoolStats PoolStats => new(
        Interlocked.Read(ref s_contextsAllocated),
        Interlocked.Read(ref s_contextsTrimmed),
        Volatile.Read(ref s_poolHighWater),
        RustTaskBridge.MaxPooledContexts);

    /// <summary>
    /// Resets the counters of <see cref="PoolStats"/> (allocations, trims and the high-water mark)
    /// to zero, e.g. to measure one phase of a workload. The pools themselves are unchanged.
    /// </summary>
    public static void ResetPoolStats()
    {
        Interlocked.Exchange(ref s_contextsAllocated, 0);
        Interlocked.Exchange(ref s_contextsTrimmed, 0);
        Interlocked.Exchange(ref s_poolHighWater, 0);
    }

    internal static void Register(nint handle, RustLibrary library) => s_libraries.TryAdd(handle, library);

    internal static void RecordPoolCount(int count)
    {
        int seen;
        while (count > (seen = Volatile.Read(ref s_poolHighWater)) &&
               Interlocked.CompareExchange(ref s_poolHighWater, count, seen) != seen) { }
    }

    internal static void ReportLeak(RustLeakEventArgs leak)
    {
        Interlocked.Increment(ref s_leaksDetected);
        try
        {
            LeakDetected?.Invoke(null, leak);
        }
        catch
        {
            // Runs on the finalizer thread, where an escaping exception ends the process.
        }
    }

    /// <summary>An AppContext switch, else an environment variable set to <c>1</c> / <c>true</c>.</summary>
    internal static bool ReadSwitch(string appContextSwitch, string environmentVariable) =>
        AppContext.TryGetSwitch(appContextSwitch, out bool enabled)
            ? enabled
            : Environment.GetEnvironmentVariable(environmentVariable) is { } v &&
              (v == "1" || v.Equals("true", StringComparison.OrdinalIgnoreCase));
}

/// <summary>A Rust buffer whose <see cref="System.Buffers.IMemoryOwner{T}"/> was never disposed.</summary>
public sealed class RustLeakEventArgs(Type elementType, long length, string stackTrace) : EventArgs
{
    /// <summary>Element type of the owner (<c>T</c> of <c>IMemoryOwner&lt;T&gt;</c>).</summary>
    public Type ElementType { get; } = elementType;

    /// <summary>Length in elements.</summary>
    public long Length { get; } = length;

    /// <summary>Where the owner was created.</summary>
    public string StackTrace { get; } = stackTrace;

    /// <summary>A message with the element type, the length and the creation stack trace.</summary>
    public override string ToString() =>
        $"Taskferry: an IMemoryOwner<{ElementType.Name}> of {Length} elements was never disposed (its Rust buffer leaked). Created at:\n{StackTrace}";
}

/// <summary>Counters of the async call context pools.</summary>
/// <param name="ContextsAllocated">Contexts created because no pooled one was free (each also allocates a GCHandle).</param>
/// <param name="ContextsTrimmed">Contexts discarded on return because their pool was full.</param>
/// <param name="HighWater">Most idle contexts one pool has held (since start or <see cref="RustDiagnostics.ResetPoolStats"/>).</param>
/// <param name="MaxPooledContexts">Current pool bound (per async signature).</param>
public readonly record struct RustPoolStats(long ContextsAllocated, long ContextsTrimmed, int HighWater, int MaxPooledContexts);

/// <summary>Finalizable companion of a tracked <see cref="RustMemoryManager{T}"/>: it becomes
/// unreachable together with the manager, and reports a leak unless the manager was disposed.</summary>
internal sealed class LeakSentinel(Type elementType, long length)
{
    private readonly StackTrace _created = new(2, fNeedFileInfo: true);

    public void Disposed() => GC.SuppressFinalize(this);

    ~LeakSentinel() => RustDiagnostics.ReportLeak(new RustLeakEventArgs(elementType, length, _created.ToString()));
}
