using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;

namespace Taskferry.Runtime;

/// <summary>Mirror of the Rust <c>CODE_*</c> constants: the category of a Rust error.</summary>
public enum RustErrorCode
{
    /// <summary>No error.</summary>
    None = 0,
    /// <summary>The Rust function returned an error (<c>RustResult::Err</c>).</summary>
    Error = 1,
    /// <summary>The Rust function panicked; the panic was caught at the boundary.</summary>
    Panic = 2,
    /// <summary>The call was cancelled; surfaces as an <see cref="OperationCanceledException"/>, not as a <see cref="RustFfiException"/>.</summary>
    Cancelled = 3,
    /// <summary>A stream has no more items; never surfaces as an exception.</summary>
    EndOfStream = 4,
    /// <summary>The Rust task was dropped before it completed (task abort, runtime shutdown) without being cancelled.</summary>
    Aborted = 5,
}

/// <summary>Mirror of Rust <c>FfiError</c>.</summary>
[StructLayout(LayoutKind.Sequential)]
[EditorBrowsable(EditorBrowsableState.Never)]
public unsafe struct FfiError
{
    /// <summary>A <see cref="RustErrorCode"/> value.</summary>
    public int Code;
    /// <summary>Application-defined code (Rust <c>RustError::error_code</c>), 0 when not set.</summary>
    public int ErrorCode;
    /// <summary>UTF-8 message, owned by the receiver.</summary>
    public FfiOwnedSlice Message;
    /// <summary>UTF-8 <c>file:line:col</c> of a panic, or the empty slice; owned by the receiver.</summary>
    public FfiOwnedSlice Location;
    /// <summary>UTF-8 backtrace of a panic, or the empty slice; owned by the receiver.</summary>
    public FfiOwnedSlice Backtrace;

    /// <summary>Frees the three Rust strings. Must be called at most once (or use <see cref="ToException"/>).</summary>
    public readonly void Free()
    {
        try
        {
            Message.Free();
        }
        finally
        {
            Location.Free();
            Backtrace.Free();
        }
    }

    /// <summary>
    /// Decodes and frees the strings. Must be called at most once. <see cref="RustErrorCode.Cancelled"/>, and
    /// <see cref="RustErrorCode.Aborted"/> when <paramref name="cancellationToken"/> was cancelled, become an
    /// <see cref="OperationCanceledException"/>; everything else a <see cref="RustFfiException"/>.
    /// </summary>
    public readonly Exception ToException(CancellationToken cancellationToken = default)
    {
        string message;
        string? location, backtrace;
        try
        {
            message = Decode(Message) ?? "";
            location = Decode(Location);
            backtrace = Decode(Backtrace);
        }
        finally
        {
            Free();
        }
        var code = (RustErrorCode)Code;
        return code == RustErrorCode.Cancelled || (code == RustErrorCode.Aborted && cancellationToken.IsCancellationRequested)
            ? new OperationCanceledException(cancellationToken)
            : new RustFfiException(message, code, ErrorCode, location, backtrace);
    }

    /// <summary>null for the empty (null) slice.</summary>
    private static string? Decode(FfiOwnedSlice s) =>
        // SAFETY: a non-null Ptr is a Rust-owned UTF-8 buffer of Len bytes, valid until Free().
        s.Ptr == null ? null : Encoding.UTF8.GetString((byte*)s.Ptr, checked((int)s.Len));
}

/// <summary>A Rust error, a caught Rust panic, or a Rust task that was dropped before completing.</summary>
public sealed class RustFfiException : Exception
{
    /// <summary>An exception of category <paramref name="code"/> without an application code, location or backtrace.</summary>
    public RustFfiException(string message, RustErrorCode code)
        : this(message, code, 0, null, null) { }

    /// <summary>An exception with everything a Rust error carries; <see cref="Exception.Message"/> is prefixed with "Rust panic: " for a panic.</summary>
    public RustFfiException(string message, RustErrorCode code, int errorCode, string? rustLocation, string? rustBacktrace)
        : base(code switch
        {
            RustErrorCode.Panic => $"Rust panic: {message}",
            RustErrorCode.Aborted when message.Length == 0 =>
                "The Rust task was dropped before it completed (task aborted or runtime shut down).",
            _ => message,
        })
    {
        Code = code;
        ErrorCode = errorCode;
        RustLocation = rustLocation;
        RustBacktrace = rustBacktrace;
    }

    /// <summary>The category: <see cref="RustErrorCode.Error"/>, <see cref="RustErrorCode.Panic"/> or <see cref="RustErrorCode.Aborted"/>.</summary>
    public RustErrorCode Code { get; }

    /// <summary>
    /// Application-defined code set by Rust (<c>RustError::with_code</c> / <c>ErrorCode</c> trait); 0 when not set.
    /// </summary>
    public int ErrorCode { get; }

    /// <summary><c>file:line:col</c> of a Rust panic; null otherwise.</summary>
    public string? RustLocation { get; }

    /// <summary>
    /// Backtrace of a Rust panic when capture is enabled (<c>RUST_BACKTRACE</c>, <c>TASKFERRY_BACKTRACE</c> or
    /// <see cref="RustLibrary.SetBacktraceCapture"/>); null otherwise.
    /// </summary>
    public string? RustBacktrace { get; }

    /// <summary>True for a caught Rust panic (<see cref="RustErrorCode.Panic"/>).</summary>
    public bool IsPanic => Code == RustErrorCode.Panic;

    /// <summary>True when the Rust task was dropped before it completed (<see cref="RustErrorCode.Aborted"/>).</summary>
    public bool IsAborted => Code == RustErrorCode.Aborted;

    /// <summary>Lines of <see cref="RustBacktrace"/> that <see cref="ToString"/> includes (about 10 frames).</summary>
    public const int BacktraceLinesInToString = 20;

    /// <summary>
    /// The .NET exception text, then the Rust location and the first <see cref="BacktraceLinesInToString"/> lines
    /// of the Rust backtrace (with a count of the lines left out); the full backtrace is <see cref="RustBacktrace"/>.
    /// </summary>
    public override string ToString()
    {
        string s = base.ToString();
        if (RustLocation is not null) s += $"{Environment.NewLine}   at Rust {RustLocation}";
        if (RustBacktrace is not null) s += $"{Environment.NewLine}--- Rust backtrace ---{Environment.NewLine}{Truncate(RustBacktrace)}";
        return s;
    }

    private static string Truncate(string backtrace)
    {
        string[] lines = backtrace.TrimEnd().Split('\n');
        if (lines.Length <= BacktraceLinesInToString) return backtrace;
        return string.Join("\n", lines, 0, BacktraceLinesInToString)
            + $"\n   ... {lines.Length - BacktraceLinesInToString} more lines (see RustFfiException.RustBacktrace)";
    }
}
