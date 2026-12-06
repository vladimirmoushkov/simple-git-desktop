using System.Diagnostics;
using System.Windows.Input;
using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Comparison;
using GitWorktreeClient.Workspace.Operations;
using GitWorktreeClient.Workspace.Shell;
using GitWorktreeClient.Workspace.Syntax;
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
    private readonly TimeProvider? _time;
    private readonly ComparisonService _service;
    private readonly LatestRequest _latest = new();
    private ComparisonDocument? _document;
    private DiffRequest? _request;
    private ConflictKind? _conflict;
    private string _placeholder;
    private bool _isLoading;
    private long _loadStarted;
    private int _updatePosted;
    private int _tokensPosted;

    private (GitRepository Git, RepositoryLocation Checkout, DiffRequest Request, string? Head)? _last;

    public ComparisonWorkflow(IUiDispatcher ui, ComparisonService service, string placeholder, TimeProvider? time = null)
    {
        _ui = ui;
        _time = time;
        _service = service;
        _placeholder = placeholder;
        State = new ViewState(ui, time);
        State.ShowEmpty(placeholder);
        Retry = new RelayCommand(() =>
        {
            if (_last is { } last)
            {
                Present(null);
                Show(last.Git, last.Checkout, last.Request, last.Head, Conflict);
            }
        });
    }

    /// <summary>The centered message shown instead of the comparison (no selection, loading, empty, error).</summary>
    public ViewState State { get; }

    private RelayCommand Retry { get; }

    public ComparisonDocument? Document { get => _document; private set => Set(ref _document, value); }
    public DiffRequest? Request { get => _request; private set => Set(ref _request, value); }

    /// <summary>The shown file's unmerged state (header tag, empty-state text); null for any other comparison.</summary>
    public ConflictKind? Conflict { get => _conflict; private set => Set(ref _conflict, value); }
    public string Placeholder { get => _placeholder; private set => Set(ref _placeholder, value); }
    public bool IsLoading { get => _isLoading; private set => Set(ref _isLoading, value); }

    /// <summary>The checkout of the shown request (for file actions).</summary>
    public RepositoryLocation? Checkout => _last?.Checkout;

    /// <summary>Stopwatch timestamp of the current read, for the 150 ms progress rule.</summary>
    public long LoadStarted => _loadStarted;

    public bool IgnoreWhitespace { get; set; }
    public bool FullContext { get; set; }

    /// <summary>
    /// The one suggested action for binary and too-large comparisons ("Open externally"), provided by the shell with
    /// the platform launcher. Null hides the action.
    /// </summary>
    public Func<DiffRequest, (string Label, ICommand Command)?>? ExternalAction { get; set; }

    /// <summary>
    /// When set, a comparison read is an operation in the status row ("Reading the comparison…", after 150 ms) whose
    /// Cancel stops Git and leaves "Reading this comparison was cancelled · Try again".
    /// </summary>
    public OperationTracker? Tracker { get; set; }

    private Operation? _reading;

    private ITimer? _readingTimer;
    private ITimer? _contextTimer;

    /// <summary>
    /// Most comparisons finish in a few frames: the operation (and the command refresh it causes) starts only when the
    /// read is still running after 120 ms; its text then shows after the tracker's own 150 ms.
    /// </summary>
    private void BeginReading(RequestTicket ticket, DiffRequest request)
    {
        EndReading();
        if (Tracker == null)
            return;
        _readingTimer = (_time ?? TimeProvider.System).CreateTimer(_ => _ui.Post(() =>
        {
            if (ticket.IsCurrent && _isLoading && _reading == null && Request == request)
                StartReading(ticket, request);
        }), null, TimeSpan.FromMilliseconds(120), Timeout.InfiniteTimeSpan);
    }

    private void StartReading(RequestTicket ticket, DiffRequest request)
    {
        var name = Path.GetFileName(request.Path);
        var operation = _reading = Tracker!.Start($"Reading the comparison of {name}…", OperationOptions.BackgroundRead);
        operation.Token.Register(() => _ui.Post(() =>
        {
            if (!ReferenceEquals(_reading, operation))
                return;
            _reading = null;
            if (ticket.IsCurrent)
                _latest.Cancel();
            operation.Cancelled();
            IsLoading = false;
            if (_document is { Status: ComparisonStatus.Loading })
                return; // the cancelled build reports Canceled and the state follows
            if (_document == null)
                State.ShowEmpty("Reading this comparison was cancelled", "Try again", Retry);
        }));
    }

    private void EndReading()
    {
        _readingTimer?.Dispose();
        _readingTimer = null;
        var operation = _reading;
        _reading = null;
        operation?.Complete();
    }

    /// <summary>
    /// Reads a comparison the user is likely to open next (the next file of a commit) into the cache, after the shown one
    /// finished. Only immutable (commit) comparisons, only up to <paramref name="rowLimit"/> lines, one at a time.
    /// </summary>
    public void Prewarm(GitRepository git, RepositoryLocation checkout, DiffRequest request, string? head, int rowLimit = 4_000)
    {
        request = WithOptions(request);
        if (request.Kind != DiffKind.Commit)
            return;
        var key = ComparisonService.CreateKey(checkout, request, head);
        if (_service.TryGetCached(key, out _) || _document?.Key == key)
            return;
        var ticket = _warm.Begin();
        _service.Start(git, checkout, key, request, OffUiCancellation.From(ticket.Token), out _, rowLimit);
    }

    private readonly LatestRequest _warm = new();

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

    public void Show(GitRepository git, RepositoryLocation checkout, DiffRequest request, string? head, ConflictKind? conflict = null)
    {
        request = WithOptions(request);
        _last = (git, checkout, request, head);
        Conflict = request.Kind == DiffKind.Conflict ? conflict : null;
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
            // Returning to an unchanged commit comparison reuses it without reading or redrawing.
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
        // The same file is shown and complete (a refresh): keep it on screen while its inputs are checked, and replace it
        // only if they changed. Anything else shows "Reading changes…" after 150 ms.
        var refreshing = displayed is { IsComplete: true } && displayed.Request == request;
        if (!refreshing)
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
            {
                var started = _service.Start(git, checkout, key, request, OffUiCancellation.From(ticket.Token), out _);
                BeginReading(ticket, request);
                Present(started);
            }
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
                var document = _service.Start(git, checkout, key, request, OffUiCancellation.From(ticket.Token), out _);
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent)
                        return;
                    BeginReading(ticket, request);
                    Present(document);
                });
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or GitException or ArgumentException)
            {
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent)
                        return;
                    Present(null);
                    Placeholder = "Unable to load this comparison";
                    State.ShowError($"Unable to load this comparison. {OperationError.From(ex).Summary}", "Try again", Retry);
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
        Conflict = null;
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
        if (document != null && ReferenceEquals(_document, document) && document.Status != ComparisonStatus.Loading && !_isLoading)
        {
            // Already shown and finished: nothing to redraw, but the request was answered (revalidated unchanged).
            UpdateState();
            Presented?.Invoke(document);
            return;
        }
        if (!ReferenceEquals(_document, document))
        {
            if (_document != null)
            {
                _document.Changed -= OnDocumentChanged;
                _document.Tokens.Updated -= OnTokensUpdated;
                _document.Tokens.ReleaseContext();
            }
            if (document != null)
            {
                document.Changed += OnDocumentChanged;
                document.Tokens.Updated += OnTokensUpdated;
            }
            Document = document;
            _contextTimer?.Dispose();
            // The full files for syntax context are read a moment later, so they never compete with the first frame
            // (patch-text colors show meanwhile); a selection that moves on before then reads nothing.
            if (document != null)
                _contextTimer = (_time ?? TimeProvider.System).CreateTimer(_ => _ui.Post(() =>
                {
                    if (ReferenceEquals(_document, document))
                        LoadSyntaxContext(document);
                }), null, TimeSpan.FromMilliseconds(250), Timeout.InfiniteTimeSpan);
        }
        IsLoading = document is { Status: ComparisonStatus.Loading };
        if (document is not { Status: ComparisonStatus.Loading })
            EndReading();
        if (document is { Status: ComparisonStatus.TooLarge, Before.Count: > 0 })
            document.ReleaseRows();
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

    /// <summary>
    /// Reads both sides' full files (within Core's 2 MB limit) on a worker, once per document, so the tokenizer can
    /// color the visible rows with full-file context; the patch-text colors show until then.
    /// </summary>
    private void LoadSyntaxContext(ComparisonDocument document)
    {
        if (_last is not { } last || document.Status is ComparisonStatus.Failed or ComparisonStatus.TooLarge ||
            !document.Tokens.BeginContextLoad())
            return;
        var request = document.Request;
        var git = last.Git;
        _ = Task.Run(async () =>
        {
            string? oldText = null, newText = null;
            try
            {
                // The grammar registry loads on first use: never on the UI thread.
                if (!SyntaxService.Shared.HasGrammar(request.Path) &&
                    (request.OldPath == null || !SyntaxService.Shared.HasGrammar(request.OldPath)))
                {
                    document.Tokens.SetContext(null, null);
                    return;
                }
                using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(20));
                var oldRead = request.Kind == DiffKind.Untracked ? Task.FromResult<string?>(null)
                    : git.ReadDiffSideAsync(request, old: true, timeout.Token);
                var newRead = git.ReadDiffSideAsync(request, old: false, timeout.Token);
                oldText = await oldRead.ConfigureAwait(false);
                newText = await newRead.ConfigureAwait(false);
            }
            catch (Exception ex) when (ex is GitException or IOException or UnauthorizedAccessException or ArgumentException
                                           or InvalidOperationException or OperationCanceledException)
            {
                // No context: the patch-text colors are final.
            }
            document.Tokens.SetContext(oldText, newText);
        });
    }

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
            if (finished)
                EndReading();
            if (finished && document.Status == ComparisonStatus.TooLarge && document.Before.Count > 0)
                document.ReleaseRows();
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
        var external = ExternalAction?.Invoke(document.Request);
        switch (document)
        {
            case { Status: ComparisonStatus.Loading, Before.Count: 0 } when document.Notice == null:
                State.ShowLoading("Reading changes…");
                break;
            case { Status: ComparisonStatus.Failed }:
                State.ShowError(document.Error is { } error
                    ? $"Unable to load this comparison. {OperationError.FromText(error).Summary}"
                    : "Unable to load this comparison", "Try again", Retry);
                break;
            case { Status: ComparisonStatus.TooLarge }:
                State.ShowEmpty(
                    $"This comparison is too large to show here (more than {ComparisonDocument.SourceRowLimit:N0} lines).",
                    external?.Label, external?.Command);
                break;
            case { Status: ComparisonStatus.Canceled, Before.Count: 0 }:
                State.ShowEmpty("Reading this comparison was cancelled", "Try again", Retry);
                break;
            case { Status: not ComparisonStatus.Loading, Before.Count: 0 } when Conflict is { } conflict &&
                                                                             !document.Header.IsBinary && document.Message != "Binary file changed":
                // A conflicted file with no textual difference from this side: name the conflict and what to do.
                State.ShowEmpty(conflict.EmptyText);
                break;
            case { Notice: { } notice }:
                var binary = document.Header.IsBinary || document.Message == "Binary file changed";
                State.ShowEmpty(notice, binary ? external?.Label : null, binary ? external?.Command : null);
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
