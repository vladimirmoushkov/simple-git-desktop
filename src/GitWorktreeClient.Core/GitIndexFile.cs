using System.Buffers.Binary;
using System.Text;

namespace GitWorktreeClient.Core;

/// <summary>One index entry as stored in <c>.git/index</c> (only the fields the read paths need).</summary>
internal readonly record struct GitIndexEntry(string Path, uint Mode, string ObjectId, int Stage, bool AssumeValid,
    bool SkipWorktree, bool IntentToAdd)
{
    public bool IsRegularFile => Mode is 0x81A4 or 0x81ED; // 100644, 100755
    public bool IsExecutable => Mode == 0x81ED;
}

/// <summary>
/// Minimal reader for Git's index file (versions 2, 3 and 4). It never writes and never takes the index lock.
/// Used for the entry count that selects the status strategy, and by the native fast paths so that they
/// do not depend on LibGit2Sharp's cached <c>Index</c> object (which a reused handle would not reload).
/// </summary>
internal sealed class GitIndexFile
{
    private static readonly UTF8Encoding Utf8 = new(false, true);

    private GitIndexFile(int version, int count, IReadOnlyList<GitIndexEntry> entries, IReadOnlyList<string> extensions,
        long length, DateTime writeTime)
    {
        Version = version;
        Count = count;
        Entries = entries;
        Extensions = extensions;
        Length = length;
        WriteTimeUtc = writeTime;
    }

    public int Version { get; }
    public int Count { get; }
    public IReadOnlyList<GitIndexEntry> Entries { get; }
    /// <summary>Four-letter signatures of the extensions after the entries (e.g. TREE, link, sdir, UNTR).</summary>
    public IReadOnlyList<string> Extensions { get; }
    public long Length { get; }
    public DateTime WriteTimeUtc { get; }

