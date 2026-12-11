using System.Reflection;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;

[assembly: InternalsVisibleTo("Taskferry.Tests")]

namespace Taskferry.Runtime;

// Cross-FFI CancellationToken bridging: async calls use one-shot Rust `CancelCell`s, cancelled via
// `CancelCellCancel` and released via `CancelCellRelease` (protocol: see RustTaskContext). Streams
// cancel through their cursor (`StreamCancel`).

/// <summary>
/// A loaded Rust cdylib plus the <c>taskferry-core</c> exports every such library contains.
/// Calls go through unmanaged function pointers: no marshalling stubs, NativeAOT-safe.
/// </summary>
public sealed unsafe partial class RustLibrary
{
    private readonly nint _handle;
    internal readonly delegate* unmanaged[Cdecl]<nint, void> CancelCellCancel;
    internal readonly delegate* unmanaged[Cdecl]<nint, void> CancelCellRelease;
    internal readonly delegate* unmanaged[Cdecl]<nint, nint, delegate* unmanaged[Cdecl]<nint, void*, void>, void> StreamNext;
    internal readonly delegate* unmanaged[Cdecl]<nint, void*, nuint, nint, delegate* unmanaged[Cdecl]<nint, void*, void>, void> StreamNextBatch;
    internal readonly delegate* unmanaged[Cdecl]<nint, void> StreamCancel;
    internal readonly delegate* unmanaged[Cdecl]<nint, void> StreamFree;
    private readonly delegate* unmanaged[Cdecl]<long> _liveBuffers;
    private readonly delegate* unmanaged[Cdecl]<long> _liveCancelCells;

    /// <summary>Must equal <c>taskferry_core::ABI_VERSION</c> of every loaded library.</summary>
    public const uint AbiVersion = 3;

    public RustLibrary(nint handle)
    {
        _handle = handle;
        CheckAbiVersion(NativeLibrary.TryGetExport(handle, "taskferry_abi_version", out nint abiVersion)
            // SAFETY: the export is `extern "C" fn() -> u32` in every taskferry-core version that has it.
            ? ((delegate* unmanaged[Cdecl]<uint>)abiVersion)()
            : null);
        CancelCellCancel = (delegate* unmanaged[Cdecl]<nint, void>)GetExport("taskferry_cancel_cell_cancel");
        CancelCellRelease = (delegate* unmanaged[Cdecl]<nint, void>)GetExport("taskferry_cancel_cell_release");
        StreamNext = (delegate* unmanaged[Cdecl]<nint, nint, delegate* unmanaged[Cdecl]<nint, void*, void>, void>)GetExport("taskferry_stream_next");
        StreamNextBatch = (delegate* unmanaged[Cdecl]<nint, void*, nuint, nint, delegate* unmanaged[Cdecl]<nint, void*, void>, void>)GetExport("taskferry_stream_next_batch");
        StreamCancel = (delegate* unmanaged[Cdecl]<nint, void>)GetExport("taskferry_stream_cancel");
        StreamFree = (delegate* unmanaged[Cdecl]<nint, void>)GetExport("taskferry_stream_free");
        _liveBuffers = (delegate* unmanaged[Cdecl]<long>)GetExport("taskferry_live_buffers");
        _liveCancelCells = (delegate* unmanaged[Cdecl]<long>)GetExport("taskferry_live_cancel_cells");
        RustDiagnostics.Register(handle, this);
    }

    /// <summary>Loads <paramref name="name"/> using the standard native-library probing for <paramref name="assembly"/>.</summary>
    public static RustLibrary Load(string name, Assembly assembly) => new(NativeLibrary.Load(name, assembly, null));

    /// <summary>Throws unless <paramref name="nativeVersion"/> (null: export missing) matches <see cref="AbiVersion"/>.</summary>
    internal static void CheckAbiVersion(uint? nativeVersion)
    {
        if (nativeVersion == AbiVersion) return;
        string native = nativeVersion is { } v ? $"ABI version {v}" : "no taskferry_abi_version export (pre-handshake taskferry-core)";
        throw new InvalidOperationException(
            $"Taskferry ABI mismatch: the native library has {native}, but Taskferry.Runtime expects ABI version {AbiVersion}. " +
            "Upgrade the Taskferry.Runtime package or the taskferry-core crate so both use the same ABI version, then rebuild.");
    }

    public nint GetExport(string symbol) => NativeLibrary.GetExport(_handle, symbol);

    /// <summary>
    /// Captures a Rust backtrace into <see cref="RustFfiException.RustBacktrace"/> for every caught panic
    /// (<c>true</c>) or never (<c>false</c>), overriding <c>TASKFERRY_BACKTRACE</c> / <c>RUST_BACKTRACE</c>.
    /// Process-wide for this library, until <see cref="ResetBacktraceCapture"/>.
    /// </summary>
    public void SetBacktraceCapture(bool enabled) =>
        // SAFETY: the export is `extern "C" fn(u8)` in every ABI-3 taskferry-core.
        ((delegate* unmanaged[Cdecl]<byte, void>)GetExport("taskferry_set_backtrace_capture"))(enabled ? (byte)1 : (byte)0);

    /// <summary>
    /// Undoes <see cref="SetBacktraceCapture"/>: capture follows <c>TASKFERRY_BACKTRACE</c> /
    /// <c>RUST_BACKTRACE</c> again. Throws <see cref="EntryPointNotFoundException"/> for a library built with a
    /// taskferry-core that predates this export.
    /// </summary>
    public void ResetBacktraceCapture() =>
        // SAFETY: the export is `extern "C" fn()`; GetExport throws if the library does not have it.
        ((delegate* unmanaged[Cdecl]<void>)GetExport("taskferry_reset_backtrace_capture"))();

    /// <summary>Rust buffers of this library currently owned by .NET (all libraries: <see cref="RustDiagnostics.LiveBuffers"/>).</summary>
    public long LiveBuffers => _liveBuffers();

    /// <summary>Cancel cells of this library currently allocated, by either side (all libraries: <see cref="RustDiagnostics.LiveCancelCells"/>).</summary>
    public long LiveCancelCells => _liveCancelCells();
}
