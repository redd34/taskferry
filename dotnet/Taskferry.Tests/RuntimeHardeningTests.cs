using System.Buffers;
using System.Reflection;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using Taskferry.Runtime;
using TaskferryExample;
using Xunit;

namespace Taskferry.Tests;

/// <summary>Regressions for runtime robustness defects (use-after-free, callback crashes, leaks, ABI handshake).</summary>
public class RuntimeHardeningTests
{
    private static long s_fakeDrops;

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void CountingDrop(void* ptr, nuint len, nuint cap) => Interlocked.Increment(ref s_fakeDrops);

    /// <summary>A slice that owns nothing real; "freeing" it only bumps <see cref="s_fakeDrops"/>.</summary>
    private static unsafe FfiOwnedSlice FakeSlice(void* ptr, nuint len) =>
        new() { Ptr = ptr, Len = len, Cap = len, DropFn = &CountingDrop };

    // S2: an async call keeps the Rust buffer it was given alive past the owner's Dispose.
    [Fact]
    public async Task DisposingPinnedOwner_DefersFreeUntilAsyncCallCompletes()
    {
        using var stress = StressOps.Create();
        using var ops = HardeningOps.Create();
        byte[] input = [1, 2, 3, 4, 250];
        IMemoryOwner<byte> owner = stress.Transform(input); // each byte XOR 0xFF
        ulong expected = input.Aggregate(0UL, (sum, b) => sum + (ulong)(b ^ 0xFF));
        long live = NativeMethods.Library.LiveBuffers;

        ValueTask<ulong> sum = ops.SumAfterDelayAsync(owner.Memory, 200);
        owner.Dispose();

        Assert.Equal(live, NativeMethods.Library.LiveBuffers); // still pinned by the call
        Assert.Throws<ObjectDisposedException>(() => { _ = owner.Memory.Span; });
        Assert.Throws<ObjectDisposedException>(() => owner.Memory.Pin());
        Assert.Equal(expected, await sum);
        Assert.Equal(live - 1, NativeMethods.Library.LiveBuffers); // freed by the last unpin
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    // A missing library: the loader's DllNotFoundException (a dozen dlopen lines) is wrapped in one that says what to check.
    [Fact]
    public void LoadingAMissingLibrary_ThrowsDllNotFoundWithTheUsualCauses()
    {
        var e = Assert.Throws<DllNotFoundException>(() => RustLibrary.Load("tfy_no_such_library", typeof(RuntimeHardeningTests).Assembly));
        AssertLoadFailureMessage(e, "tfy_no_such_library");
        Assert.IsType<DllNotFoundException>(e.InnerException);
    }

    // A file that is not a native library (as a wrong-architecture one is to the loader): same message, and the
    // exception type the platform's loader reports (BadImageFormatException on Windows, DllNotFoundException elsewhere).
    [Fact]
    public void LoadingAFileThatIsNotALibrary_ThrowsWithTheUsualCauses()
    {
        string dir = Directory.CreateTempSubdirectory("tfy-load-").FullName;
        try
        {
            string path = Path.Combine(dir, OperatingSystem.IsWindows() ? "garbage.dll" : OperatingSystem.IsMacOS() ? "libgarbage.dylib" : "libgarbage.so");
            File.WriteAllBytes(path, Enumerable.Range(0, 4096).Select(i => (byte)(i * 31)).ToArray());
            Exception e = Assert.ThrowsAny<Exception>(() => RustLibrary.Load(path, typeof(RuntimeHardeningTests).Assembly));
            Assert.True(e is DllNotFoundException or BadImageFormatException, e.ToString());
            AssertLoadFailureMessage(e, path);
            Assert.Equal(e.GetType(), e.InnerException?.GetType());
        }
        finally
        {
            Directory.Delete(dir, recursive: true);
        }
    }

    private static void AssertLoadFailureMessage(Exception e, string name)
    {
        Assert.Contains($"'{name}'", e.Message);
        Assert.Contains(RuntimeInformation.RuntimeIdentifier, e.Message);
        Assert.Contains(RuntimeInformation.ProcessArchitecture.ToString(), e.Message);
        Assert.Contains(AppContext.BaseDirectory, e.Message);
        Assert.Contains($"runtimes/{RuntimeInformation.RuntimeIdentifier}/native", e.Message);
        Assert.Contains("musl", e.Message);
        Assert.Contains("docs/TROUBLESHOOTING.md", e.Message);
    }

    // The public types that exist only for generated bindings stay out of IntelliSense. A new public type has to
    // be put on one side: hidden, or listed here as part of the API users call.
    [Fact]
    public void OnlyTheUserFacingApi_IsVisibleInIntelliSense()
    {
        static bool Hidden(MemberInfo m) =>
            m.GetCustomAttribute<System.ComponentModel.EditorBrowsableAttribute>()?.State == System.ComponentModel.EditorBrowsableState.Never;
        string[] userFacing =
        [
            "RustCallbacks", "RustDiagnostics", "RustErrorCode", "RustFfiException", "RustLeakEventArgs", "RustLibrary",
            "RustMemoryManager`1", "RustPoolStats", "RustRuntimeOptions", "RustSafeHandle", "RustTaskBridge",
        ];
        Assert.Equal(userFacing, typeof(RustLibrary).Assembly.GetExportedTypes()
            .Where(t => !t.IsNested && !Hidden(t)).Select(t => t.Name).Order(StringComparer.Ordinal));

        static IEnumerable<string> Visible(Type t) => t
            .GetMembers(BindingFlags.Public | BindingFlags.Static | BindingFlags.DeclaredOnly)
            .Where(m => m is not MethodInfo { IsSpecialName: true } && !Hidden(m))
            .Select(m => m.Name).Distinct().Order(StringComparer.Ordinal);
        Assert.Equal(["LiveCallbacks", "LiveCancellationSources", "PendingAsyncCalls", "UnhandledException"], Visible(typeof(RustCallbacks)));
        Assert.Equal(["DefaultMaxPooledContexts", "LiveHandles", "MaxPooledContexts"], Visible(typeof(RustTaskBridge)));
    }

    [Fact]
    public unsafe void Pins_AreRefCounted()
    {
        long drops = Interlocked.Read(ref s_fakeDrops);
        byte value = 7;
        var owner = new RustMemoryManager<byte>(FakeSlice(&value, 1));
        MemoryHandle a = owner.Memory.Pin();
        MemoryHandle b = owner.Memory.Pin();
        ((IDisposable)owner).Dispose();
        ((IDisposable)owner).Dispose(); // idempotent
        a.Dispose();
        Assert.Equal(drops, Interlocked.Read(ref s_fakeDrops));
        b.Dispose();
        Assert.Equal(drops + 1, Interlocked.Read(ref s_fakeDrops));
        Assert.Throws<ObjectDisposedException>(() => owner.Memory.Pin());
    }

    // N1: a concurrent pull throws instead of corrupting the source and crashing the process.
    [Fact]
    public async Task ConcurrentMoveNextAsync_Throws()
    {
        using var ops = StressOps.Create();
        await using var e = OpenEnumerator<ulong, ulong, IdentityConverter<ulong>>(TickStream(ops, 100));

        ValueTask<bool> first = e.MoveNextAsync();
        Assert.Throws<InvalidOperationException>(() => e.MoveNextAsync());
        Assert.True(await first);
        Assert.Equal(0UL, e.Current);
        Assert.True(await e.MoveNextAsync()); // usable again once the pull completed
    }

    // N5: a pull result that arrives after DisposeAsync is freed, not surfaced.
    [Fact]
    public async Task ResultAfterDispose_IsFreed()
    {
        using var ops = StressOps.Create();
        // The cursor is never pulled, so its item type is irrelevant; the late result is injected below.
        var e = OpenEnumerator<FfiOwnedSlice, IMemoryOwner<byte>, OwnedSliceConverter<byte>>(CountStream(ops));
        await e.DisposeAsync();

        Assert.Equal(1, CompleteWithFakeError(e));
        Assert.Null(e.Current);
    }

    // N2: a throwing Unpin still releases the result Rust handed over.
    [Fact]
    public async Task ThrowingUnpin_FailsTaskWithoutLeakingResult()
    {
        using var ops = StressOps.Create();
        using var input = new ThrowingUnpinManager(new byte[64]);
        long live = NativeMethods.Library.LiveBuffers;
        using var cts = new CancellationTokenSource();

        var error = await Assert.ThrowsAsync<InvalidOperationException>(() => ops.TransformAsync(input.Memory, cts.Token).AsTask());

        Assert.Equal("unpin boom", error.Message);
        Assert.Equal(live, NativeMethods.Library.LiveBuffers);
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    // N3: Complete runs inside [UnmanagedCallersOnly]; no other assembly may override it.
    [Fact]
    public void CallContext_CannotBeDerivedOutsideRuntime()
    {
        MethodInfo complete = typeof(RustCallContext).GetMethod("Complete", BindingFlags.Instance | BindingFlags.NonPublic)!;
        Assert.True(complete.IsFamilyAndAssembly);
        Assert.All(typeof(RustCallContext).GetConstructors(BindingFlags.Instance | BindingFlags.NonPublic | BindingFlags.Public),
            c => Assert.True(c.IsFamilyAndAssembly));
    }

    // N4: the message buffer is freed even when decoding it throws.
    [Fact]
    public unsafe void ToException_FreesMessageWhenDecodingThrows()
    {
        long drops = Interlocked.Read(ref s_fakeDrops);
        byte value = 0;
        var error = new FfiError { Code = (int)RustErrorCode.Error, Message = FakeSlice(&value, (nuint)int.MaxValue + 1) };
        Assert.Throws<OverflowException>(() => error.ToException());
        Assert.Equal(drops + 1, Interlocked.Read(ref s_fakeDrops));
    }

    [Fact]
    public async Task AlreadyCancelledToken_CompletesAsCancelled()
    {
        using var ops = StressOps.Create();
        using var cts = new CancellationTokenSource();
        cts.Cancel();
        var error = await Assert.ThrowsAnyAsync<OperationCanceledException>(() => ops.DelayAsync(10_000, cts.Token).AsTask());
        Assert.Equal(cts.Token, error.CancellationToken);
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    // A2: the loaded library and the runtime agree on the ABI version.
    [Fact]
    public unsafe void AbiVersion_MatchesLoadedLibrary()
    {
        var version = (delegate* unmanaged[Cdecl]<uint>)NativeMethods.Library.GetExport("taskferry_abi_version");
        Assert.Equal(RustLibrary.AbiVersion, version());
        RustLibrary.CheckAbiVersion(RustLibrary.AbiVersion);
    }

    [Fact]
    public void AbiVersion_MismatchOrMissing_Throws()
    {
        var mismatch = Assert.Throws<InvalidOperationException>(() => RustLibrary.CheckAbiVersion(RustLibrary.AbiVersion + 1));
        Assert.Contains($"ABI version {RustLibrary.AbiVersion + 1}", mismatch.Message);
        Assert.Contains($"expects ABI version {RustLibrary.AbiVersion}", mismatch.Message);
        Assert.Contains("taskferry-core", mismatch.Message);

        var missing = Assert.Throws<InvalidOperationException>(() => RustLibrary.CheckAbiVersion(null));
        Assert.Contains("taskferry_abi_version", missing.Message);
    }

    /// <summary>Delivers a failed pull with a fake error message to <paramref name="e"/>; returns how often the message was freed.</summary>
    private static unsafe long CompleteWithFakeError(RustBatchAsyncEnumerator<FfiOwnedSlice, IMemoryOwner<byte>, OwnedSliceConverter<byte>> e)
    {
        long drops = Interlocked.Read(ref s_fakeDrops);
        byte value = (byte)'x';
        FfiOutcome<nuint> late = new() { Err = new FfiError { Code = (int)RustErrorCode.Error, Message = FakeSlice(&value, 1) } };
        e.InvokeComplete(&late);
        return Interlocked.Read(ref s_fakeDrops) - drops;
    }

    private static unsafe nint TickStream(StressOps ops, ulong intervalMs)
    {
        FfiOutcome<nint> outcome = default;
        var open = (delegate* unmanaged[Cdecl]<nint, ulong, FfiOutcome<nint>*, void>)Export("StressOps", "tick_stream");
        open(ops.DangerousGetHandle(), intervalMs, &outcome);
        return outcome.Unwrap();
    }

    private static unsafe nint CountStream(StressOps ops)
    {
        FfiOutcome<nint> outcome = default;
        var open = (delegate* unmanaged[Cdecl]<nint, uint, FfiOutcome<nint>*, void>)Export("StressOps", "count_stream");
        open(ops.DangerousGetHandle(), 1, &outcome);
        return outcome.Unwrap();
    }

    /// <summary>
    /// Resolves a generated export by its stable prefix: symbols are
    /// <c>tfy_&lt;crate&gt;__&lt;Struct&gt;__&lt;fn&gt;_&lt;sighash&gt;</c> and the generator keeps one
    /// cache field per symbol in <c>__TaskferryNative_&lt;Library&gt;</c>.
    /// </summary>
    private static nint Export(string type, string method)
    {
        string prefix = $"__s_tfy_taskferry_example__{type}__{method}_";
        FieldInfo field = typeof(StressOps).Assembly.GetTypes()
            .Single(t => t.Name.StartsWith("__TaskferryNative", StringComparison.Ordinal))
            .GetFields(BindingFlags.NonPublic | BindingFlags.Static)
            .Single(f => f.Name.StartsWith(prefix, StringComparison.Ordinal) && f.Name.Length == prefix.Length + 8);
        return NativeMethods.Library.GetExport(field.Name["__s_".Length..]);
    }

    private static RustBatchAsyncEnumerator<TNative, T, TConv> OpenEnumerator<TNative, T, TConv>(nint cursor)
        where TNative : unmanaged
        where TConv : IFfiConverter<TNative, T> =>
        new(NativeMethods.Library, cursor, default);

    /// <summary>Pins a managed array, but its <see cref="Unpin"/> throws.</summary>
    private sealed unsafe class ThrowingUnpinManager(byte[] data) : MemoryManager<byte>
    {
        public override Span<byte> GetSpan() => data;

        public override MemoryHandle Pin(int elementIndex = 0)
        {
            GCHandle handle = GCHandle.Alloc(data, GCHandleType.Pinned);
            // SAFETY: the array is pinned by `handle` until the MemoryHandle is disposed.
            return new MemoryHandle((byte*)handle.AddrOfPinnedObject() + elementIndex, handle, this);
        }

        public override void Unpin() => throw new InvalidOperationException("unpin boom");

        protected override void Dispose(bool disposing) { }
    }
}
