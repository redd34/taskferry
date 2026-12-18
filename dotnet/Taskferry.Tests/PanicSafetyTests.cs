using Taskferry.Runtime;
using TaskferryExample;
using Xunit;

namespace Taskferry.Tests;

public class PanicSafetyTests
{
    [Fact]
    public async Task AsyncPanic_BecomesRustFfiException_AndRuntimeSurvives()
    {
        using var ops = StressOps.Create();
        var error = await Assert.ThrowsAsync<RustFfiException>(() => ops.PanicAsync().AsTask());
        Assert.True(error.IsPanic);
        Assert.Contains("boom", error.Message);

        // The Tokio worker that panicked is still usable.
        Assert.Equal(7ul, await ops.DelayAsync(7));
        Assert.Equal(3, ops.Add(1, 2));
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public void SyncPanic_BecomesRustFfiException()
    {
        using var ops = StressOps.Create();
        var error = Assert.Throws<RustFfiException>(() => ops.PanicSync());
        Assert.True(error.IsPanic);
        Assert.Contains("sync boom", error.Message);
        Assert.Equal(3, ops.Add(1, 2));
    }

    [Fact]
    public async Task RustError_BecomesRustFfiException()
    {
        using var ops = StressOps.Create();
        long buffersBefore = NativeMethods.Library.LiveBuffers;
        var error = await Assert.ThrowsAsync<RustFfiException>(() => ops.FailAsync("nope ✗").AsTask());
        Assert.Equal(RustErrorCode.Error, error.Code);
        Assert.Equal("nope ✗", error.Message);
        Assert.Equal(buffersBefore, NativeMethods.Library.LiveBuffers); // message buffer was freed
    }

    [Fact]
    public void ConstructorError_Throws()
    {
        var error = Assert.Throws<RustFfiException>(() => TokenizerEngine.Create("not json"u8));
        Assert.Equal(RustErrorCode.Error, error.Code);
    }

    [Fact]
    public async Task DisposedHandle_ThrowsWithoutLeaking()
    {
        var ops = StressOps.Create();
        ops.Dispose();
        using var cts = new CancellationTokenSource();
        Assert.Throws<ObjectDisposedException>(() => ops.Add(1, 2));
        await Assert.ThrowsAsync<ObjectDisposedException>(() => ops.TransformAsync(new byte[8], cts.Token).AsTask());
        await Assert.ThrowsAsync<ObjectDisposedException>(async () =>
        {
            await foreach (uint _ in ops.CountStream(1)) { }
        });
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    // A panicking Rust `Drop` in free_* / stream free / stream cancel must not abort the process.
    [Fact]
    public void PanickingDrop_OnDispose_DoesNotAbort()
    {
        var bomb = DropBomb.Create();
        Assert.Equal(7u, bomb.Ping());
        bomb.Dispose();

        using var next = DropBomb.Create();
        Assert.Equal(7u, next.Ping());
    }

    [Fact]
    public async Task PanickingStreamDrop_OnEarlyBreak_DoesNotAbort()
    {
        using var bomb = DropBomb.Create();
        await foreach (uint item in bomb.PendingStream())
        {
            Assert.Equal(0u, item);
            break; // DisposeAsync frees the cursor and drops the stream
        }
        Assert.Equal(7u, bomb.Ping());
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task PanickingStreamDrop_OnCancel_DoesNotAbort()
    {
        using var bomb = DropBomb.Create();
        using var cts = new CancellationTokenSource();
        await Assert.ThrowsAnyAsync<OperationCanceledException>(async () =>
        {
            // Cancelling between pulls drops the stream inside the cancel export.
            await foreach (uint _ in bomb.PendingStream(cts.Token)) cts.Cancel();
        });
        Assert.Equal(7u, bomb.Ping());
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }
}
