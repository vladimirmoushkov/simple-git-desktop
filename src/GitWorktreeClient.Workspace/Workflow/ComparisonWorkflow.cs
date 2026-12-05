using System.Diagnostics;
using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Comparison;
using GitWorktreeClient.Workspace.Shell;
using GitWorktreeClient.Workspace.Threading;

namespace GitWorktreeClient.Workspace.Workflow;

/// <summary>
/// The selected comparison of one view. Latest request wins: a newer selection cancels the older read and an
/// older result is never shown. Completed comparisons come from <see cref="ComparisonService"/>'s cache.
/// All members are used on the UI thread; reads run on workers and results are posted back.
/// </summary>
public sealed class ComparisonWorkflow : ObservableObject
{
    private readonly IUiDispatcher _ui;
    private readonly ComparisonService _service;
    private readonly LatestRequest _latest = new();
    private ComparisonDocument? _document;
    private DiffRequest? _request;
    private string _placeholder;
    private bool _isLoading;
    private long _loadStarted;
    private int _updatePosted;
    private int _tokensPosted;

    private (GitRepository Git, RepositoryLocation Checkout, DiffRequest Request, string? Head)? _last;

    public ComparisonWorkflow(IUiDispatcher ui, ComparisonService service, string placeholder, TimeProvider? time = null)
    {
        _ui = ui;
        _service = service;
        _placeholder = placeholder;
        State = new ViewState(ui, time);
        State.ShowEmpty(placeholder);
        Retry = new RelayCommand(() =>
        {
            if (_last is { } last)
            {
                Present(null);
                Show(last.Git, last.Checkout, last.Request, last.Head);
            }
        });
    }

    /// <summary>The centered message shown instead of the comparison (no selection, loading, empty, error).</summary>
    public ViewState State { get; }

    private RelayCommand Retry { get; }

    public ComparisonDocument? Document { get => _document; private set => Set(ref _document, value); }
    public DiffRequest? Request { get => _request; private set => Set(ref _request, value); }
    public string Placeholder { get => _placeholder; private set => Set(ref _placeholder, value); }
    public bool IsLoading { get => _isLoading; private set => Set(ref _isLoading, value); }

    /// <summary>Stopwatch timestamp of the current read, for the 150 ms progress rule.</summary>
    public long LoadStarted => _loadStarted;

    public bool IgnoreWhitespace { get; set; }
    public bool FullContext { get; set; }

    /// <summary>Raised on the UI thread when rows or tokens of the current document arrive (coalesced).</summary>
    public event Action<ComparisonDocument>? DocumentUpdated;

    /// <summary>Raised on the UI thread when the current document reads to the end (or fails).</summary>
    public event Action<ComparisonDocument>? DocumentCompleted;

    public DiffRequest WithOptions(DiffRequest request) =>
        request with { IgnoreWhitespace = IgnoreWhitespace, FullContext = FullContext };

    /// <summary>True when the current document is a completed comparison for this request.</summary>
    public bool IsShowingCompleted(DiffRequest request) =>
        _document is { IsComplete: true } document && document.Request == WithOptions(request);

    private volatile ComparisonDocument? _prefetched;

    /// <summary>
    /// Starts reading a comparison the UI is about to show (the auto-selected file at startup) on the calling worker, so
    /// it overlaps the UI thread's work; <see cref="Show"/> for the same request then presents it at once. Worker thread.
    /// </summary>
    public void Prefetch(GitRepository git, RepositoryLocation checkout, DiffRequest request, string? head, CancellationToken token)
    {
        request = WithOptions(request);
        var key = ComparisonService.CreateKey(checkout, request, head);
        _prefetched = _service.TryGetCached(key, out var cached) ? cached : _service.Start(git, checkout, key, request, token, out _);
        Diagnostics.PerfTrace.Phase("comparison-prefetched");
    }

