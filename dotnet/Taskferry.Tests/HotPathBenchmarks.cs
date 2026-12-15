using BenchmarkDotNet.Attributes;
using BenchmarkDotNet.Configs;
using BenchmarkDotNet.Jobs;
using BenchmarkDotNet.Toolchains.InProcess.Emit;
using TaskferryExample;
using NoopTask = System.Threading.Tasks.ValueTask<uint>;

namespace Taskferry.Tests;

/// <summary>
/// Per-call bridge overhead: async / sync no-op calls, string arguments and stream items.
/// Loops run <see cref="Calls"/> operations per invocation so the benchmark's own async
/// state machine does not show up in the per-operation allocation numbers.
/// </summary>
[MemoryDiagnoser]
[Config(typeof(InProcessConfig))]
public class HotPathBenchmarks
{
    private sealed class InProcessConfig : ManualConfig
    {
        public InProcessConfig() => AddJob(Job.ShortRun.WithWarmupCount(3).WithIterationCount(8).WithToolchain(InProcessEmitToolchain.Instance));
    }

    private const int Calls = 1_000;
    private const int StreamItems = 100_000;
    private const string Text = "the quick brown fox jumps over it"; // 32 bytes

    private PerfOps _ops = null!;
    private readonly CancellationTokenSource _cts = new();
    private readonly NoopTask[] _inFlight = new NoopTask[Calls];

    [GlobalSetup]
    public void Setup() => _ops = PerfOps.Create();

    [GlobalCleanup]
    public void Cleanup()
    {
        _ops.Dispose();
        _cts.Dispose();
    }

    [Benchmark]
    public uint SyncNoop() => _ops.Noop();

    [Benchmark(OperationsPerInvoke = Calls)]
    public async Task<uint> AsyncNoop()
    {
        uint sum = 0;
        for (int i = 0; i < Calls; i++) sum += await _ops.NoopAsync();
        return sum;
    }

    [Benchmark(OperationsPerInvoke = Calls)]
    public async Task<uint> AsyncNoopWithToken()
    {
        uint sum = 0;
        for (int i = 0; i < Calls; i++) sum += await _ops.NoopAsync(_cts.Token);
        return sum;
    }

    /// <summary>{Calls} calls in flight at once: per-call CPU cost without the wake-up latency.</summary>
    [Benchmark(OperationsPerInvoke = Calls)]
    public async Task<uint> AsyncNoopPipelined()
    {
        for (int i = 0; i < Calls; i++) _inFlight[i] = _ops.NoopAsync();
        uint sum = 0;
        for (int i = 0; i < Calls; i++) sum += await _inFlight[i];
        return sum;
    }

    [Benchmark(OperationsPerInvoke = Calls)]
    public async Task<uint> AsyncNoopPipelinedWithToken()
    {
        for (int i = 0; i < Calls; i++) _inFlight[i] = _ops.NoopAsync(_cts.Token);
        uint sum = 0;
        for (int i = 0; i < Calls; i++) sum += await _inFlight[i];
        return sum;
    }

    [Benchmark]
    public ulong SyncStr() => _ops.StrLen(Text);

    [Benchmark(OperationsPerInvoke = Calls)]
    public async Task<ulong> AsyncStr()
    {
        ulong sum = 0;
        for (int i = 0; i < Calls; i++) sum += await _ops.StrLenAsync(Text);
        return sum;
    }

    /// <summary>Per-item cost of a 100k-item stream of ready <c>u32</c>s.</summary>
    [Benchmark(OperationsPerInvoke = StreamItems)]
    public async Task<uint> StreamItem()
    {
        uint sum = 0;
        await foreach (uint i in _ops.Range(StreamItems)) sum += i;
        return sum;
    }

    private const int OwnedStreamItems = 10_000;

    /// <summary>Per-item cost of a 10k-item stream of ready <c>String</c>s ("w0".."w9999").</summary>
    [Benchmark(OperationsPerInvoke = OwnedStreamItems)]
    public async Task<int> StreamString()
    {
        int length = 0;
        await foreach (string s in _ops.Words(OwnedStreamItems)) length += s.Length;
        return length;
    }

    /// <summary>Per-item cost of a 10k-item stream of ready 16-byte <c>Vec&lt;u8&gt;</c>s (each owner disposed).</summary>
    [Benchmark(OperationsPerInvoke = OwnedStreamItems)]
    public async Task<int> StreamVec()
    {
        int length = 0;
        await foreach (var owner in _ops.Chunks(OwnedStreamItems, 16))
        {
            using (owner) length += owner.Memory.Length;
        }
        return length;
    }

    /// <summary>Per-item cost of a 10k-item stream of ready <c>Option&lt;String&gt;</c>s.</summary>
    [Benchmark(OperationsPerInvoke = OwnedStreamItems)]
    public async Task<int> StreamOptionString()
    {
        int length = 0;
        await foreach (string? s in _ops.MaybeWords(OwnedStreamItems)) length += s?.Length ?? 0;
        return length;
    }
}
