using System.ComponentModel;
using System.Buffers;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;

namespace Taskferry.Runtime;

// The types in this file exist for generated bindings; members that mirror a Rust field or implement an
// interface member one to one carry no XML comment of their own.
#pragma warning disable CS1591

/// <summary>
/// Copies values of <typeparamref name="T"/> to and from the buffer that carries
/// <c>#[dotnet_export(data)]</c> structs. The format is described in taskferry-core's <c>data.rs</c>.
/// Implemented by generated types and by the codecs in <see cref="RustData"/>.
/// </summary>
[EditorBrowsable(EditorBrowsableState.Never)]
public interface IRustData<T>
{
    static abstract void Write(ref RustDataWriter writer, T value);
    static abstract T Read(ref RustDataReader reader);
}

/// <summary>A data buffer being filled for Rust. Uses pooled memory: dispose it after the call.</summary>
[EditorBrowsable(EditorBrowsableState.Never)]
public ref struct RustDataWriter
{
    private byte[] _buffer;
    private int _length;
    private int _depth;

    public RustDataWriter() => _buffer = ArrayPool<byte>.Shared.Rent(256);

    public readonly ReadOnlySpan<byte> Bytes => _buffer.AsSpan(0, _length);

    public readonly int Length => _length;

    /// <summary>The next <paramref name="count"/> bytes, to be written by the caller.</summary>
    internal Span<byte> Take(int count)
    {
        int end = checked(_length + count);
        if (end > _buffer.Length)
        {
            byte[] larger = ArrayPool<byte>.Shared.Rent((int)Math.Min(Math.Max(end, _buffer.Length * 2L), Array.MaxLength));
            Bytes.CopyTo(larger);
            ArrayPool<byte>.Shared.Return(_buffer);
            _buffer = larger;
        }
        var span = _buffer.AsSpan(_length, count);
        _length = end;
        return span;
    }

    /// <summary>Called by generated code around the fields of a <c>#[dotnet_export(data)]</c> struct (not of a record).</summary>
    public void Enter()
    {
        if (++_depth > RustData.MaxDepth)
            throw new ArgumentException($"taskferry: data passed to Rust is nested more than {RustData.MaxDepth} levels deep (or refers to itself)");
    }

    /// <summary>Ends <see cref="Enter"/>.</summary>
    public void Leave() => _depth--;

    public void Dispose()
    {
        if (_buffer.Length > 0) ArrayPool<byte>.Shared.Return(_buffer);
        _buffer = [];
        _length = 0;
    }
}

/// <summary>A data buffer received from Rust.</summary>
[EditorBrowsable(EditorBrowsableState.Never)]
public ref struct RustDataReader(ReadOnlySpan<byte> bytes)
{
    private ReadOnlySpan<byte> _rest = bytes;
    private int _depth;

    internal readonly int Remaining => _rest.Length;

    internal ReadOnlySpan<byte> Take(int count)
    {
        if (count > _rest.Length) throw RustData.Mismatch();
        var span = _rest[..count];
        _rest = _rest[count..];
        return span;
    }

    /// <summary>Called by generated code around the fields of a <c>#[dotnet_export(data)]</c> struct (not of a record).</summary>
    public void Enter()
    {
        if (++_depth > RustData.MaxDepth)
            throw new InvalidDataException($"taskferry: data returned by Rust is nested more than {RustData.MaxDepth} levels deep");
    }

    /// <summary>Ends <see cref="Enter"/>.</summary>
    public void Leave() => _depth--;
}

/// <summary>Codecs for the field types of <c>#[dotnet_export(data)]</c> structs, used by generated code.</summary>
[EditorBrowsable(EditorBrowsableState.Never)]
public static class RustData
{
    /// <summary>Nesting allowed in either direction; same value as <c>MAX_DEPTH</c> in taskferry-core.</summary>
    public const int MaxDepth = 128;

    /// <summary>Reports invalid text instead of replacing it: Rust does the same, and replacing could make two map keys equal.</summary>
    private static readonly UTF8Encoding StrictUtf8 = new(encoderShouldEmitUTF8Identifier: false, throwOnInvalidBytes: true);

    /// <summary>Encodes an argument into a pooled buffer.</summary>
    public static RustDataWriter Encode<T, TCodec>(T value) where TCodec : IRustData<T>
    {
        var writer = new RustDataWriter();
        try
        {
            TCodec.Write(ref writer, value);
            return writer;
        }
        catch
        {
            writer.Dispose();
            throw;
        }
    }

