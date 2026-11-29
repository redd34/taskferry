using System.Buffers;
using System.Reflection;
using System.Runtime.InteropServices;
using BenchmarkDotNet.Attributes;
using BenchmarkDotNet.Columns;
using BenchmarkDotNet.Configs;
using BenchmarkDotNet.Jobs;
using BenchmarkDotNet.Reports;
using BenchmarkDotNet.Running;
using BenchmarkDotNet.Toolchains.InProcess.Emit;
using TaskferryExample;

namespace Taskferry.Tests;

/// <summary>
/// In-process job (the generated benchmark project would not have the native library next to
/// it). <c>TASKFERRY_BENCH_QUICK=1</c> (<c>bench.sh --quick</c>) uses a short run instead of
/// the default job. Adds the <see cref="NativeAllocatedColumn"/>.
/// </summary>
internal sealed class FfiBenchConfig : ManualConfig
{
    public FfiBenchConfig()
    {
        Job job = Environment.GetEnvironmentVariable("TASKFERRY_BENCH_QUICK") == "1" ? Job.ShortRun : Job.Default;
        AddJob(job.WithToolchain(InProcessEmitToolchain.Instance));
        AddColumn(new NativeAllocatedColumn());
    }
}

/// <summary>Hand-written P/Invoke baselines against the plain <c>extern "C"</c> exports in stress_ops.rs.</summary>
internal static unsafe partial class RawNative
{
    private const string Lib = "taskferry_example";

    [LibraryImport(Lib, EntryPoint = "taskferry_bench_noop")]
    public static partial void Noop();

    /// <summary>Pinned span in, caller-provided span out: the fair zero-copy baseline.</summary>
    [LibraryImport(Lib, EntryPoint = "taskferry_bench_xor_into")]
    public static partial void XorInto(ReadOnlySpan<byte> input, Span<byte> output, nuint len);

    /// <summary>Marshalled <c>byte[]</c> in, native buffer out (copied to a new <c>byte[]</c> by <see cref="XorCopy"/>).</summary>
    [LibraryImport(Lib, EntryPoint = "taskferry_bench_xor_alloc")]
    public static partial byte* XorAlloc(byte[] input, nuint len);

    [LibraryImport(Lib, EntryPoint = "taskferry_bench_free")]
    public static partial void Free(byte* ptr, nuint len);

    [LibraryImport(Lib, EntryPoint = "taskferry_bench_allocated_bytes")]
    public static partial ulong AllocatedBytes();

    /// <summary>The classic copying API: <c>byte[] Transform(byte[])</c>.</summary>
    public static byte[] XorCopy(byte[] input)
    {
        byte* native = XorAlloc(input, (nuint)input.Length);
        try
        {
            // SAFETY: `native` holds `input.Length` bytes until `Free` below.
            return new ReadOnlySpan<byte>(native, input.Length).ToArray();
        }
        finally
        {
            Free(native, (nuint)input.Length);
        }
    }
}

/// <summary>Per-call overhead: no-op calls through taskferry versus hand-written P/Invoke.</summary>
[MemoryDiagnoser]
[Config(typeof(FfiBenchConfig))]
public class CallOverheadBenchmarks
{
    private StressOps _ops = null!;
    private CancellationTokenSource _cts = null!;

    [GlobalSetup]
    public void Setup()
    {
        _ops = StressOps.Create();
        _cts = new CancellationTokenSource();
    }

    [GlobalCleanup]
    public void Cleanup()
    {
        _ops.Dispose();
        _cts.Dispose();
    }

    [Benchmark(Baseline = true)]
    public void RawLibraryImport_Sync() => RawNative.Noop();

    [Benchmark]
    public void Taskferry_Sync() => _ops.Noop();

    [Benchmark]
    public Task TaskRun_RawLibraryImport() => Task.Run(RawNative.Noop);

    [Benchmark]
    public ValueTask Taskferry_Async() => _ops.NoopAsync();

    [Benchmark]
    public ValueTask Taskferry_Async_WithToken() => _ops.NoopAsync(_cts.Token);
}

/// <summary>
/// Buffer round trips (XOR every byte). Baseline: hand-written P/Invoke with the input pinned
/// and the output written into a caller-provided span (no copies, no allocation per call).
/// </summary>
[MemoryDiagnoser]
[Config(typeof(FfiBenchConfig))]
public class BufferBenchmarks
{
    [Params(64, 4 << 10, 64 << 10, 1 << 20)]
    public int Size { get; set; }