    /// <summary>Header only: (version, entry count), or null when the file is missing or not an index.</summary>
    public static (int Version, int Count)? ReadHeader(string path)
    {
        try
        {
            using var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete, 1);
            Span<byte> header = stackalloc byte[12];
            if (stream.ReadAtLeast(header, 12, throwOnEndOfStream: false) != 12 || !header[..4].SequenceEqual("DIRC"u8))
                return null;
            var version = BinaryPrimitives.ReadInt32BigEndian(header[4..]);
            var count = BinaryPrimitives.ReadInt32BigEndian(header[8..]);
            return version is >= 2 and <= 4 && count >= 0 ? (version, count) : null;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            return null;
        }
    }

    /// <summary>Reads every entry. Returns null for unknown formats, SHA-256 repositories or a torn read.</summary>
    public static GitIndexFile? Read(string path, int objectIdBytes = 20)
    {
        try
        {
            var info = new FileInfo(path);
            if (!info.Exists)
                return null;
            var length = info.Length;
            var writeTime = info.LastWriteTimeUtc;
            byte[] bytes;
            using (var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete, 1))
            {
                if (stream.Length != length || length > int.MaxValue)
                    return null;
                bytes = new byte[length];
                stream.ReadExactly(bytes);
            }
            info.Refresh();
            if (info.Length != length || info.LastWriteTimeUtc != writeTime)
                return null;
            return Parse(bytes, objectIdBytes, length, writeTime);
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException or IndexOutOfRangeException)
        {
            return null;
        }
    }

    private static GitIndexFile? Parse(byte[] bytes, int idBytes, long length, DateTime writeTime)
    {
        var data = bytes.AsSpan();
        if (data.Length < 12 + idBytes || !data[..4].SequenceEqual("DIRC"u8))
            return null;
        var version = BinaryPrimitives.ReadInt32BigEndian(data[4..]);
        var count = BinaryPrimitives.ReadInt32BigEndian(data[8..]);
        if (version is < 2 or > 4 || count < 0)
            return null;

        var entries = new GitIndexEntry[count];
        var offset = 12;
        var previous = Array.Empty<byte>();
        var pathBuffer = new byte[4096];
        var end = data.Length - idBytes;
        for (var index = 0; index < count; index++)
        {
            var start = offset;
            if (offset + 40 + idBytes + 2 > end)
                return null;
            var mode = BinaryPrimitives.ReadUInt32BigEndian(data[(offset + 24)..]);
            var id = Convert.ToHexStringLower(data.Slice(offset + 40, idBytes));
            offset += 40 + idBytes;
            var flags = BinaryPrimitives.ReadUInt16BigEndian(data[offset..]);
            offset += 2;
            ushort extended = 0;
            if ((flags & 0x4000) != 0)
            {
                if (version < 3)
                    return null;
                extended = BinaryPrimitives.ReadUInt16BigEndian(data[offset..]);
                offset += 2;
            }

            ReadOnlySpan<byte> name;
            if (version == 4)
            {
                // Prefix compression: varint N = bytes to drop from the previous path, then a NUL-terminated suffix.
                var strip = ReadOffsetVarint(data, ref offset);
                if (strip < 0 || strip > previous.Length)
                    return null;
                var terminator = data[offset..end].IndexOf((byte)0);
                if (terminator < 0)
                    return null;
                var keep = previous.Length - (int)strip;
                var total = keep + terminator;
                if (pathBuffer.Length < total)
                    Array.Resize(ref pathBuffer, Math.Max(total, pathBuffer.Length * 2));
                previous.AsSpan(0, keep).CopyTo(pathBuffer);
                data.Slice(offset, terminator).CopyTo(pathBuffer.AsSpan(keep));
                offset += terminator + 1;
                name = pathBuffer.AsSpan(0, total);
                previous = name.ToArray();
            }
            else
            {
                var terminator = data[offset..end].IndexOf((byte)0);
                if (terminator < 0)
                    return null;
                name = data.Slice(offset, terminator);
                // Entries are padded with 1..8 NULs to a multiple of eight bytes.
                offset = start + ((offset - start + terminator + 8) & ~7);
                if (offset > end)
                    return null;
            }

            entries[index] = new GitIndexEntry(Utf8.GetString(name), mode, id, (flags >> 12) & 3, (flags & 0x8000) != 0,
                (extended & 0x4000) != 0, (extended & 0x2000) != 0);
        }

        var extensions = new List<string>();
        while (offset + 8 <= end)
        {
            var signature = Encoding.ASCII.GetString(data.Slice(offset, 4));
            var size = BinaryPrimitives.ReadUInt32BigEndian(data[(offset + 4)..]);
            extensions.Add(signature);
            if (size > (uint)(end - offset - 8))
                return null;
            offset += 8 + (int)size;
        }
        return offset == end ? new GitIndexFile(version, count, entries, extensions, length, writeTime) : null;
    }

    private Dictionary<string, GitIndexEntry>? _attributes;

    /// <summary>Stage-0 <c>.gitattributes</c> entries by path (built on first use).</summary>
    public GitIndexEntry? AttributesEntry(string path)
    {
        var map = _attributes ??= Entries.Where(entry => entry.Stage == 0 &&
                (entry.Path == ".gitattributes" || entry.Path.EndsWith("/.gitattributes", StringComparison.Ordinal)))
            .ToDictionary(entry => entry.Path, StringComparer.Ordinal);
        return map.TryGetValue(path, out var entry) ? entry : null;
    }

    /// <summary>Binary search for the stage-0 entry of <paramref name="path"/> (entries are sorted by path bytes, then stage).</summary>
    public GitIndexEntry? Find(string path)
    {
        var target = Encoding.UTF8.GetBytes(path);
        int low = 0, high = Entries.Count - 1;
        while (low <= high)
        {
            var middle = (low + high) >>> 1;
            var compare = Encoding.UTF8.GetBytes(Entries[middle].Path).AsSpan().SequenceCompareTo(target);
            if (compare == 0)
            {
                // Entries for one path are ordered by stage; walk back to stage 0 if present.
                while (middle > 0 && Entries[middle - 1].Path == path)
                    middle--;
                return Entries[middle].Stage == 0 ? Entries[middle] : null;
            }
            if (compare < 0)
                low = middle + 1;
            else
                high = middle - 1;
        }
        return null;
    }

    private static long ReadOffsetVarint(ReadOnlySpan<byte> data, ref int offset)
    {
        // Git's "offset" varint (varint.c): big-endian groups of seven bits with an implicit +1 per continuation.
        long value = data[offset] & 0x7F;
        while ((data[offset++] & 0x80) != 0)
        {
            if (value > int.MaxValue)
                return -1;
            value = ((value + 1) << 7) | (data[offset] & 0x7FL);
        }
        return value;
    }
}
