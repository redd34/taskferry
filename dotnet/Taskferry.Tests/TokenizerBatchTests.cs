using System.Buffers;
using System.Text;
using Taskferry.Runtime;
using TaskferryExample;
using Xunit;

namespace Taskferry.Tests;

/// <summary><c>TokenizerEngine.EncodeBatch</c> / <c>EncodeBatchAsync</c> (the showcase's batch API).</summary>
public class TokenizerBatchTests
{
    private static (byte[] Utf8, uint[] Ends, uint[][] Expected) RandomBatch(int count)
    {
        var random = new Random(count);
        var utf8 = new List<byte>();
        var ends = new uint[count];
        var expected = new uint[count][];
        for (int i = 0; i < count; i++)
        {
            // Every fifth text is empty: it must still get its (empty) slot.
            (byte[] text, uint[] ids) = i % 5 == 4 ? ([], []) : TestVocab.RandomPayload(random);
            utf8.AddRange(text);
            ends[i] = (uint)utf8.Count;
            expected[i] = ids;
        }
        return ([.. utf8], ends, expected);
    }

    private static void AssertUnpacks(ReadOnlySpan<uint> result, uint[][] expected)
    {
        int n = expected.Length;
        Assert.Equal(n + expected.Sum(e => e.Length), result.Length);
        int start = 0;
        for (int i = 0; i < n; i++)
        {
            int end = (int)result[i];
            Assert.Equal(expected[i], result[(n + start)..(n + end)].ToArray());
            start = end;
        }
    }

    [Fact]
    public async Task EncodeBatch_MatchesPerTextIds_SyncAndAsync()
    {
        using var engine = TokenizerEngine.Create(TestVocab.TokenizerJson);
        long buffersBefore = NativeMethods.Library.LiveBuffers;
        (byte[] utf8, uint[] ends, uint[][] expected) = RandomBatch(200);

        using (IMemoryOwner<uint> sync = engine.EncodeBatch(utf8, ends))
        {
            AssertUnpacks(sync.Memory.Span, expected);
        }
        using (IMemoryOwner<uint> async = await engine.EncodeBatchAsync(utf8, ends))
        {
            AssertUnpacks(async.Memory.Span, expected);
        }
        using (IMemoryOwner<uint> empty = engine.EncodeBatch([], []))
        {
            Assert.Equal(0, empty.Memory.Length);
        }
        Assert.Equal(buffersBefore, NativeMethods.Library.LiveBuffers);
        Assert.Equal(0, RustTaskBridge.LiveHandles);
    }

    [Fact]
    public async Task EncodeBatch_BadOffsetsOrUtf8_Throw()
    {
        using var engine = TokenizerEngine.Create(TestVocab.TokenizerJson);
        byte[] text = Encoding.UTF8.GetBytes("w1 w2");
        Assert.Contains("past the 5-byte buffer", Assert.Throws<RustFfiException>(() => engine.EncodeBatch(text, [6])).Message);
        Assert.Throws<RustFfiException>(() => engine.EncodeBatch(text, [4, 2]));
        await Assert.ThrowsAsync<RustFfiException>(async () => (await engine.EncodeBatchAsync(new byte[] { 0xFF }, new uint[] { 1 })).Dispose());
        // The engine is still usable.
        using IMemoryOwner<uint> ids = engine.EncodeBatch(text, [2, 5]);
        Assert.Equal(new uint[] { 1, 2, 2, 3 }, ids.Memory.ToArray());
    }
}
