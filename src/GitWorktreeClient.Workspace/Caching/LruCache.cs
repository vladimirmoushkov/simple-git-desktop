namespace GitWorktreeClient.Workspace.Caching;

/// <summary>Thread-safe least-recently-used cache bounded by entry count and estimated bytes.</summary>
public sealed class LruCache<TKey, TValue> where TKey : notnull
{
    private readonly object _gate = new();
    private readonly Dictionary<TKey, LinkedListNode<Entry>> _map;
    private readonly LinkedList<Entry> _order = new();
    private readonly Func<TValue, long> _size;
    private long _bytes;

    private sealed record Entry(TKey Key, TValue Value, long Bytes);

    public LruCache(int maxEntries, long maxBytes = long.MaxValue, Func<TValue, long>? size = null,
        IEqualityComparer<TKey>? comparer = null)
    {
        ArgumentOutOfRangeException.ThrowIfLessThan(maxEntries, 1);
        MaxEntries = maxEntries;
        MaxBytes = maxBytes;
        _size = size ?? (_ => 0);
        _map = new Dictionary<TKey, LinkedListNode<Entry>>(comparer);
    }

    public int MaxEntries { get; }
    public long MaxBytes { get; }

    public int Count { get { lock (_gate) return _map.Count; } }
    public long Bytes { get { lock (_gate) return _bytes; } }

    public bool TryGet(TKey key, out TValue value)
    {
        lock (_gate)
        {
            if (_map.TryGetValue(key, out var node))
            {
                _order.Remove(node);
                _order.AddFirst(node);
                value = node.Value.Value;
                return true;
            }
        }
        value = default!;
        return false;
    }

    public void Set(TKey key, TValue value)
    {
        var bytes = Math.Max(0, _size(value));
        lock (_gate)
        {
            if (_map.Remove(key, out var existing))
            {
                _order.Remove(existing);
                _bytes -= existing.Value.Bytes;
            }
            // An entry larger than the whole budget is not retained.
            if (bytes > MaxBytes)
                return;
            var node = _order.AddFirst(new Entry(key, value, bytes));
            _map[key] = node;
            _bytes += bytes;
            while (_map.Count > MaxEntries || _bytes > MaxBytes)
            {
                var last = _order.Last!;
                _order.RemoveLast();
                _map.Remove(last.Value.Key);
                _bytes -= last.Value.Bytes;
            }
        }
    }

    public bool Remove(TKey key)
    {
        lock (_gate)
        {
            if (!_map.Remove(key, out var node))
                return false;
            _order.Remove(node);
            _bytes -= node.Value.Bytes;
            return true;
        }
    }

    public void Clear()
    {
        lock (_gate)
        {
            _map.Clear();
            _order.Clear();
            _bytes = 0;
        }
    }
}
