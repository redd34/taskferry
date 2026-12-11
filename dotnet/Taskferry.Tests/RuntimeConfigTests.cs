using System.Buffers;
using System.Runtime.CompilerServices;
using Taskferry.Runtime;
using TaskferryExample;
using Xunit;

namespace Taskferry.Tests;

/// <summary>Runtime configuration, leak tracking, pool sizing and the RustDiagnostics surface.</summary>
public class RuntimeConfigTests
{
    [Fact]
    public async Task ConfigureRuntime_AfterStart_Throws_AndRuntimeKeepsDefaults()
    {
        Assert.True(RuntimeDiag.WorkerThreads() > 0); // any call starts the runtime
        var e = Assert.Throws<InvalidOperationException>(
            () => NativeMethods.Library.ConfigureRuntime(new RustRuntimeOptions { WorkerThreads = 2, ThreadName = "late" }));
        Assert.Contains("already started", e.Message);
        Assert.Throws<ArgumentOutOfRangeException>(
            () => NativeMethods.Library.ConfigureRuntime(new RustRuntimeOptions { WorkerThreads = -1 }));
        Assert.Equal("taskferry", await RuntimeDiag.WorkerThreadNameAsync());
    }

    [Fact]
    public unsafe void ConfigureRuntime_BeforeStart_AppliesToAFreshLibraryCopy()
    {
        // This process's library started its runtime long ago; a copy under another file name is a
        // separate image with its own, unstarted runtime (and its own counters).
        string original = Directory.EnumerateFiles(AppContext.BaseDirectory)
            .Single(f => Path.GetFileNameWithoutExtension(f) is "libtaskferry_example" or "taskferry_example"
                         && Path.GetExtension(f) is ".dylib" or ".so" or ".dll");
        string copy = Path.Combine(Path.GetTempPath(), $"tfy_runtime_probe_{Guid.NewGuid():N}{Path.GetExtension(original)}");
        File.Copy(original, copy);
        var library = new RustLibrary(System.Runtime.InteropServices.NativeLibrary.Load(copy));

        library.ConfigureRuntime(new RustRuntimeOptions { WorkerThreads = 7, ThreadName = "ignored" });
        library.ConfigureRuntime(new RustRuntimeOptions { WorkerThreads = 3 }); // later calls win
        // SAFETY: hand-wired `extern "C" fn() -> u32` in diag_ops.rs; starts the copy's runtime.
        var workers = (delegate* unmanaged[Cdecl]<uint>)library.GetExport("taskferry_example_runtime_workers");
        Assert.Equal(3u, workers());
        Assert.Throws<InvalidOperationException>(
            () => library.ConfigureRuntime(new RustRuntimeOptions { WorkerThreads = 2 }));
        Assert.Equal(3u, workers());

        // Both libraries are counted.
        Assert.Equal(NativeMethods.Library.LiveBuffers + library.LiveBuffers, RustDiagnostics.LiveBuffers);
        try { File.Delete(copy); } catch (IOException) { } catch (UnauthorizedAccessException) { } // loaded on Windows
    }

    [Fact]
    public void Diagnostics_AggregateTheExistingCounters()
    {
        long buffers = RustDiagnostics.LiveBuffers;
        Assert.Equal(NativeMethods.Library.LiveBuffers, buffers); // one native library in this process
        using (IMemoryOwner<byte> owner = RuntimeDiag.Buffer(16))
        {
            Assert.Equal(buffers + 1, RustDiagnostics.LiveBuffers);
            Assert.Equal(0xAB, owner.Memory.Span[15]);
        }
        Assert.Equal(buffers, RustDiagnostics.LiveBuffers);
        Assert.Equal(NativeMethods.Library.LiveCancelCells, RustDiagnostics.LiveCancelCells);
        Assert.Equal(RustTaskBridge.LiveHandles, RustDiagnostics.LiveHandles);
        Assert.Equal(0, RustDiagnostics.LiveHandles);
    }

