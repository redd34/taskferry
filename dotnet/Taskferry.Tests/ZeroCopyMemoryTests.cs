using System.Buffers;
using Taskferry.Runtime;
using TaskferryExample;
using Xunit;

namespace Taskferry.Tests;

public class ZeroCopyMemoryTests
{
    /// <summary>
    /// Must match <c>layout_matches_csharp</c> in taskferry-core/src/memory.rs. Written in terms of the
    /// pointer size <see cref="Abi.P"/>, so it also checks 32-bit processes (the win-x86 job).
    /// </summary>
    [Fact]
    public unsafe void LayoutParity()
    {
        int p = Abi.P;
        // CI's win-x86 job sets this, so a job that silently ran 64-bit fails instead of passing.
        if (Environment.GetEnvironmentVariable("TASKFERRY_EXPECT_POINTER_SIZE") is { Length: > 0 } expected)
            Assert.Equal(int.Parse(expected), p);
        Assert.Equal(p, sizeof(nint));
        Assert.Equal(2 * p, sizeof(FfiReadOnlySlice));
        Assert.Equal(4 * p, sizeof(FfiOwnedSlice));
        // FfiError: two int (8 bytes on every target), then three FfiOwnedSlice strings (4 * p each).
        Assert.Equal(8 + 12 * p, sizeof(FfiError));
        Assert.Equal(p + 8 + 12 * p, sizeof(FfiOutcome<byte>));
        Assert.Equal(5 * p + 8 + 12 * p, sizeof(FfiOutcome<FfiOwnedSlice>));

        FfiOutcome<byte> small = default;
        Assert.Equal(1, (byte*)&small.Value - (byte*)&small);
        Assert.Equal(p, (byte*)&small.Err - (byte*)&small);
        Assert.Equal(4, (byte*)&small.Err.ErrorCode - (byte*)&small.Err);
        Assert.Equal(8, (byte*)&small.Err.Message - (byte*)&small.Err);
        Assert.Equal(8 + 4 * p, (byte*)&small.Err.Location - (byte*)&small.Err);
        Assert.Equal(8 + 8 * p, (byte*)&small.Err.Backtrace - (byte*)&small.Err);
        FfiOutcome<FfiOwnedSlice> large = default;
        Assert.Equal(p, (byte*)&large.Value - (byte*)&large);
        Assert.Equal(5 * p, (byte*)&large.Err - (byte*)&large);
    }

    /// <summary>Phase 1 gate: a hand-wired export driven directly through the runtime, no generated code.</summary>
    [Fact]
    public async Task HandWired_AsyncTransform_ReturnsZeroCopyMemoryOwner()
    {
        byte[] input = [0x00, 0x0F, 0xF0, 0xFF];
        using IMemoryOwner<byte> owner = await Start(input);
        Assert.Equal(new byte[] { 0xFF, 0xF0, 0x0F, 0x00 }, owner.Memory.ToArray());

        static unsafe ValueTask<IMemoryOwner<byte>> Start(byte[] input)
        {
            var context = RustTaskContext<FfiOwnedSlice, IMemoryOwner<byte>, OwnedSliceConverter<byte>>.Rent(NativeMethods.Library, default);
            var transform = (delegate* unmanaged[Cdecl]<FfiReadOnlySlice, nint*, nint, delegate* unmanaged[Cdecl]<nint, void*, void>, void>)
                NativeMethods.Library.GetExport("taskferry_example_transform_async");
            // SAFETY: the context keeps `input` pinned until the completion callback.
            transform(context.Pin<byte>(input), null, context.BeginCall(), RustTaskBridge.Callback);
            return new ValueTask<IMemoryOwner<byte>>(context, context.Start(0));
        }
    }

    [Fact]
    public unsafe void Input_IsPassedWithoutCopy()
    {
        using var ops = StressOps.Create();
        byte[] data = new byte[1024];
        fixed (byte* p = data)
        {
            Assert.Equal((nuint)p, ops.SliceAddr(data));
        }
    }

