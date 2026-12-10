using System.Buffers;
using BenchmarkDotNet.Attributes;
using BenchmarkDotNet.Configs;
using BenchmarkDotNet.Jobs;
using BenchmarkDotNet.Toolchains.InProcess.Emit;

namespace TokenizerShowcase;

/// <summary>
/// In-process job (a generated benchmark project would not have the native library next to it).
/// <c>TASKFERRY_BENCH_QUICK=1</c> (<c>showcase.sh --quick</c>) uses a short run.
/// </summary>
internal sealed class ShowcaseBenchConfig : ManualConfig
{
    public ShowcaseBenchConfig()
    {
        Job job = Environment.GetEnvironmentVariable("TASKFERRY_BENCH_QUICK") == "1" ? Job.ShortRun : Job.Default;
        AddJob(job.WithToolchain(InProcessEmitToolchain.Instance));
    }
}

/// <summary>
/// Per-call cost on a fixed sample of <see cref="Calls"/> corpus paragraphs (every 10th), one
/// caller. Results are per paragraph. Concurrency and latency percentiles are in the
/// <c>throughput</c> command instead.
/// </summary>
[MemoryDiagnoser]
[Config(typeof(ShowcaseBenchConfig))]
public class TokenizerBenchmarks
{
    private const int Calls = 4 * Harness.BatchSize;

    private Workload _w = null!;
    private string[] _texts = null!;
    private byte[][] _utf8 = null!;
    private TextBatch[] _batches = null!;

    [Params("gpt2", "bert-base-uncased")]
    public string Model { get; set; } = "gpt2";

    [GlobalSetup]
    public void Setup()
    {
        _w = Workload.Load(Model);
        int[] sample = [.. Enumerable.Range(0, _w.Texts.Length).Where(i => i % 10 == 0).Take(Calls)];
        _texts = [.. sample.Select(i => _w.Texts[i])];
        _utf8 = [.. sample.Select(i => _w.Utf8[i])];
        _batches = [.. _texts.Chunk(Harness.BatchSize).Select(TextBatch.Pack)];
    }

    [GlobalCleanup]
    public void Cleanup() => _w.Dispose();

    [Benchmark(Baseline = true, OperationsPerInvoke = Calls)]
    public int MlTokenizers_EncodeToIds()
    {
        int n = 0;
        foreach (string t in _texts) n += _w.Ml(t).Count;
        return n;
    }

    [Benchmark(OperationsPerInvoke = Calls)]
    public int Taskferry_Encode()
    {
        int n = 0;
        foreach (string t in _texts)
        {
            using IMemoryOwner<uint> ids = _w.Rust.Encode(t);
            n += ids.Memory.Length;
        }
        return n;
    }

    [Benchmark(OperationsPerInvoke = Calls)]
    public async Task<int> Taskferry_EncodeAsync()
    {
        int n = 0;
        foreach (byte[] t in _utf8)
        {
            using IMemoryOwner<uint> ids = await _w.Rust.EncodeAsync(t).ConfigureAwait(false);
            n += ids.Memory.Length;
        }
        return n;
    }

    [Benchmark(OperationsPerInvoke = Calls)]
    public int Taskferry_EncodeBatch()
    {
        int n = 0;
        foreach (TextBatch b in _batches)
        {
            using IMemoryOwner<uint> ids = _w.Rust.EncodeBatch(b.Utf8, b.Ends);
            n += ids.Memory.Length - b.Count;
        }
        return n;
    }
}
