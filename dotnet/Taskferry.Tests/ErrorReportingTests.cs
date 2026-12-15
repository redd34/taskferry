using Taskferry.Runtime;
using TaskferryExample;
using Xunit;

namespace Taskferry.Tests;

/// <summary>Panic locations and backtraces, application error codes, and aborted Rust tasks.</summary>
public class ErrorReportingTests
{
    private const string Source = "error_ops.rs:";

    [Fact]
    public void SyncPanic_CarriesLocation()
    {
        using var ops = ErrorOps.Create();
        var error = Assert.Throws<RustFfiException>(() => ops.PanicSync());
        Assert.True(error.IsPanic);
        Assert.Equal("Rust panic: sync located", error.Message);
        Assert.Contains(Source, error.RustLocation);
        Assert.Contains($"at Rust {error.RustLocation}", error.ToString());
        Assert.Equal(0, error.ErrorCode);
    }

    [Theory]
    [InlineData(false)] // inline first poll, on this thread
    [InlineData(true)]  // on a Tokio worker
    public async Task AsyncPanic_CarriesLocation(bool afterYield)
    {
        using var ops = ErrorOps.Create();
        var error = await Assert.ThrowsAsync<RustFfiException>(() => ops.PanicAsync(afterYield).AsTask());
        Assert.True(error.IsPanic);
        Assert.Contains("async located", error.Message);
        Assert.Contains(Source, error.RustLocation);
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task StreamPanic_CarriesLocation()
    {
        using var ops = ErrorOps.Create();
        var items = new List<uint>();
        var error = await Assert.ThrowsAsync<RustFfiException>(async () =>
        {
            await foreach (uint item in ops.PanicStream()) items.Add(item);
        });
        Assert.Equal(new uint[] { 1 }, items);
        Assert.True(error.IsPanic);
        Assert.Contains("stream located", error.Message);
        Assert.Contains(Source, error.RustLocation);
    }

    [Fact]
    public async Task Backtrace_IsCapturedOnlyWhenEnabled_AndFreed()
    {
        using var ops = ErrorOps.Create();
        long buffers = NativeMethods.Library.LiveBuffers;
        try
        {
            NativeMethods.Library.SetBacktraceCapture(true);
            var sync = Assert.Throws<RustFfiException>(() => ops.PanicSync());
            Assert.False(string.IsNullOrWhiteSpace(sync.RustBacktrace));
            Assert.Contains("--- Rust backtrace ---", sync.ToString());
            var async = await Assert.ThrowsAsync<RustFfiException>(() => ops.PanicAsync(true).AsTask());
            Assert.False(string.IsNullOrWhiteSpace(async.RustBacktrace));

            NativeMethods.Library.SetBacktraceCapture(false);
            var off = Assert.Throws<RustFfiException>(() => ops.PanicSync());
            Assert.Null(off.RustBacktrace);
            Assert.Contains(Source, off.RustLocation);
        }
        finally
        {
            NativeMethods.Library.ResetBacktraceCapture();
        }
        Assert.Equal(buffers, NativeMethods.Library.LiveBuffers); // message, location, backtrace freed
    }

    [Fact]
    public void ToString_CapsTheRustBacktrace_ButRustBacktraceKeepsAllOfIt()
    {
        string full = string.Join("\n", Enumerable.Range(0, 100).Select(i => $"  {i}: frame_{i}"));
        var e = new RustFfiException("boom", RustErrorCode.Panic, 0, "src/lib.rs:1:1", full);
        Assert.Equal(full, e.RustBacktrace);
        string text = e.ToString();
        Assert.Contains("  19: frame_19", text);
        Assert.DoesNotContain("frame_20", text);
        Assert.Contains("... 80 more lines (see RustFfiException.RustBacktrace)", text);

        string shortTrace = "  0: main";
        Assert.EndsWith($"--- Rust backtrace ---{Environment.NewLine}{shortTrace}",
            new RustFfiException("boom", RustErrorCode.Panic, 0, null, shortTrace).ToString());
    }

    [Fact]
    public async Task ErrorCodes_RoundTrip()
    {
        using var ops = ErrorOps.Create();
        var coded = Assert.Throws<RustFfiException>(() => ops.FailWithCode(42));
        Assert.Equal((RustErrorCode.Error, 42, "coded failure"), (coded.Code, coded.ErrorCode, coded.Message));
        Assert.Null(coded.RustLocation);
        Assert.Null(coded.RustBacktrace);

        var codedAsync = await Assert.ThrowsAsync<RustFfiException>(() => ops.FailWithCodeAsync(int.MinValue).AsTask());
        Assert.Equal(int.MinValue, codedAsync.ErrorCode);

        Assert.Equal(1u, ops.Lookup("one"));
        var forbidden = Assert.Throws<RustFfiException>(() => ops.Lookup("secret"));
        Assert.Equal((403, "forbidden"), (forbidden.ErrorCode, forbidden.Message));
        Assert.Equal(404, Assert.Throws<RustFfiException>(() => ops.Lookup("missing")).ErrorCode);

        // A plain `?` keeps working and carries no code.
        var parse = Assert.Throws<RustFfiException>(() => ops.Parse("x"));
        Assert.Equal((RustErrorCode.Error, 0), (parse.Code, parse.ErrorCode));
    }

    [Fact]
    public async Task AbortedTask_IsNotACancellation()
    {
        var error = await Assert.ThrowsAsync<RustFfiException>(() => StartAborted(default).AsTask());
        Assert.True(error.IsAborted);
        Assert.Equal(RustErrorCode.Aborted, error.Code);
        Assert.Contains("dropped before it completed", error.Message);
        Assert.Equal(0, RustTaskBridge.LiveHandles);

        static unsafe ValueTask<uint> StartAborted(CancellationToken token)
        {
            var context = RustTaskContext<uint, uint, IdentityConverter<uint>>.Rent(NativeMethods.Library, token);
            var aborted = (delegate* unmanaged[Cdecl]<nint, delegate* unmanaged[Cdecl]<nint, void*, void>, void>)
                NativeMethods.Library.GetExport("taskferry_example_aborted_async");
            // SAFETY: the export takes the context's GCHandle and the static completion callback.
            aborted(context.BeginCall(), RustTaskBridge.Callback);
            return new ValueTask<uint>(context, context.Start(0));
        }
    }

    [Fact]
    public void Aborted_MapsToCancellationOnlyWhenTheTokenWasCancelled()
    {
        using var cts = new CancellationTokenSource();
        cts.Cancel();
        var error = new FfiError { Code = (int)RustErrorCode.Aborted };
        var cancelled = Assert.IsType<OperationCanceledException>(error.ToException(cts.Token));
        Assert.Equal(cts.Token, cancelled.CancellationToken);
        Assert.True(Assert.IsType<RustFfiException>(error.ToException()).IsAborted);
    }
}
