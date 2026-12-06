using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Operations;
using GitWorktreeClient.Workspace.Threading;

namespace GitWorktreeClient.Workspace.Selectors;

/// <summary>The non-generic face of a selector, for the flyout control.</summary>
public interface ISelector
{
    string Name { get; }
    string Placeholder { get; }
    string Filter { get; set; }
    IReadOnlyList<SelectorItem> VisibleItems { get; }
    SelectorItem? Highlighted { get; set; }
    int HighlightedIndex { get; }
    bool IsLoading { get; }
    bool IsLoadingVisible { get; }
    string? Message { get; }
    bool HasMessage { get; }
    IReadOnlyList<AppCommand> Footer { get; }
    bool HasFooter { get; }
    bool IsOpen { get; }

    /// <summary>The flyout opened: reset the filter, show cached rows at once and reload if the repository changed.</summary>
    void Opened();
    void Closed();
    void Move(int delta);
    void MoveToEdge(bool last);
    Task AcceptAsync(SelectorItem? item);

    /// <summary>The selector asks its flyout to close (after a choice).</summary>
    event Action? CloseRequested;
}

/// <summary>Rows read for a selector, with the stamp that tells whether they are still current.</summary>
public sealed record SelectorLoad<T>(string Stamp, IReadOnlyList<T> Items);

/// <summary>
/// A selector's rows: filter, keyboard highlight, loading (cached rows first, reloaded off the UI thread only when the
/// stamp changed; latest request wins), the empty message and footer commands. Accepting a row closes the flyout and
/// hands the item to the owner. UI thread.
/// </summary>
public sealed class SelectorViewModel<T> : ObservableObject, ISelector where T : SelectorItem
{
    private readonly IUiDispatcher _ui;
    private readonly TimeProvider _time;
    private readonly LatestRequest _load = new();
    private readonly Func<CancellationToken, Task<string>>? _readStamp;
    private readonly Func<CancellationToken, Task<IReadOnlyList<T>>>? _read;
    private readonly Func<T, Task> _accept;
    private IReadOnlyList<T> _items = [];
    private IReadOnlyList<T> _visible = [];
    private string? _stamp;
    private string _filter = "";
    private T? _highlighted;
    // The user moved the highlight (arrows, a click) since the flyout opened or the filter changed; otherwise it is the
    // default (the current item, or the first match) and follows the rows when they are re-read.
    private bool _highlightChosen;
    private bool _isLoading;
    private bool _isLoadingVisible;
    private string? _error;
    private bool _isOpen;

    /// <param name="readStamp">Cheap check (off the UI thread) whether cached rows are still current.</param>
    /// <param name="read">Reads the rows (off the UI thread).</param>
    /// <param name="accept">Called on the UI thread with the chosen row after the flyout closes.</param>
    public SelectorViewModel(IUiDispatcher ui, string name, string placeholder, string emptyText,
        Func<CancellationToken, Task<string>>? readStamp, Func<CancellationToken, Task<IReadOnlyList<T>>>? read,
        Func<T, Task> accept, IReadOnlyList<AppCommand>? footer = null, TimeProvider? time = null)
    {
        _ui = ui;
        _time = time ?? TimeProvider.System;
        Name = name;
        Placeholder = placeholder;
        EmptyText = emptyText;
        _readStamp = readStamp;
        _read = read;
        _accept = accept;
        Footer = footer ?? [];
    }

    public string Name { get; }
    public string Placeholder { get; }
    public string EmptyText { get; }
    public IReadOnlyList<AppCommand> Footer { get; }
    public bool HasFooter => Footer.Count > 0;

    public IReadOnlyList<T> Items => _items;
    public IReadOnlyList<T> Visible { get => _visible; private set { if (Set(ref _visible, value)) Raise(nameof(VisibleItems)); } }
    IReadOnlyList<SelectorItem> ISelector.VisibleItems => _visible;
    public IReadOnlyList<SelectorItem> VisibleItems => _visible;

    public string Filter
    {
        get => _filter;
        set
        {
            if (!Set(ref _filter, value ?? ""))
                return;
            _highlightChosen = false;
            ApplyFilter();
        }
    }

    public T? Highlighted
    {
        get => _highlighted;
        private set { if (Set(ref _highlighted, value)) Raise(nameof(HighlightedIndex)); }
    }

    SelectorItem? ISelector.Highlighted
    {
        get => _highlighted;
        set
        {
            _highlightChosen = true;
            Highlighted = value as T;
        }
    }

    public int HighlightedIndex => _highlighted == null ? -1 : IndexOf(_visible, _highlighted);

    public bool IsLoading { get => _isLoading; private set => Set(ref _isLoading, value); }

    /// <summary>"Loading…" is shown only when the read has taken 150 ms and nothing cached is shown.</summary>
    public bool IsLoadingVisible { get => _isLoadingVisible; private set { if (Set(ref _isLoadingVisible, value)) RaiseMessage(); } }

    public bool IsOpen { get => _isOpen; private set => Set(ref _isOpen, value); }

    /// <summary>Empty, no-match or error text shown in place of rows.</summary>
    public string? Message =>
        _error != null && _items.Count == 0 ? _error
        : _isLoadingVisible && _items.Count == 0 ? "Loading…"
        : _isLoading && _items.Count == 0 ? null
        : _items.Count == 0 ? EmptyText
        : _visible.Count == 0 ? $"Nothing matches “{_filter.Trim()}”"
        : null;

    public bool HasMessage => Message != null;

    public event Action? CloseRequested;

