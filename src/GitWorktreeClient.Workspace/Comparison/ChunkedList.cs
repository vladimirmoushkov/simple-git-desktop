using System.Collections;

namespace GitWorktreeClient.Workspace.Comparison;

/// <summary>
/// Append-only list with one writer and any number of concurrent readers. Readers see every item below
/// <see cref="Count"/>; items are never moved, so a large comparison grows without copying.
/// </summary>
public sealed class ChunkedList<T> : IReadOnlyList<T>
{
    private const int Shift = 12;
    private const int ChunkSize = 1 << Shift;
    private const int Mask = ChunkSize - 1;
    private T[][] _chunks = new T[4][];
    private volatile int _count;

    public int Count => _count;

    public T this[int index]
    {
        get
        {
            if ((uint)index >= (uint)_count)
                throw new ArgumentOutOfRangeException(nameof(index));
            return Volatile.Read(ref _chunks)[index >> Shift][index & Mask];
        }
    }

    /// <summary>Writer only. Publishes the item by advancing the count after it is stored.</summary>
    public void Add(T item)
    {
        var index = _count;
        var chunk = index >> Shift;
        var chunks = _chunks;
        if (chunk == chunks.Length)
        {
            var grown = new T[chunks.Length * 2][];
            Array.Copy(chunks, grown, chunks.Length);
            Volatile.Write(ref _chunks, grown);
            chunks = grown;
        }
        chunks[chunk] ??= new T[ChunkSize];
        chunks[chunk][index & Mask] = item;
        _count = index + 1;
    }

    /// <summary>Writer only. Replaces an already published item (reference-sized, so readers see old or new).</summary>
    public void Set(int index, T item)
    {
        if ((uint)index >= (uint)_count)
            throw new ArgumentOutOfRangeException(nameof(index));
        _chunks[index >> Shift][index & Mask] = item;
    }

    /// <summary>Writer only, after writing ended: drops every item (readers then see an empty list).</summary>
    public void Clear()
    {
        _count = 0;
        Volatile.Write(ref _chunks, new T[4][]);
    }

    public IEnumerator<T> GetEnumerator()
    {
        var count = _count;
        for (var index = 0; index < count; index++)
            yield return this[index];
    }

    IEnumerator IEnumerable.GetEnumerator() => GetEnumerator();
}
