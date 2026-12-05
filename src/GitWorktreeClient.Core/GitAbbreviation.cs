using System.Buffers.Binary;

namespace GitWorktreeClient.Core;

/// <summary>
/// Git's own object-name abbreviation for diff "index" lines (object-name.c, repo_find_unique_abbrev_r):
/// the minimum length grows with the approximate object count (packed objects only), and the result is
/// extended until no other packed or loose object shares the prefix. Supported only for a plain object
/// directory: no alternates, no multi-pack index, SHA-1. Null means "ask Git".
/// </summary>
internal static class GitAbbreviation
{
    private const int FallbackLength = 7;

    /// <summary>Git's automatic minimum length: max(7, ceil((msb(count) + 1) / 2)).</summary>
    public static int MinimumLength(long approximateCount)
    {
        var msb = approximateCount <= 0 ? 0 : 63 - (int)long.LeadingZeroCount(approximateCount);
        return Math.Max(FallbackLength, (msb + 1 + 1) / 2);
    }

    private static readonly System.Collections.Concurrent.ConcurrentDictionary<string, (string Stamp, (int, IReadOnlyList<string>)? Value)> Cache =
        new(StringComparer.Ordinal);

    /// <summary><see cref="Inspect"/>, reused while the pack directory and the alternates file are unchanged.</summary>
    public static (int MinimumLength, IReadOnlyList<string> Packs)? Cached(string commonDirectory)
    {
        var objects = Path.Combine(commonDirectory, "objects");
        var stamp = FileStamps.Combine([Path.Combine(objects, "pack"), Path.Combine(objects, "info", "alternates")]);
        if (Cache.TryGetValue(commonDirectory, out var cached) && cached.Stamp == stamp)
            return cached.Value;
        var value = Inspect(commonDirectory);
        Cache[commonDirectory] = (stamp, value);
        return value;
    }

    public static (int MinimumLength, IReadOnlyList<string> Packs)? Inspect(string commonDirectory)
    {
        var objects = Path.Combine(commonDirectory, "objects");
        var pack = Path.Combine(objects, "pack");
        if (File.Exists(Path.Combine(objects, "info", "alternates")) || File.Exists(Path.Combine(pack, "multi-pack-index")) ||
            Directory.Exists(Path.Combine(pack, "multi-pack-index.d")))
            return null;
        long count = 0;
        var packs = new List<string>();
        if (Directory.Exists(pack))
        {
            foreach (var index in Directory.EnumerateFiles(pack, "pack-*.idx"))
            {
                if (!File.Exists(Path.ChangeExtension(index, ".pack")))
                    continue;
                if (ReadCount(index) is not { } objectsInPack)
                    return null;
                count += objectsInPack;
                packs.Add(index);
            }
        }
        return (MinimumLength(count), packs);
    }

    /// <summary>The shortest prefix of <paramref name="id"/>, at least <paramref name="minimum"/> long, that no other object shares.</summary>
    public static string? Abbreviate(string commonDirectory, IReadOnlyList<string> packs, string id, int minimum)
    {
        if (id.Length != 40)
            return null;
        var raw = Convert.FromHexString(id);
        var needed = minimum;
        foreach (var pack in packs)
        {
            if (ClosestInPack(pack, raw) is not { } neighbours)
                return null;
            foreach (var neighbour in neighbours)
                needed = Math.Max(needed, CommonHexPrefix(raw, neighbour) + 1);
        }
        var loose = Path.Combine(commonDirectory, "objects", id[..2]);
        if (Directory.Exists(loose))
        {
            foreach (var file in Directory.EnumerateFiles(loose))
            {
                var name = Path.GetFileName(file);
                if (name.Length != 38 || name.AsSpan().IndexOfAnyExcept("0123456789abcdef") >= 0)
                    continue;
                var other = id[..2] + name;
                if (other == id)
                    continue;
                needed = Math.Max(needed, CommonHexPrefix(raw, Convert.FromHexString(other)) + 1);
            }
        }
        return id[..Math.Min(needed, 40)];
    }

    private static int CommonHexPrefix(byte[] left, byte[] right)
    {
        var hex = 0;
        for (var index = 0; index < left.Length; index++)
        {
            if (left[index] == right[index])
            {
                hex += 2;
                continue;
            }
            return (left[index] >> 4) == (right[index] >> 4) ? hex + 1 : hex;
        }
        return hex;
    }

    private static int? ReadCount(string path)
    {
        using var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete, 1);
        Span<byte> header = stackalloc byte[8];
        stream.ReadExactly(header);
        var version2 = header[..4].SequenceEqual((ReadOnlySpan<byte>)[0xFF, (byte)'t', (byte)'O', (byte)'c']);
        if (version2 && BinaryPrimitives.ReadInt32BigEndian(header[4..]) != 2)
            return null;
        stream.Position = (version2 ? 8 : 0) + 255 * 4;
        Span<byte> last = stackalloc byte[4];
        stream.ReadExactly(last);
        return BinaryPrimitives.ReadInt32BigEndian(last);
    }

    /// <summary>The entries next to where <paramref name="id"/> sorts in a pack index (excluding the object itself).</summary>
    private static List<byte[]>? ClosestInPack(string path, byte[] id)
    {
        using var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete, 4096);
        Span<byte> header = stackalloc byte[8];
        stream.ReadExactly(header);
        var version2 = header[..4].SequenceEqual((ReadOnlySpan<byte>)[0xFF, (byte)'t', (byte)'O', (byte)'c']);
        var fanoutAt = version2 ? 8 : 0;
        var entrySize = version2 ? 20 : 24;
        var idOffset = version2 ? 0 : 4;
        Span<byte> total = stackalloc byte[4];
        stream.Position = fanoutAt + 255 * 4;
        stream.ReadExactly(total);
        var count = BinaryPrimitives.ReadInt32BigEndian(total);
        var tableAt = fanoutAt + 256 * 4;
        var entry = new byte[20];

        byte[] Read(int position)
        {
            stream.Position = tableAt + (long)position * entrySize + idOffset;
            var value = new byte[20];
            stream.ReadExactly(value);
            return value;
        }

        // Binary search over the whole table (neighbours may lie outside the first byte's range).
        int first = 0, last = count;
        while (first < last)
        {
            var middle = (first + last) >>> 1;
            stream.Position = tableAt + (long)middle * entrySize + idOffset;
            stream.ReadExactly(entry);
            if (entry.AsSpan().SequenceCompareTo(id) < 0)
                first = middle + 1;
            else
                last = middle;
        }

        var neighbours = new List<byte[]>(2);
        var found = first < count && Read(first).AsSpan().SequenceEqual(id);
        if (first > 0)
            neighbours.Add(Read(first - 1));
        var after = found ? first + 1 : first;
        if (after < count)
            neighbours.Add(Read(after));
        return neighbours;
    }
}