    private byte[] _input = null!;
    private byte[] _output = null!;
    private StressOps _ops = null!;

    [GlobalSetup]
    public void Setup()
    {
        _input = new byte[Size];
        _output = new byte[Size];
        new Random(42).NextBytes(_input);
        _ops = StressOps.Create();
    }

    [GlobalCleanup]
    public void Cleanup() => _ops.Dispose();

    [Benchmark(Baseline = true)]
    public byte PinnedSpanIn_CallerSpanOut()
    {
        RawNative.XorInto(_input, _output, (nuint)_input.Length);
        return _output[0];
    }

    /// <summary>Input pinned by the marshaller, output copied from native into a new <c>byte[]</c>.</summary>
    [Benchmark]
    public byte MarshalledByteArray_Copying() => RawNative.XorCopy(_input)[0];

    /// <summary>Rust allocates the output; .NET reads it in place and frees it on Dispose.</summary>
    [Benchmark]
    public byte Taskferry_Sync()
    {
        using IMemoryOwner<byte> owner = _ops.Transform(_input);
        return owner.Memory.Span[0];
    }

    [Benchmark]
    public async Task<byte> Taskferry_Async()
    {
        using IMemoryOwner<byte> owner = await _ops.TransformAsync(_input);
        return owner.Memory.Span[0];
    }
}

/// <summary>Pull-based <c>IAsyncEnumerable&lt;uint&gt;</c> throughput; Mean is per item.</summary>
[MemoryDiagnoser]
[Config(typeof(FfiBenchConfig))]
public class StreamBenchmarks
{
    private const int Items = 10_000;
    private StressOps _ops = null!;

    [GlobalSetup]
    public void Setup() => _ops = StressOps.Create();

    [GlobalCleanup]
    public void Cleanup() => _ops.Dispose();

    [Benchmark(OperationsPerInvoke = Items)]
    public async Task<uint> Taskferry_StreamU32()
    {
        uint last = 0;
        await foreach (uint item in _ops.CountStream(Items)) last = item;
        return last;
    }
}

/// <summary>
/// Bytes allocated by the Rust library per operation (its counting global allocator). Measured
/// after the run, in-process, by invoking the benchmark method on a fresh instance.
/// </summary>
internal sealed class NativeAllocatedColumn : IColumn
{
    private const int Invocations = 200;

    public string Id => nameof(NativeAllocatedColumn);
    public string ColumnName => "Native Allocated";
    public bool AlwaysShow => true;
    public ColumnCategory Category => ColumnCategory.Metric;
    public int PriorityInCategory => 0;
    public bool IsNumeric => true;
    public UnitType UnitType => UnitType.Size;
    public string Legend => "Bytes allocated by Rust per operation (counting global allocator)";
    public bool IsAvailable(Summary summary) => true;
    public bool IsDefault(Summary summary, BenchmarkCase benchmarkCase) => false;
    public string GetValue(Summary summary, BenchmarkCase benchmarkCase) => GetValue(summary, benchmarkCase, SummaryStyle.Default);

    public string GetValue(Summary summary, BenchmarkCase benchmarkCase, SummaryStyle style)
    {
        var descriptor = benchmarkCase.Descriptor;
        object instance = Activator.CreateInstance(descriptor.Type)!;
        foreach (var parameter in benchmarkCase.Parameters.Items)
        {
            descriptor.Type.GetProperty(parameter.Name)!.SetValue(instance, parameter.Value);
        }
        descriptor.GlobalSetupMethod?.Invoke(instance, null);
        try
        {
            Invoke(descriptor.WorkloadMethod, instance); // warm-up (lazy statics, first-call paths)
            ulong before = RawNative.AllocatedBytes();
            for (int i = 0; i < Invocations; i++) Invoke(descriptor.WorkloadMethod, instance);
            double perOp = (double)(RawNative.AllocatedBytes() - before) / Invocations / descriptor.OperationsPerInvoke;
            return $"{perOp:N0} B";
        }
        finally
        {
            descriptor.GlobalCleanupMethod?.Invoke(instance, null);
        }
    }

    private static void Invoke(MethodInfo method, object instance)
    {
        if (method.Invoke(instance, null) is Task task) task.GetAwaiter().GetResult();
    }
}