    /// <summary>
    /// Async input: Rust reads the address only after compacting GCs ran while the call was
    /// pending. It must still equal the array's address, i.e. the array was pinned, not copied
    /// and not moved.
    /// </summary>
    [Fact]
    public async Task AsyncInput_IsPinnedWithoutCopy_AcrossCompactingGcs()
    {
        using var gate = Gate.Create();
        // Garbage allocated before the input: compaction would slide an unpinned input down.
        object?[]? garbage = Enumerable.Range(0, 1000).Select(i => new byte[64 + i]).ToArray<object?>();
        byte[] data = new byte[4096];
        ValueTask<ulong> task = gate.AddrWhenOpenAsync(data);
        Assert.True(await Poll.Until(() => gate.InFlight() == 1, TimeSpan.FromSeconds(5)));

        garbage = null;
        for (int i = 0; i < 3; i++) GC.Collect(2, GCCollectionMode.Aggressive, blocking: true, compacting: true);
        Assert.False(task.IsCompleted);
        gate.Open();
        ulong rustAddress = await task;

        unsafe
        {
            fixed (byte* p = data) Assert.Equal((ulong)p, rustAddress);
        }
    }

    [Fact]
    public async Task Output_IsTheRustBuffer_AndDisposeFreesIt()
    {
        using var ops = StressOps.Create();
        byte[] data = new byte[1 << 20];
        Random.Shared.NextBytes(data);
        long before = NativeMethods.Library.LiveBuffers;

        IMemoryOwner<byte> sync = ops.Transform(data);
        Assert.Equal(ops.LastBufferAddr(), AddressOf(sync));
        IMemoryOwner<byte> async = await ops.TransformAsync(data);
        Assert.Equal(ops.LastBufferAddr(), AddressOf(async));
        Assert.Equal(before + 2, NativeMethods.Library.LiveBuffers);

        for (int i = 0; i < data.Length; i++) Assert.Equal((byte)(data[i] ^ 0xFF), sync.Memory.Span[i]);
        Assert.True(sync.Memory.Span.SequenceEqual(async.Memory.Span));

        sync.Dispose();
        Assert.Equal(before + 1, NativeMethods.Library.LiveBuffers);
        sync.Dispose(); // idempotent: must not double-free
        async.Dispose();
        Assert.Equal(before, NativeMethods.Library.LiveBuffers);
        Assert.Throws<ObjectDisposedException>(() => sync.Memory.Span.Length);
    }

    /// <summary>
    /// A <see cref="Memory{T}"/> taken before <c>Dispose</c> (it no longer checks the owner) must not
    /// pin a disposed owner's buffer, neither while an earlier pin defers the free nor after it.
    /// </summary>
    [Fact]
    public void DisposedOwner_CannotBePinned()
    {
        using var ops = StressOps.Create();
        long before = NativeMethods.Library.LiveBuffers;
        IMemoryOwner<byte> owner = ops.Transform(new byte[16]);
        Memory<byte> memory = owner.Memory;
        MemoryHandle pinned = memory.Pin();

        owner.Dispose(); // still pinned: the free waits for the unpin
        Assert.Throws<ObjectDisposedException>(() => memory.Pin());
        pinned.Dispose();
        Assert.Equal(before, NativeMethods.Library.LiveBuffers);
        Assert.Throws<ObjectDisposedException>(() => memory.Pin());
    }

    [Fact]
    public void EmptyBuffers_RoundTrip()
    {
        using var ops = StressOps.Create();
        using IMemoryOwner<byte> owner = ops.Transform(ReadOnlySpan<byte>.Empty);
        Assert.Equal(0, owner.Memory.Length);
        Assert.Equal("Hello, !", ops.Greet(""));
    }

    private static unsafe nuint AddressOf(IMemoryOwner<byte> owner)
    {
        fixed (byte* p = owner.Memory.Span) return (nuint)p;
    }
}
