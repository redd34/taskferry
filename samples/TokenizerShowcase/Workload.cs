using System.Runtime.InteropServices;
using System.Text;
using Microsoft.ML.Tokenizers;
using TaskferryExample;

namespace TokenizerShowcase;

/// <summary>One model loaded twice (Rust through taskferry, and Microsoft.ML.Tokenizers) plus the corpus.</summary>
public sealed class Workload : IDisposable
{
    public static readonly string[] Models = ["gpt2", "bert-base-uncased"];

    /// <summary>Directory written by scripts/fetch-showcase-data.sh.</summary>
    public static string DataDir { get; set; } = "target/showcase-data";

    public required string Name { get; init; }
    public required TokenizerEngine Rust { get; init; }

    /// <summary>Microsoft.ML.Tokenizers encode of one text, configured like the Hugging Face model.</summary>
    public required Func<string, IReadOnlyList<int>> Ml { get; init; }

    /// <summary>Corpus paragraphs: one request each.</summary>
    public required string[] Texts { get; init; }

    /// <summary><see cref="Texts"/> pre-encoded to UTF-8 (what <c>EncodeAsync</c> takes).</summary>
    public required byte[][] Utf8 { get; init; }

    /// <summary>The corpus in chunks of <see cref="Harness.BatchSize"/> paragraphs, packed for <c>EncodeBatch</c>.</summary>
    public required TextBatch[] Batches { get; init; }

    /// <summary>Whether Microsoft.ML.Tokenizers is expected to produce exactly the Hugging Face ids.</summary>
    public required bool ExpectExactParity { get; init; }

    public long Utf8Bytes => Utf8.Sum(b => (long)b.Length);

    public static Workload Load(string model)
    {
        string dir = Path.Combine(DataDir, model);
        if (!File.Exists(Path.Combine(dir, "tokenizer.json")))
        {
            throw new FileNotFoundException($"{dir}/tokenizer.json is missing: run scripts/fetch-showcase-data.sh first");
        }
        var rust = TokenizerEngine.Create(File.ReadAllBytes(Path.Combine(dir, "tokenizer.json")));
        Func<string, IReadOnlyList<int>> ml;
        if (model == "gpt2")
        {
            // The GPT-2 vocabulary and pre-tokenization regex (Microsoft.ML.Tokenizers.Data.Gpt2).
            var tiktoken = TiktokenTokenizer.CreateForModel("gpt2");
            ml = s => tiktoken.EncodeToIds(s);
        }
        else
        {
            // bert-base-uncased's tokenizer.json: BertNormalizer(lowercase, strip accents, CJK split) + WordPiece.
            var bert = BertTokenizer.Create(Path.Combine(dir, "vocab.txt"), new BertOptions
            {
                LowerCaseBeforeTokenization = true,
                RemoveNonSpacingMarks = true,
                IndividuallyTokenizeCjk = true,
            });
            ml = s => bert.EncodeToIds(s, addSpecialTokens: false);
        }
        string[] texts = LoadCorpus();
        return new Workload
        {
            Name = model,
            Rust = rust,
            Ml = ml,
            Texts = texts,
            Utf8 = [.. texts.Select(Encoding.UTF8.GetBytes)],
            Batches = [.. texts.Chunk(Harness.BatchSize).Select(TextBatch.Pack)],
            // BertTokenizer drops Unicode symbols (+ $ ^ ™) and keeps '_' inside words; HF BERT splits both off.
            ExpectExactParity = model == "gpt2",
        };
    }

    /// <summary>Paragraphs (blank-line separated, hard line wraps joined) of the corpus.</summary>
    public static string[] LoadCorpus()
    {
        string text = File.ReadAllText(Path.Combine(DataDir, "corpus.txt")).Replace("\r\n", "\n");
        return
        [
            .. text.Split("\n\n")
                .Select(p => p.Replace('\n', ' ').Trim())
                .Where(p => p.Length > 0),
        ];
    }

    public void Dispose() => Rust.Dispose();
}

/// <summary>Texts packed back to back as UTF-8, with the end offset of each (the input of <c>EncodeBatch</c>).</summary>
public sealed record TextBatch(byte[] Utf8, uint[] Ends)
{
    public int Count => Ends.Length;

    public static TextBatch Pack(string[] texts)
    {
        var utf8 = new byte[texts.Sum(Encoding.UTF8.GetByteCount)];
        var ends = new uint[texts.Length];
        int at = 0;
        for (int i = 0; i < texts.Length; i++)
        {
            at += Encoding.UTF8.GetBytes(texts[i], utf8.AsSpan(at));
            ends[i] = (uint)at;
        }
        return new TextBatch(utf8, ends);
    }

    /// <summary>The ids of text <paramref name="i"/> in an <c>EncodeBatch</c> result for <paramref name="n"/> texts.</summary>
    public static ReadOnlySpan<uint> Ids(ReadOnlySpan<uint> result, int n, int i)
    {
        int start = i == 0 ? 0 : (int)result[i - 1];
        return result.Slice(n + start, (int)result[i] - start);
    }
}

/// <summary>Native allocation counter of the example cdylib (the counting global allocator in stress_ops.rs).</summary>
internal static partial class Native
{
    [LibraryImport("taskferry_example", EntryPoint = "taskferry_bench_allocated_bytes")]
    public static partial ulong AllocatedBytes();
}