    public void Show(GitRepository git, RepositoryLocation checkout, DiffRequest request, string? head)
    {
        request = WithOptions(request);
        _last = (git, checkout, request, head);
        if (_prefetched is { } prefetched)
        {
            _prefetched = null;
            if (prefetched.Request == request && prefetched.Status != ComparisonStatus.Failed)
            {
                _latest.Begin();
                Diagnostics.PerfTrace.Phase("comparison-show-prefetched");
                Request = request;
                _loadStarted = Stopwatch.GetTimestamp();
                Present(prefetched);
                return;
            }
        }
        if (_document is { IsComplete: true } current && current.Request == request && current.Key.IsImmutable)
        {
            // Returning to an unchanged commit comparison reuses it without reading.
            _latest.Cancel();
            Request = request;
            IsLoading = false;
            return;
        }

        var ticket = _latest.Begin();
        Diagnostics.PerfTrace.Phase("comparison-show");
        Request = request;
        _loadStarted = Stopwatch.GetTimestamp();
        var displayed = _document;
        // Revalidating the comparison that is already shown (a refresh): nothing visible changes unless the key does.
        if (displayed is not { IsComplete: true } || displayed.Request != request)
        {
            IsLoading = true;
            State.ShowLoading("Reading changes…");
        }
        if (request.Kind == DiffKind.Commit)
        {
            // A commit comparison's key is object IDs only (no disk access) and Start only queues the read, so there is
            // nothing to move off the UI thread: present the cached or streaming document in this frame, without a
            // worker hop and a second dispatcher turn.
            var key = ComparisonService.CreateKey(checkout, request, head);
            Diagnostics.PerfTrace.Phase("comparison-key");
            if (displayed is { IsComplete: true } same && same.Key == key)
                Present(same);
            else if (_service.TryGetCached(key, out var cached))
                Present(cached);
            else
                Present(_service.Start(git, checkout, key, request, ticket.Token, out _));
            return;
        }
        _ = Task.Run(() =>
        {
            try
            {
                var key = ComparisonService.CreateKey(checkout, request, head);
                Diagnostics.PerfTrace.Phase("comparison-key");
                if (!ticket.IsCurrent)
                    return;
                if (displayed is { IsComplete: true } same && same.Key == key)
                {
                    _ui.Post(() => { if (ticket.IsCurrent) Present(same); });
                    return;
                }
                if (_service.TryGetCached(key, out var cached))
                {
                    _ui.Post(() => { if (ticket.IsCurrent) Present(cached); });
                    return;
                }
                var document = _service.Start(git, checkout, key, request, ticket.Token, out _);
                _ui.Post(() => { if (ticket.IsCurrent) Present(document); });
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or GitException or ArgumentException)
            {
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent)
                        return;
                    Present(null);
                    Placeholder = "Unable to load this comparison";
                    State.ShowError($"Unable to load this comparison. {Operations.OperationError.From(ex).Summary}", "Try again", Retry);
                });
            }
        }, ticket.Token);
    }

    /// <summary>Clears the comparison and cancels any read.</summary>
    public void Clear(string placeholder)
    {
        _latest.Cancel();
        _last = null;
        Request = null;
        Present(null);
        Placeholder = placeholder;
        State.ShowEmpty(placeholder);
    }

    /// <summary>Leaving the view: an unfinished read is cancelled; a completed comparison stays for the return.</summary>
    public void Suspend(string placeholder)
    {
        if (_document is { IsComplete: true } && !_isLoading)
            return;
        Clear(placeholder);
    }

    private void Present(ComparisonDocument? document)
    {
        if (!ReferenceEquals(_document, document))
        {
            if (_document != null)
            {
                _document.Changed -= OnDocumentChanged;
                _document.Tokens.Updated -= OnTokensUpdated;
            }
            if (document != null)
            {
                document.Changed += OnDocumentChanged;
                document.Tokens.Updated += OnTokensUpdated;
            }
            Document = document;
        }
        IsLoading = document is { Status: ComparisonStatus.Loading };
        UpdateState();
        if (document != null && document.Status != ComparisonStatus.Loading)
        {
            DocumentUpdated?.Invoke(document);
            DocumentCompleted?.Invoke(document);
        }
        Presented?.Invoke(document);
    }

    /// <summary>
    /// Raised on the UI thread whenever a request was answered: a new or cached document, or the shown one revalidated
    /// unchanged (the refresh bench's "done" for an unchanged checkout).
    /// </summary>
    public event Action<ComparisonDocument?>? Presented;

    private void OnDocumentChanged(ComparisonDocument document)
    {
        if (Interlocked.Exchange(ref _updatePosted, 1) != 0 && document.Status == ComparisonStatus.Loading)
            return;
        _ui.Post(() =>
        {
            Volatile.Write(ref _updatePosted, 0);
            if (!ReferenceEquals(document, _document))
                return;
            var finished = document.Status != ComparisonStatus.Loading;
            if (finished || document.Before.Count > 0)
                UpdateState();
            if (finished && IsLoading)
            {
                IsLoading = false;
                if (document.Status == ComparisonStatus.Failed)
                    Placeholder = "Unable to load this comparison";
                UpdateState();
                DocumentUpdated?.Invoke(document);
                DocumentCompleted?.Invoke(document);
                return;
            }
            DocumentUpdated?.Invoke(document);
        });
    }

    private void OnTokensUpdated(ComparisonDocument document)
    {
        if (Interlocked.Exchange(ref _tokensPosted, 1) != 0)
            return;
        _ui.Post(() =>
        {
            Volatile.Write(ref _tokensPosted, 0);
            if (ReferenceEquals(document, _document))
                DocumentUpdated?.Invoke(document);
        });
    }

    /// <summary>Maps the shown document to the centered message (or none when rows are shown).</summary>
    private void UpdateState()
    {
        var document = _document;
        if (document == null)
        {
            if (!_isLoading && State.Kind == ViewStateKind.Loading)
                State.ShowEmpty(_placeholder);
            return;
        }
        switch (document)
        {
            case { Status: ComparisonStatus.Loading, Before.Count: 0 }:
                State.ShowLoading("Reading changes…");
                break;
            case { Status: ComparisonStatus.Failed }:
                State.ShowError(document.Error is { } error
                    ? $"Unable to load this comparison. {Operations.OperationError.FromText(error).Summary}"
                    : "Unable to load this comparison", "Try again", Retry);
                break;
            case { Message: { } note }:
                State.ShowEmpty(note);
                break;
            case { Status: not ComparisonStatus.Loading, Before.Count: 0 }:
                State.ShowEmpty(document.Request.IgnoreWhitespace ? "No changes with whitespace ignored" : "No textual changes");
                break;
            default:
                State.ShowContent();
                break;
        }
    }
}