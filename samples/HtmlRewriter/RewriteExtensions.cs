using System.Buffers;

namespace LolHtml;

/// <summary>Stream-to-stream rewriting on top of the generated <see cref="HtmlRewriter"/>.</summary>
public static class RewriteExtensions
{
    private const int ChunkSize = 16 * 1024;

    /// <summary>
    /// Copies <paramref name="source"/> (UTF-8 HTML) to <paramref name="destination"/>, applying
    /// <paramref name="rules"/>. Output is written as soon as each chunk has been processed.
    /// </summary>
    public static async Task RewriteAsync(
        this HtmlRules rules, Stream source, Stream destination, CancellationToken cancellationToken = default)
    {
        using var rewriter = HtmlRewriter.Create(rules);
        byte[] buffer = ArrayPool<byte>.Shared.Rent(ChunkSize);
        try
        {
            int read;
            while ((read = await source.ReadAsync(buffer.AsMemory(0, ChunkSize), cancellationToken)) > 0)
            {
                // Rust's output buffer, not copied into the .NET heap.
                using IMemoryOwner<byte> output = rewriter.Write(buffer.AsSpan(0, read));
                if (!output.Memory.IsEmpty)
                    await destination.WriteAsync(output.Memory, cancellationToken);
            }

            using IMemoryOwner<byte> rest = rewriter.End();
            if (!rest.Memory.IsEmpty)
                await destination.WriteAsync(rest.Memory, cancellationToken);
        }
        finally
        {
            ArrayPool<byte>.Shared.Return(buffer);
        }
    }
}
