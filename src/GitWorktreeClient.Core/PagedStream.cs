using System.Diagnostics;

namespace GitWorktreeClient.Core;

/// <summary>Reads forward in one Git process and keeps a bounded window of recently used pages.</summary>
public sealed class PagedStream<T> : IAsyncDisposable
{
    private const int CacheSize = 8;
    private readonly Func<CancellationToken, IAsyncEnumerable<T>> _open;
    private readonly int _pageSize;
    private readonly CancellationTokenSource _lifetime = new();
    private readonly SemaphoreSlim _gate = new(1, 1);
    private readonly Dictionary<int, StreamPage<T>> _cache = new();
    private readonly LinkedList<int> _accessOrder = new();
    private IAsyncEnumerator<T>? _forward;
    private int _nextPage;
    private int? _lastPage;
    private int _disposeStarted;

    public PagedStream(Func<CancellationToken, IAsyncEnumerable<T>> open, int pageSize)
    {
        ArgumentNullException.ThrowIfNull(open);
        ArgumentOutOfRangeException.ThrowIfLessThan(pageSize, 1);
        _open = open;
        _pageSize = pageSize;
    }

    public Task<StreamPage<T>> ReadPageAsync(int number) => ReadPageAsync(number, null);

    public async Task<StreamPage<T>> ReadPageAsync(int number, Action<IReadOnlyList<T>>? onPartial)
    {
        ArgumentOutOfRangeException.ThrowIfNegative(number);
        ObjectDisposedException.ThrowIf(Volatile.Read(ref _disposeStarted) != 0, this);
        await _gate.WaitAsync(_lifetime.Token).ConfigureAwait(false);
        try
        {
            if (_cache.TryGetValue(number, out var saved))
            {
                Remember(saved);
                return saved;
            }

            if (_lastPage is { } last && number > last)
                return new StreamPage<T>(number, [], false);

            if (number < _nextPage)
            {
                await using var earlier = _open(_lifetime.Token).GetAsyncEnumerator();
                var hasCurrent = await earlier.MoveNextAsync().ConfigureAwait(false);
                var skip = (long)number * _pageSize;
                while (hasCurrent && skip-- > 0)
                    hasCurrent = await earlier.MoveNextAsync().ConfigureAwait(false);

                var snapshot = await ReadAsync(earlier, number, hasCurrent, onPartial).ConfigureAwait(false);
                Remember(snapshot);
                return snapshot;
            }

            if (_forward == null)
            {
                _forward = _open(_lifetime.Token).GetAsyncEnumerator();
                if (!await _forward.MoveNextAsync().ConfigureAwait(false))
                {
                    _lastPage = 0;
                    var empty = new StreamPage<T>(0, [], false);
                    Remember(empty);
                    return empty;
                }
            }

            while (_nextPage <= number)
            {
                var current = _nextPage++;
                var next = await ReadAsync(_forward, current, true, current == number ? onPartial : null).ConfigureAwait(false);
                Remember(next);
                if (!next.HasNext)
                {
                    _lastPage = next.Number;
                    if (next.Number != number)
                        return new StreamPage<T>(number, [], false);
                }

                if (next.Number == number)
                    return next;
            }

            throw new InvalidOperationException("The next stream page could not be read.");
        }
        finally
        {
            _gate.Release();
        }
    }

    private async Task<StreamPage<T>> ReadAsync(IAsyncEnumerator<T> stream, int number, bool hasCurrent,
        Action<IReadOnlyList<T>>? onPartial)
    {
        var items = new List<T>(_pageSize);
        var lastUpdate = 0L;
        var reported = 0;
        while (hasCurrent && items.Count < _pageSize)
        {
            items.Add(stream.Current);
            if (onPartial != null && (reported == 0 || items.Count - reported >= 16 ||
                Stopwatch.GetElapsedTime(lastUpdate) >= TimeSpan.FromMilliseconds(80)))
            {
                onPartial(items.ToArray());
                reported = items.Count;
                lastUpdate = Stopwatch.GetTimestamp();
            }
            hasCurrent = await stream.MoveNextAsync().ConfigureAwait(false);
        }
        return new StreamPage<T>(number, items, hasCurrent);
    }

    private void Remember(StreamPage<T> page)
    {
        _cache[page.Number] = page;
        _accessOrder.Remove(page.Number);
        _accessOrder.AddLast(page.Number);
        if (_accessOrder.Count <= CacheSize)
            return;

        var oldest = _accessOrder.First!.Value;
        _accessOrder.RemoveFirst();
        _cache.Remove(oldest);
    }

    public async ValueTask DisposeAsync()
    {
        if (Interlocked.Exchange(ref _disposeStarted, 1) != 0)
            return;

        await _lifetime.CancelAsync().ConfigureAwait(false);
        await _gate.WaitAsync().ConfigureAwait(false);
        try
        {
            if (_forward is not null)
                await _forward.DisposeAsync().ConfigureAwait(false);
        }
        finally
        {
            _gate.Release();
            _gate.Dispose();
            _lifetime.Dispose();
        }
    }
}