    /// <summary>Encodes a list argument into a pooled buffer.</summary>
    public static RustDataWriter EncodeList<T, TCodec>(ReadOnlySpan<T> items) where TCodec : IRustData<T>
    {
        var writer = new RustDataWriter();
        try
        {
            WriteList<T, TCodec>(ref writer, items);
            return writer;
        }
        catch
        {
            writer.Dispose();
            throw;
        }
    }

    /// <summary>As <see cref="EncodeList"/>, into memory an async call can keep.</summary>
    public static ReadOnlyMemory<byte> EncodeListForAsync<T, TCodec>(ReadOnlySpan<T> items) where TCodec : IRustData<T>
    {
        using var writer = EncodeList<T, TCodec>(items);
        return writer.Bytes.ToArray();
    }

    /// <summary>Checks that the library was built with the fields or enum values the bindings were generated for.</summary>
    public static void Check(RustLibrary library, string symbol, string type)
    {
        try
        {
            library.GetExport(symbol);
        }
        catch (EntryPointNotFoundException e)
        {
            throw new InvalidOperationException(
                $"taskferry: '{type}' does not match the Rust type in the loaded library. " +
                "The bindings were generated from a manifest that does not match it; " +
                "rebuild the Rust crate (cargo build) and then this project.", e);
        }
    }

    internal static InvalidDataException Mismatch() =>
        new("taskferry: data returned by Rust does not match the generated bindings; rebuild the Rust crate and then this project");

    private static void WriteList<T, TCodec>(ref RustDataWriter writer, ReadOnlySpan<T> items) where TCodec : IRustData<T>
    {
        WriteCount(ref writer, items.Length);
        foreach (var item in items) TCodec.Write(ref writer, item);
    }

    private static void WriteCount(ref RustDataWriter writer, int count) =>
        MemoryMarshal.Write(writer.Take(sizeof(uint)), (uint)count);

    /// <summary>A number of items (or bytes) that follow. Each takes at least one byte, so a larger count is invalid.</summary>
    private static int ReadCount(ref RustDataReader reader)
    {
        uint count = MemoryMarshal.Read<uint>(reader.Take(sizeof(uint)));
        return count <= (uint)reader.Remaining ? (int)count : throw Mismatch();
    }

    /// <summary>Integers, floats and enums.</summary>
    public readonly struct Blittable<T> : IRustData<T> where T : unmanaged
    {
        public static void Write(ref RustDataWriter writer, T value) =>
            MemoryMarshal.Write(writer.Take(Unsafe.SizeOf<T>()), value);

        public static T Read(ref RustDataReader reader) => MemoryMarshal.Read<T>(reader.Take(Unsafe.SizeOf<T>()));
    }

    /// <summary><c>bool</c>.</summary>
    public readonly struct Bool : IRustData<bool>
    {
        public static void Write(ref RustDataWriter writer, bool value) => writer.Take(1)[0] = value ? (byte)1 : (byte)0;

        public static bool Read(ref RustDataReader reader) => reader.Take(1)[0] switch
        {
            0 => false,
            1 => true,
            _ => throw Mismatch(),
        };
    }

    /// <summary><c>String</c>.</summary>
    public readonly struct Utf8 : IRustData<string>
    {
        public static void Write(ref RustDataWriter writer, string value)
        {
            ArgumentNullException.ThrowIfNull(value);
            int count = StrictUtf8.GetByteCount(value);
            WriteCount(ref writer, count);
            StrictUtf8.GetBytes(value, writer.Take(count));
        }

        public static string Read(ref RustDataReader reader)
        {
            var bytes = reader.Take(ReadCount(ref reader));
            try
            {
                return StrictUtf8.GetString(bytes);
            }
            catch (DecoderFallbackException e)
            {
                throw new InvalidDataException("taskferry: data returned by Rust holds a string that is not valid UTF-8", e);
            }
        }
    }

    /// <summary><c>Option&lt;T&gt;</c> of a value type.</summary>
    public readonly struct NullableValue<T, TCodec> : IRustData<T?> where T : struct where TCodec : IRustData<T>
    {
        public static void Write(ref RustDataWriter writer, T? value)
        {
            Bool.Write(ref writer, value.HasValue);
            if (value.HasValue) TCodec.Write(ref writer, value.GetValueOrDefault());
        }

        public static T? Read(ref RustDataReader reader) => Bool.Read(ref reader) ? TCodec.Read(ref reader) : null;
    }

    /// <summary><c>Option&lt;T&gt;</c> of a reference type.</summary>
    public readonly struct NullableReference<T, TCodec> : IRustData<T?> where T : class where TCodec : IRustData<T>
    {
        public static void Write(ref RustDataWriter writer, T? value)
        {
            Bool.Write(ref writer, value is not null);
            if (value is not null) TCodec.Write(ref writer, value);
        }

        public static T? Read(ref RustDataReader reader) => Bool.Read(ref reader) ? TCodec.Read(ref reader) : null;
    }