    /// <summary>Replaces the rows (a synchronous source such as the recent repositories, or a reload).</summary>
    public void SetItems(IReadOnlyList<T> items, string? stamp = null)
    {
        // A highlight the user chose stays on its row; the default one is recomputed, so re-read rows whose current item
        // changed (another worktree was opened since the cached rows were read) open on the new current item.
        var key = _highlightChosen ? _highlighted?.Key : null;
        _items = items;
        _stamp = stamp;
        _error = null;
        Raise(nameof(Items));
        ApplyFilter(key);
    }

    /// <summary>Forgets the cached rows (the repository changed).</summary>
    public void Invalidate()
    {
        _load.Cancel();
        _stamp = null;
        _items = [];
        _visible = [];
        _highlighted = null;
        _error = null;
        IsLoading = false;
        Raise(nameof(Items));
        Raise(nameof(Visible));
        Raise(nameof(VisibleItems));
        Raise(nameof(Highlighted));
        Raise(nameof(HighlightedIndex));
        RaiseMessage();
    }

    /// <summary>Runs on the UI thread before the rows are shown (a synchronous source refreshes its rows here).</summary>
    public Action? BeforeOpen { get; set; }

    public void Opened()
    {
        BeforeOpen?.Invoke();
        IsOpen = true;
        _highlightChosen = false;
        _filter = "";
        Raise(nameof(Filter));
        ApplyFilter();
        if (_read != null)
            Reload();
    }

    public void Closed()
    {
        IsOpen = false;
        IsLoadingVisible = false;
    }

    /// <summary>Asks the flyout to close (before an action opens a dialog over the window).</summary>
    public void RequestClose()
    {
        if (_isOpen)
            CloseRequested?.Invoke();
    }

    /// <summary>Re-reads the rows now if the flyout is open (after a write changed them); otherwise on the next open.</summary>
    public void Refresh()
    {
        _stamp = null;
        if (_isOpen)
        {
            BeforeOpen?.Invoke();
            if (_read != null)
                Reload();
        }
    }

    private void Reload()
    {
        var ticket = _load.Begin();
        var cachedStamp = _stamp;
        IsLoading = true;
        IsLoadingVisible = false;
        RaiseMessage();
        var reveal = _time.CreateTimer(_ => _ui.Post(() =>
        {
            if (ticket.IsCurrent && _isLoading)
                IsLoadingVisible = true;
        }), null, OperationTracker.ProgressDelay, Timeout.InfiniteTimeSpan);
        _ = Task.Run(async () =>
        {
            try
            {
                var stamp = _readStamp != null ? await _readStamp(ticket.Token).ConfigureAwait(false) : null;
                if (stamp != null && stamp == cachedStamp)
                {
                    _ui.Post(() => { if (ticket.IsCurrent) Loaded(null, null); });
                    return;
                }
                var items = await _read!(ticket.Token).ConfigureAwait(false);
                _ui.Post(() => { if (ticket.IsCurrent) Loaded(items, stamp); });
            }
            catch (OperationCanceledException) { }
            catch (Exception ex) when (OperationTracker.IsReportable(ex))
            {
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent)
                        return;
                    _error = OperationError.From(ex).Summary;
                    IsLoading = false;
                    IsLoadingVisible = false;
                    RaiseMessage();
                });
            }
            finally
            {
                await reveal.DisposeAsync().ConfigureAwait(false);
            }
        }, ticket.Token);
    }

    private void Loaded(IReadOnlyList<T>? items, string? stamp)
    {
        IsLoading = false;
        IsLoadingVisible = false;
        if (items != null)
            SetItems(items, stamp);
        else
            RaiseMessage();
    }

    public void Move(int delta)
    {
        if (_visible.Count == 0)
            return;
        var index = HighlightedIndex;
        index = index < 0 ? (delta > 0 ? 0 : _visible.Count - 1) : Math.Clamp(index + delta, 0, _visible.Count - 1);
        _highlightChosen = true;
        Highlighted = _visible[index];
    }

    public void MoveToEdge(bool last)
    {
        if (_visible.Count == 0)
            return;
        _highlightChosen = true;
        Highlighted = _visible[last ? _visible.Count - 1 : 0];
    }

    public async Task AcceptAsync(SelectorItem? item)
    {
        var chosen = (item ?? _highlighted) as T;
        if (chosen == null || !chosen.IsEnabled)
            return;
        CloseRequested?.Invoke();
        await _accept(chosen).ConfigureAwait(true);
    }

    Task ISelector.AcceptAsync(SelectorItem? item) => AcceptAsync(item);

    private void ApplyFilter(string? key = null)
    {
        var visible = SelectorFilter.Apply(_items, _filter);
        Visible = visible;
        T? highlight = null;
        if (key != null)
            highlight = visible.FirstOrDefault(item => item.Key == key);
        if (highlight == null && _filter.Trim().Length == 0)
            highlight = visible.FirstOrDefault(item => item.IsCurrent);
        highlight ??= visible.FirstOrDefault(item => item.IsEnabled) ?? visible.FirstOrDefault();
        Highlighted = highlight;
        Raise(nameof(HighlightedIndex));
        RaiseMessage();
    }

    private void RaiseMessage()
    {
        Raise(nameof(Message));
        Raise(nameof(HasMessage));
    }

    private static int IndexOf(IReadOnlyList<T> list, T item)
    {
        for (var index = 0; index < list.Count; index++)
            if (ReferenceEquals(list[index], item))
                return index;
        return -1;
    }
}
