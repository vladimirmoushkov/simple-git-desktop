using System.Security.Cryptography;
using System.Text;

namespace GitWorktreeClient.Bench.Fixtures;

/// <summary>SplitMix64: a tiny, fully specified PRNG so every platform generates the same bytes.</summary>
internal sealed class SplitMix64(ulong seed)
{
    private ulong _state = seed;

    public ulong Next()
    {
        var z = _state += 0x9E3779B97F4A7C15UL;
        z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9UL;
        z = (z ^ (z >> 27)) * 0x94D049BB133111EBUL;
        return z ^ (z >> 31);
    }

    public int NextInt(int exclusiveMax) => (int)(Next() % (ulong)exclusiveMax);
}

/// <summary>
/// Writes a git fast-import stream. Every byte also goes through SHA-256 so two platforms can compare the
/// stream itself, independent of Git. Text is always UTF-8 with explicit "\n"; nothing depends on culture.
/// </summary>
internal sealed class FastImportStream(Stream output) : IDisposable
{
    public const string Identity = "Bench Author <bench@example.invalid>";
    private static readonly UTF8Encoding Utf8 = new(false);
    private readonly IncrementalHash _hash = IncrementalHash.CreateHash(HashAlgorithmName.SHA256);

    public long Bytes { get; private set; }

    public void Text(string text) => Write(Utf8.GetBytes(text));

    public void Write(ReadOnlySpan<byte> bytes)
    {
        output.Write(bytes);
        _hash.AppendData(bytes);
        Bytes += bytes.Length;
    }

    public void Commit(string branch, long mark, long epochSeconds, string message, long? from = null,
        IReadOnlyList<long>? merges = null)
    {
        var body = Utf8.GetBytes(message.EndsWith('\n') ? message : message + "\n");
        Text($"commit refs/heads/{branch}\nmark :{mark}\n" +
             $"author {Identity} {epochSeconds} +0000\ncommitter {Identity} {epochSeconds} +0000\n" +
             $"data {body.Length}\n");
        Write(body);
        if (from is { } parent)
            Text($"from :{parent}\n");
        foreach (var merge in merges ?? [])
            Text($"merge :{merge}\n");
    }

    public void Modify(string path, ReadOnlySpan<byte> data)
    {
        CheckPath(path);
        Text($"M 100644 inline {path}\ndata {data.Length}\n");
        Write(data);
        Text("\n");
    }

    public void Modify(string path, string text) => Modify(path, Utf8.GetBytes(text));

    public void Delete(string path)
    {
        CheckPath(path);
        Text($"D {path}\n");
    }

    public void EndCommit() => Text("\n");

    public void Reset(string branch, long mark) => Text($"reset refs/heads/{branch}\nfrom :{mark}\n\n");

    public void Done() => Text("done\n");

    public string Sha256() => Convert.ToHexStringLower(_hash.GetCurrentHash());

    public void Dispose()
    {
        output.Flush();
        _hash.Dispose();
    }

    private static void CheckPath(string path)
    {
        // Unquoted fast-import paths may contain spaces and UTF-8, but not LF or a leading quote.
        if (path.Contains('\n') || path.StartsWith('"'))
            throw new ArgumentException("Path needs C-style quoting: " + path);
    }
}