    /// <summary><c>Vec&lt;T&gt;</c>.</summary>
    public readonly struct List<T, TCodec> : IRustData<T[]> where TCodec : IRustData<T>
    {
        public static void Write(ref RustDataWriter writer, T[] value)
        {
            ArgumentNullException.ThrowIfNull(value);
            WriteList<T, TCodec>(ref writer, value);
        }

        public static T[] Read(ref RustDataReader reader)
        {
            int count = ReadCount(ref reader);
            if (count == 0) return [];
            var items = new T[count];
            for (int i = 0; i < items.Length; i++) items[i] = TCodec.Read(ref reader);
            return items;
        }
    }

    /// <summary><c>Vec&lt;T&gt;</c> of integers, floats or enums, copied as one block.</summary>
    public readonly struct BlittableList<T> : IRustData<T[]> where T : unmanaged
    {
        public static void Write(ref RustDataWriter writer, T[] value)
        {
            ArgumentNullException.ThrowIfNull(value);
            WriteCount(ref writer, value.Length);
            var bytes = MemoryMarshal.AsBytes(value.AsSpan());
            bytes.CopyTo(writer.Take(bytes.Length));
        }

        public static T[] Read(ref RustDataReader reader)
        {
            int count = ReadCount(ref reader);
            long length = (long)count * Unsafe.SizeOf<T>();
            if (length > reader.Remaining) throw Mismatch();
            var bytes = reader.Take((int)length);
            var items = new T[count];
            bytes.CopyTo(MemoryMarshal.AsBytes(items.AsSpan()));
            return items;
        }
    }

    /// <summary><c>HashMap&lt;K, V&gt;</c> and <c>BTreeMap&lt;K, V&gt;</c>.</summary>
    public readonly struct Map<TKey, TValue, TKeyCodec, TValueCodec> : IRustData<IReadOnlyDictionary<TKey, TValue>>
        where TKey : notnull
        where TKeyCodec : IRustData<TKey>
        where TValueCodec : IRustData<TValue>
    {
        public static void Write(ref RustDataWriter writer, IReadOnlyDictionary<TKey, TValue> value)
        {
            ArgumentNullException.ThrowIfNull(value);
            // Read once: a concurrent dictionary may grow before it is enumerated.
            int expected = value.Count, written = 0;
            WriteCount(ref writer, expected);
            foreach (var (key, item) in value)
            {
                TKeyCodec.Write(ref writer, key);
                TValueCodec.Write(ref writer, item);
                written++;
            }
            if (written != expected) throw new InvalidOperationException("taskferry: a dictionary passed to Rust changed while it was copied");
        }

        public static IReadOnlyDictionary<TKey, TValue> Read(ref RustDataReader reader)
        {
            int count = ReadCount(ref reader);
            var map = new Dictionary<TKey, TValue>();
            for (int i = 0; i < count; i++)
            {
                var key = TKeyCodec.Read(ref reader);
                if (!map.TryAdd(key, TValueCodec.Read(ref reader)))
                    throw new InvalidDataException("taskferry: a map returned by Rust has two keys that are equal in C#");
            }
            return map;
        }
    }
}

/// <summary>A returned data struct, or list of them: decoded, then the Rust buffer is freed.</summary>
[EditorBrowsable(EditorBrowsableState.Never)]
public readonly unsafe struct RustDataConverter<T, TCodec> : IFfiConverter<FfiOwnedSlice, T> where TCodec : IRustData<T>
{
    public static T Convert(FfiOwnedSlice value)
    {
        try
        {
            // SAFETY: Rust-owned buffer of Len bytes, valid until Free() below.
            var reader = new RustDataReader(new ReadOnlySpan<byte>((byte*)value.Ptr, checked((int)value.Len)));
            T result = TCodec.Read(ref reader);
            return reader.Remaining == 0 ? result : throw RustData.Mismatch();
        }
        finally
        {
            value.Free();
        }
    }
}

/// <summary><c>Option</c> of what <see cref="RustDataConverter{T, TCodec}"/> converts.</summary>
[EditorBrowsable(EditorBrowsableState.Never)]
public readonly struct OptionalRustDataConverter<T, TCodec> : IFfiConverter<FfiOption<FfiOwnedSlice>, T?>
    where T : class
    where TCodec : IRustData<T>
{
    public static T? Convert(FfiOption<FfiOwnedSlice> value) =>
        value.HasValue != 0 ? RustDataConverter<T, TCodec>.Convert(value.Value) : null;
}