    [Fact]
    public void LeakTracking_ReportsAnUndisposedOwner_WithItsCreationStack()
    {
        var leaks = new List<RustLeakEventArgs>();
        void OnLeak(object? _, RustLeakEventArgs e) { lock (leaks) leaks.Add(e); }
        long buffers = RustDiagnostics.LiveBuffers;
        long detected = RustDiagnostics.LeaksDetected;
        RustDiagnostics.LeakDetected += OnLeak;
        RustDiagnostics.TrackLeaks = true;
        try
        {
            CreateAndDrop(12_345);
            CreateAndDispose(12_346);
            CollectAll();
        }
        finally
        {
            RustDiagnostics.TrackLeaks = false;
            RustDiagnostics.LeakDetected -= OnLeak;
        }
        RustLeakEventArgs leak;
        lock (leaks)
        {
            leak = Assert.Single(leaks);
        }
        Assert.Equal(typeof(byte), leak.ElementType);
        Assert.Equal(12_345, leak.Length);
        Assert.Contains(nameof(CreateAndDrop), leak.StackTrace);
        Assert.Contains("never disposed", leak.ToString());
        Assert.Equal(detected + 1, RustDiagnostics.LeaksDetected);
        // Reported, not freed: freeing from the GC could pull memory from under a live Span (CA2015).
        Assert.Equal(buffers + 1, RustDiagnostics.LiveBuffers);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static void CreateAndDrop(uint length) => Assert.Equal((int)length, RuntimeDiag.Buffer(length).Memory.Length);

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static void CreateAndDispose(uint length)
    {
        using IMemoryOwner<byte> owner = RuntimeDiag.Buffer(length);
        Assert.Equal((int)length, owner.Memory.Length);
    }

    private static void CollectAll()
    {
        for (int i = 0; i < 2; i++)
        {
            GC.Collect();
            GC.WaitForPendingFinalizers();
        }
    }

    [Fact]
    public void LeakTracking_Disabled_AllocatesNothingPerOwner()
    {
        Assert.False(RustDiagnostics.TrackLeaks);
        long disabled = BytesPerOwner();
        RustDiagnostics.TrackLeaks = true;
        long enabled;
        try
        {
            enabled = BytesPerOwner();
        }
        finally
        {
            RustDiagnostics.TrackLeaks = false;
        }
        // Disabled: just the manager object: header (2P) + slice (4P) + two ints (8) + sentinel field (P),
        // i.e. 64 bytes on 64-bit and 36 on 32-bit.
        Assert.Equal(7 * IntPtr.Size + 8, disabled);
        Assert.True(enabled > disabled, $"tracking should cost something when on ({enabled} vs {disabled} B)");
        Assert.Equal(0, RustDiagnostics.LiveHandles);

        static long BytesPerOwner()
        {
            const int Count = 1_000;
            Create(); // warm up (JIT, static initializers)
            long before = GC.GetAllocatedBytesForCurrentThread();
            for (int i = 0; i < Count; i++) Create();
            return (GC.GetAllocatedBytesForCurrentThread() - before) / Count;
        }

        // A slice that owns nothing (null pointer): Dispose does not call into Rust.
        static void Create() => ((IDisposable)new RustMemoryManager<byte>(default)).Dispose();
    }

    [Fact]
    public async Task ContextPool_GrowsToTheConfiguredHighWaterMark_ThenStopsAllocating()
    {
        using var ops = PerfOps.Create();
        int saved = RustTaskBridge.MaxPooledContexts;
        try
        {
            RustTaskBridge.MaxPooledContexts = 2_000;
            await InFlight(ops, 1_000); // grows the pool
            RustPoolStats before = RustDiagnostics.PoolStats;
            Assert.True(before.HighWater >= 999, $"high water {before.HighWater}");
            Assert.Equal(2_000, before.MaxPooledContexts);

            await InFlight(ops, 1_000);
            RustPoolStats after = RustDiagnostics.PoolStats;
            Assert.Equal(before.ContextsAllocated, after.ContextsAllocated); // every call reused a context
            Assert.Equal(before.ContextsTrimmed, after.ContextsTrimmed);

            // Lowering the bound trims the surplus as contexts come back.
            RustTaskBridge.MaxPooledContexts = 4;
            await InFlight(ops, 1_000);
            Assert.True(RustDiagnostics.PoolStats.ContextsTrimmed - after.ContextsTrimmed >= 990);
            Assert.Throws<ArgumentOutOfRangeException>(() => RustTaskBridge.MaxPooledContexts = -1);
        }
        finally
        {
            RustTaskBridge.MaxPooledContexts = saved;
        }
        Assert.Equal(0, RustDiagnostics.LiveHandles);

        static async Task InFlight(PerfOps ops, int count)
        {
            var calls = new ValueTask<uint>[count];
            for (int i = 0; i < count; i++) calls[i] = ops.NoopAsync();
            for (int i = 0; i < count; i++) Assert.Equal(1u, await calls[i]);
        }
    }

    // B25: lowering the bound releases idle pooled contexts at once, not only as calls return them.
    [Fact]
    public async Task LoweringMaxPooledContexts_TrimsIdleContextsAtOnce()
    {
        using var ops = PerfOps.Create();
        int saved = RustTaskBridge.MaxPooledContexts;
        try
        {
            RustTaskBridge.MaxPooledContexts = 2_000;
            var calls = new ValueTask<uint>[500];
            for (int i = 0; i < calls.Length; i++) calls[i] = ops.NoopAsync();
            for (int i = 0; i < calls.Length; i++) Assert.Equal(1u, await calls[i]);
            long trimmed = RustDiagnostics.PoolStats.ContextsTrimmed;

            RustTaskBridge.MaxPooledContexts = 4; // no call in flight: only the setter can trim
            Assert.True(RustDiagnostics.PoolStats.ContextsTrimmed - trimmed >= 490,
                $"trimmed {RustDiagnostics.PoolStats.ContextsTrimmed - trimmed}");

            // The trimmed pool still serves calls, and stops at the new bound.
            long allocated = RustDiagnostics.PoolStats.ContextsAllocated;
            for (int i = 0; i < 8; i++) calls[i] = ops.NoopAsync();
            for (int i = 0; i < 8; i++) Assert.Equal(1u, await calls[i]);
            Assert.True(RustDiagnostics.PoolStats.ContextsAllocated - allocated <= 3);
        }
        finally
        {
            RustTaskBridge.MaxPooledContexts = saved;
        }
        Assert.Equal(0, RustDiagnostics.LiveHandles);
    }

    // B18: with the default bound, 1,000 calls of one signature in flight stop allocating once the pool grew.
    [Fact]
    public async Task ContextPool_DefaultBound_Holds1000InFlightCalls_AndStatsReset()
    {
        if (Environment.GetEnvironmentVariable("TASKFERRY_MAX_POOLED_CONTEXTS") is null)
            Assert.Equal(RustTaskBridge.DefaultMaxPooledContexts, RustTaskBridge.MaxPooledContexts);
        using var ops = PerfOps.Create();
        int saved = RustTaskBridge.MaxPooledContexts;
        try
        {
            RustTaskBridge.MaxPooledContexts = RustTaskBridge.DefaultMaxPooledContexts;
            await InFlight(ops, 1_000); // grows the pool
            RustDiagnostics.ResetPoolStats();
            Assert.Equal(new RustPoolStats(0, 0, 0, RustTaskBridge.DefaultMaxPooledContexts), RustDiagnostics.PoolStats);

            await InFlight(ops, 1_000);
            RustPoolStats stats = RustDiagnostics.PoolStats;
            Assert.Equal(0, stats.ContextsAllocated); // every call reused a pooled context
            Assert.Equal(0, stats.ContextsTrimmed);
            Assert.True(stats.HighWater >= 999, $"high water {stats.HighWater}");
        }
        finally
        {
            RustTaskBridge.MaxPooledContexts = saved;
        }
        Assert.Equal(0, RustDiagnostics.LiveHandles);

        static async Task InFlight(PerfOps ops, int count)
        {
            var calls = new ValueTask<uint>[count];
            for (int i = 0; i < count; i++) calls[i] = ops.NoopAsync();
            for (int i = 0; i < count; i++) Assert.Equal(1u, await calls[i]);
        }
    }

    [Fact]
    public void Switches_ReadAppContextFirst_ThenTheEnvironment()
    {
        const string Variable = "TASKFERRY_TEST_SWITCH_7F3A";
        try
        {
            Assert.False(RustDiagnostics.ReadSwitch("Taskferry.Test.Unset", Variable));
            foreach (var (value, expected) in new[] { ("1", true), ("TRUE", true), ("0", false), ("yes", false) })
            {
                Environment.SetEnvironmentVariable(Variable, value);
                Assert.Equal(expected, RustDiagnostics.ReadSwitch("Taskferry.Test.Unset", Variable));
            }
            Environment.SetEnvironmentVariable(Variable, "1");
            AppContext.SetSwitch("Taskferry.Test.Off", false);
            Assert.False(RustDiagnostics.ReadSwitch("Taskferry.Test.Off", Variable));
        }
        finally
        {
            Environment.SetEnvironmentVariable(Variable, null);
        }
    }
}

