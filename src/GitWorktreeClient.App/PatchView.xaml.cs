using System.Diagnostics;
using System.IO;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Threading;
using GitWorktreeClient.Core;
using ICSharpCode.AvalonEdit;
using Microsoft.Win32;

namespace GitWorktreeClient.App;

public partial class PatchView : UserControl
{
    private enum LayoutMode { Unified, SideBySide, Stacked }
    private sealed record Viewport(int Row, int? Before, int? After, double X, double Y, double WithinRow);
    private readonly record struct FileStamp(long Size, DateTime WriteTime, DateTime CreationTime, FileAttributes Attributes);
    private readonly record struct InputStamps(FileStamp? Index, FileStamp? Path, FileStamp? OldPath);
    private sealed record SmallPreview(GitRepository Git, InputStamps? Inputs, StreamPage<AlignedDiffRow> Page, VisualDiffPage Visual);
    private sealed record WarmPreview(DiffRequest Request, CancellationTokenSource Read, Task<SmallPreview?> Task);

    private sealed class Session(GitRepository git, DiffRequest request, RepositoryLocation? checkout)
    {
        private Task<(string? Old, string? New)>? _sources;
        public GitRepository Git { get; } = git;
        public DiffRequest Request { get; } = request;
        public RepositoryLocation? Checkout { get; } = checkout;
        public PagedStream<AlignedDiffRow> Pages { get; } = new(
            token => DiffAlignment.ReadAsync(checkout == null ? git.ReadDiffLinesAsync(request, token) :
                git.ReadPreviewDiffLinesAsync(checkout, request, token), token), 400);
        public CancellationTokenSource Cancellation { get; } = new();
        public StreamPage<AlignedDiffRow>? Page { get; set; }
        public bool NoEarlierChange { get; set; }
        public bool NoLaterChange { get; set; }
        public Task<(string? Old, string? New)> ReadSourcesAsync() => _sources ??= Task.Run(ReadAsync, Cancellation.Token);

        private async Task<(string? Old, string? New)> ReadAsync()
        {
            var oldCode = PatchSyntax.ScopeForPath(Request.OldPath ?? Request.Path) == null
                ? Task.FromResult<string?>(null) : Git.ReadDiffSideAsync(Request, old: true, Cancellation.Token);
            var newCode = PatchSyntax.ScopeForPath(Request.Path) == null
                ? Task.FromResult<string?>(null) : Git.ReadDiffSideAsync(Request, old: false, Cancellation.Token);
            await Task.WhenAll(oldCode, newCode).ConfigureAwait(false);
            return (oldCode.Result, newCode.Result);
        }

        public async Task DisposeAsync()
        {
            await Cancellation.CancelAsync();
            try
            {
                if (_sources != null)
                    await _sources;
            }
            catch (Exception ex) when (ex is OperationCanceledException || MainWindow.IsWorkflowError(ex)) { }
            finally
            {
                await Pages.DisposeAsync();
                Cancellation.Dispose();
            }
        }
    }

    private readonly DiffTextRenderer _before = new();
    private readonly DiffTextRenderer _after = new();
    private readonly DiffLineGutter _beforeGutter = new();
    private readonly DiffLineGutter _afterGutter = new();
    private TextEditor? _secondEditor;
    private LayoutMode _layout = LayoutMode.SideBySide;
    private IReadOnlyDictionary<int, IReadOnlyList<SyntaxSpan>> _colors = new Dictionary<int, IReadOnlyList<SyntaxSpan>>();
    private int[] _changeRows = [];
    private int? _lastJump;
    private TextEditor? _scrollFollower;
    private double? _forwardedX;
    private double? _forwardedY;
    private bool _painting;
    private Session? _active;
    private CancellationTokenSource? _highlighting;
    private CancellationTokenSource? _export;
    private bool _reading;
    private int _layoutRevision;
    private StreamPage<AlignedDiffRow>? _displayedPage;
    private VisualDiffPage? _displayedVisual;
    private bool _syntaxFromContext;
    private Viewport? _restoringViewport;
    private readonly Dictionary<DiffRequest, SmallPreview> _smallPreviews = new();
    private WarmPreview? _warmPreview;
    private int _previewGeneration;
    private int _displayedPreviewGeneration;
    private const string VisibleContextNote = " · syntax from visible context";

    public PatchView()
    {
        InitializeComponent();
        Configure(Editor, _before, _beforeGutter);
        ChangeMap.JumpToRow += JumpTo;
        Loaded += (_, _) => App.PaletteChanged += OnPaletteChanged;
        Unloaded += (_, _) => App.PaletteChanged -= OnPaletteChanged;
        Reset("Select a file");
    }

    internal Task LoadAsync(GitRepository git, DiffRequest request) =>
        LoadComparisonAsync(git, request, null);

    internal Task LoadCheckoutAsync(GitRepository git, RepositoryLocation checkout, DiffRequest request) =>
        LoadComparisonAsync(git, request, checkout);

    private bool CompletedCommitPreview => !_reading && _displayedPreviewGeneration == _previewGeneration &&
        _active is { Request.Kind: DiffKind.Commit, Page: { Number: 0, HasNext: false } };

    internal bool RetainCompletedCommitPreview()
    {
        StopWarmPreview();
        return CompletedCommitPreview && _export == null;
    }

    internal bool HasCompletedCommitPreview(GitRepository git, DiffRequest request) => CompletedCommitPreview &&
        _active is { } current && ReferenceEquals(current.Git, git) && current.Request == WithDiffOptions(request);

    private async Task LoadComparisonAsync(GitRepository git, DiffRequest request, RepositoryLocation? checkout)
    {
        var currentRequest = WithDiffOptions(request);
        var retainViewport = _active is { } previous && previous.Request == currentRequest && _before.Rows.Count > 0;
        var warmed = _warmPreview is { } pending && pending.Request == currentRequest ? pending.Task : null;
        if (warmed == null)
            StopWarmPreview();
        var pageNumber = retainViewport ? _displayedPage?.Number ?? 0 : 0;
        if (retainViewport)
            RetireSession();
        else
            ResetSurface("Reading changes…");
        var session = new Session(git, currentRequest, checkout);
        _active = session;
        PatchName.Text = request.OldPath != null && request.OldPath != request.Path
            ? $"{request.OldPath} → {request.Path}" : request.Path;
        PatchName.ToolTip = PatchName.Text;

        var generation = _previewGeneration;
        var cacheable = !retainViewport && CanCache(currentRequest, checkout);
        var token = session.Cancellation.Token;
        InputStamps? inputs = null;
        if (cacheable)
        {
            try
            {
                SmallPreview? prepared = null;
                if (warmed != null)
                {
                    try { prepared = await warmed.WaitAsync(token); }
                    catch (Exception ex) when (ex is OperationCanceledException || MainWindow.IsWorkflowError(ex)) { }
                }
                inputs = await ReadPreviewInputsAsync(checkout, currentRequest, token);
                if (!ReferenceEquals(_active, session))
                    return;
                if (generation == _previewGeneration && (prepared ?? _smallPreviews.GetValueOrDefault(currentRequest)) is { } cached &&
                    ReferenceEquals(cached.Git, git) && cached.Inputs == inputs)
                {
                    PresentPage(session, cached.Page, cached.Visual, preserveViewport: false, seekDirection: 0);
                    UpdateButtons();
                    return;
                }
            }
            catch (Exception ex) when (ex is OperationCanceledException || MainWindow.IsWorkflowError(ex)) { cacheable = false; }
        }

        if (!ReferenceEquals(_active, session))
            return;
        await ReadPageAsync(session, pageNumber, preserveViewport: retainViewport);
        if (cacheable && ReferenceEquals(_active, session) && _displayedPage is { } page &&
            _displayedVisual is { } visual && FitsSmallPreview(page))
        {
            try
            {
                if (inputs == await ReadPreviewInputsAsync(checkout, currentRequest, token) &&
                    generation == _previewGeneration)
                    RememberSmallPreview(currentRequest, new SmallPreview(git, inputs, page, visual));
            }
            catch (Exception ex) when (ex is OperationCanceledException || MainWindow.IsWorkflowError(ex)) { }
        }
    }

    internal void WarmSmallPreview(GitRepository git, RepositoryLocation checkout, DiffRequest request)
    {
        var configured = WithDiffOptions(request);
        if (!CanCache(configured, checkout) || _smallPreviews.ContainsKey(configured) || _warmPreview?.Request == configured)
            return;

        StopWarmPreview();
        var read = new CancellationTokenSource();
        var token = read.Token;
        var task = Task.Run(async () =>
        {
            await Task.Delay(180, token).ConfigureAwait(false);
            var before = PreviewInputs(checkout, configured);
            await using var pages = new PagedStream<AlignedDiffRow>(lifetime =>
                DiffAlignment.ReadAsync(git.ReadPreviewDiffLinesAsync(checkout, configured, lifetime), lifetime), 400);
            var page = await pages.ReadPageAsync(0).WaitAsync(token).ConfigureAwait(false);
            return FitsSmallPreview(page) && before == PreviewInputs(checkout, configured)
                ? new SmallPreview(git, before, page, VisualDiffPage.FromAligned(page.Items, token)) : null;
        }, token);
        var warm = _warmPreview = new WarmPreview(configured, read, task);
        _ = RememberWarmPreviewAsync(warm, _previewGeneration);
    }

    private async Task RememberWarmPreviewAsync(WarmPreview warm, int generation)
    {
        try
        {
            var result = await warm.Task;
            if (result != null && generation == _previewGeneration && ReferenceEquals(_warmPreview, warm))
                RememberSmallPreview(warm.Request, result);
        }
        catch (Exception ex) when (ex is OperationCanceledException || MainWindow.IsWorkflowError(ex)) { }
        finally
        {
            if (ReferenceEquals(_warmPreview, warm))
                _warmPreview = null;
            warm.Read.Dispose();
        }
    }

    internal void InvalidatePreviews()
    {
        _previewGeneration++;
        _smallPreviews.Clear();
        StopWarmPreview();
    }

    private void StopWarmPreview()
    {
        var warm = _warmPreview;
        _warmPreview = null;
        if (warm != null)
            _ = warm.Read.CancelAsync();
    }

    private static bool CanCache(DiffRequest request, RepositoryLocation? checkout) =>
        request.Kind == DiffKind.Commit || checkout != null && request.Kind is DiffKind.Worktree or DiffKind.Untracked;

    private static bool FitsSmallPreview(StreamPage<AlignedDiffRow> page) =>
        !page.HasNext && page.Number == 0 && page.Items.Count <= 120 &&
        page.Items.Sum(row => (row.Before?.Text.Length ?? 0) + (row.After?.Text.Length ?? 0)) <= 100_000;

    private static InputStamps? PreviewInputs(RepositoryLocation? checkout, DiffRequest request) =>
        checkout != null && request.Kind != DiffKind.Commit ? ReadInputStamps(checkout, request) : null;

    private static Task<InputStamps?> ReadPreviewInputsAsync(RepositoryLocation? checkout, DiffRequest request, CancellationToken token) =>
        request.Kind == DiffKind.Commit ? Task.FromResult<InputStamps?>(null) : Task.Run(() => PreviewInputs(checkout, request), token);

    private void RememberSmallPreview(DiffRequest request, SmallPreview preview)
    {
        if (_smallPreviews.Count >= 12 && !_smallPreviews.ContainsKey(request))
            _smallPreviews.Remove(_smallPreviews.Keys.First());
        _smallPreviews[request] = preview;
    }

    internal async Task<bool> RefreshAlongsideStatusAsync(GitRepository git, RepositoryLocation repository, DiffRequest request,
        Task<bool> selectionConfirmed, CancellationToken token)
    {
        var configured = WithDiffOptions(request);
        if (_active is not { } expected || expected.Request != configured ||
            _displayedPage is not { } displayed || _reading || _export != null)
            return false;

        var incoming = new Session(git, configured, repository);
        var firstPage = Task.Run(async () =>
        {
            var input = ReadInputStamps(repository, request);
            await incoming.Pages.ReadPageAsync(displayed.Number).ConfigureAwait(false);
            return input;
        }, token);
        var adopted = false;
        try
        {
            if (!await selectionConfirmed.WaitAsync(token))
                return false;
            var input = await firstPage.WaitAsync(token);
            if (input != await Task.Run(() => ReadInputStamps(repository, request), token))
                return false;
            token.ThrowIfCancellationRequested();
            if (!ReferenceEquals(_active, expected) || !ReferenceEquals(_displayedPage, displayed) ||
                _reading || _export != null)
                return false;

            RetireSession();
            _active = incoming;
            adopted = true;
            await ReadPageAsync(incoming, displayed.Number, preserveViewport: true);
            return true;
        }
        catch (Exception ex) when (ex is OperationCanceledException || MainWindow.IsWorkflowError(ex))
        {
            // A failed speculative read leaves the current comparison available for the normal reload.
            return false;
        }
        finally
        {
            if (!adopted)
            {
                await incoming.DisposeAsync();
                try { await firstPage; }
                catch (Exception ex) when (ex is OperationCanceledException || MainWindow.IsWorkflowError(ex)) { }
            }
        }
    }

    private static InputStamps ReadInputStamps(
        RepositoryLocation repository, DiffRequest request)
    {
        var index = Stamp(Path.Combine(repository.GitDirectory, "index"));
        return request.Kind == DiffKind.Index ? new InputStamps(index, null, null) :
            new InputStamps(index, Stamp(Path.Combine(request.Directory, request.Path)),
                request.OldPath != null ? Stamp(Path.Combine(request.Directory, request.OldPath)) : null);

        static FileStamp? Stamp(string path)
        {
            var file = new FileInfo(path);
            return file.Exists ? new FileStamp(file.Length, file.LastWriteTimeUtc, file.CreationTimeUtc, file.Attributes) : null;
        }
    }

    private DiffRequest WithDiffOptions(DiffRequest request) => request with
    {
        IgnoreWhitespace = IgnoreSpaces.IsChecked == true,
        FullContext = FullContext.IsChecked == true
    };

    private void RetireSession()
    {
        var old = _active;
        _active = null;
        _reading = false;
        if (_export != null)
            _ = _export.CancelAsync();
        if (_highlighting != null)
            _ = _highlighting.CancelAsync();
        if (old != null)
            _ = old.DisposeAsync();
    }

    internal void Reset(string empty)
    {
        StopWarmPreview();
        ResetSurface(empty);
    }

    private void ResetSurface(string empty)
    {
        RetireSession();
        _layoutRevision++;
        _restoringViewport = null;
        _colors = new Dictionary<int, IReadOnlyList<SyntaxSpan>>();
        _displayedPage = null;
        _displayedVisual = null;
        _syntaxFromContext = false;
        _changeRows = [];
        _lastJump = null;
        _painting = true;
        try
        {
            Paint(Editor, _before, _beforeGutter, [], before: true, both: _layout == LayoutMode.Unified);
            if (_secondEditor != null)
                Paint(_secondEditor, _after, _afterGutter, [], before: false, both: false);
        }
        finally { _painting = false; }
        ChangeMap.Show([]);
        ChangeMap.Visibility = Visibility.Collapsed;
        BeforeLabel.Visibility = Visibility.Collapsed;
        SecondPane.Visibility = Visibility.Collapsed;
        SecondColumn.Width = SecondRow.Height = new GridLength(0);
        EmptyPatch.Text = empty;
        EmptyPatch.Visibility = Visibility.Visible;
        PatchName.Text = "Diff";
        PatchName.ToolTip = null;
        PatchStatus.Text = "";
        PatchStatus.ToolTip = null;
        UpdateButtons();
    }

    private async Task ReadPageAsync(Session session, int number, bool preserveViewport = false, int seekDirection = 0)
    {
        if (_reading)
            return;
        _reading = true;
        var previousStatus = PatchStatus.Text;
        PatchStatus.Text = seekDirection == 0 ? "Reading changes…" : "Finding change…";
        UpdateButtons();
        try
        {
            var token = session.Cancellation.Token;
            StreamPage<AlignedDiffRow> page;
            while (true)
            {
                page = await session.Pages.ReadPageAsync(number);
                if (!ReferenceEquals(_active, session))
                    return;
                if (seekDirection == 0 || page.Items.Any(row => row.Before?.Kind == PatchLineKind.Removed || row.After?.Kind == PatchLineKind.Added))
                    break;

                if (seekDirection > 0 ? !page.HasNext : number == 0)
                {
                    if (seekDirection > 0) session.NoLaterChange = true;
                    else session.NoEarlierChange = true;
                    PatchStatus.Text = previousStatus;
                    return;
                }
                number += seekDirection;
            }
            if (preserveViewport && page.Items.Count == 0 && number > 0)
                page = await session.Pages.ReadPageAsync(0);
            var oldPage = preserveViewport ? _displayedPage : null;
            var oldVisual = _displayedVisual;
            var visual = await Task.Run(() => oldVisual != null && oldPage is { } displayed && displayed.Number == page.Number &&
                displayed.Items.SequenceEqual(page.Items) ? oldVisual : VisualDiffPage.FromAligned(page.Items, token), token);
            if (!ReferenceEquals(_active, session))
                return;
            PresentPage(session, page, visual, preserveViewport, seekDirection);
        }
        catch (OperationCanceledException) { }
        catch (ObjectDisposedException) { }
        catch (Exception ex) when (MainWindow.IsWorkflowError(ex))
        {
            if (ReferenceEquals(_active, session))
            {
                PatchStatus.Text = ex.Message.Split('\n')[0];
                PatchStatus.ToolTip = ex.Message;
                EmptyPatch.Text = "Unable to load this comparison";
                EmptyPatch.Visibility = Visibility.Visible;
            }
        }
        finally
        {
            if (ReferenceEquals(_active, session))
            {
                _reading = false;
                UpdateButtons();
            }
        }
    }

    private void PresentPage(Session session, StreamPage<AlignedDiffRow> page, VisualDiffPage visual,
        bool preserveViewport, int seekDirection)
    {
        session.Page = page;
        _displayedPage = page;
        _displayedPreviewGeneration = _previewGeneration;
        session.NoEarlierChange = session.NoLaterChange = false;
        if (!ReferenceEquals(visual, _displayedVisual))
        {
            var viewport = preserveViewport ? CaptureViewport() : null;
            _displayedVisual = visual;
            _syntaxFromContext = false;
            _colors = new Dictionary<int, IReadOnlyList<SyntaxSpan>>();
            ApplyLayout(visual, viewport);
        }
        var additions = visual.Unified.Count(row => row.Kind == PatchLineKind.Added);
        var removals = visual.Unified.Count(row => row.Kind == PatchLineKind.Removed);
        var count = $"+{additions:N0}  −{removals:N0}";
        PatchStatus.Text = visual.Unified.Count == 0 ? "" : page.HasNext || page.Number > 0
            ? $"{count} · page {page.Number + 1:N0}" : count;
        if (_syntaxFromContext)
            PatchStatus.Text += VisibleContextNote;
        PatchStatus.ToolTip = PatchStatus.Text;
        EmptyPatch.Visibility = visual.Unified.Count == 0 ? Visibility.Visible : Visibility.Collapsed;
        EmptyPatch.Text = visual.Message ?? (session.Request.IgnoreWhitespace ? "No changes with whitespace ignored" : "No textual changes");
        if (visual.SyntaxLines.Count > 0)
            _ = HighlightAsync(session, page, visual.SyntaxLines);
        if (seekDirection != 0 && _changeRows.Length > 0)
            JumpTo(seekDirection > 0 ? _changeRows[0] : _changeRows[^1]);
    }

    private async Task HighlightAsync(Session session, StreamPage<AlignedDiffRow> page, IReadOnlyList<PatchLine> syntaxLines)
    {
        if (_highlighting != null)
            _ = _highlighting.CancelAsync();
        var read = new CancellationTokenSource();
        _highlighting = read;
        try
        {
            (string? Old, string? New) sources;
            try { sources = await session.ReadSourcesAsync(); }
            catch (Exception ex) when (MainWindow.IsWorkflowError(ex)) { sources = default; }
            if (read.IsCancellationRequested || !ReferenceEquals(_active, session) || !ReferenceEquals(page, session.Page))
                return;
            var syntax = await PatchSyntax.ColorizeAsync(session.Request, syntaxLines, sources, read.Token);
            await Dispatcher.Yield(DispatcherPriority.Background);
            if (!read.IsCancellationRequested && ReferenceEquals(_active, session) && ReferenceEquals(page, session.Page))
            {
                if (_syntaxFromContext != syntax.UsesVisibleContext && !_reading && _export == null)
                {
                    if (syntax.UsesVisibleContext)
                        PatchStatus.Text += VisibleContextNote;
                    else if (PatchStatus.Text.EndsWith(VisibleContextNote, StringComparison.Ordinal))
                        PatchStatus.Text = PatchStatus.Text[..^VisibleContextNote.Length];
                    PatchStatus.ToolTip = PatchStatus.Text;
                }
                _syntaxFromContext = syntax.UsesVisibleContext;
                if (_colors.Count != syntax.Colors.Count || syntax.Colors.Any(pair =>
                        !_colors.TryGetValue(pair.Key, out var previous) || !previous.SequenceEqual(pair.Value)))
                {
                    _colors = syntax.Colors;
                    Redraw();
                }
            }
        }
        catch (OperationCanceledException) { }
        catch (Exception ex) when (MainWindow.IsWorkflowError(ex) ||
                                   ex is NotSupportedException or DllNotFoundException or TypeInitializationException)
        {
            // Patch text is already visible. Syntax rendering is optional for any given file.
        }
        finally
        {
            if (ReferenceEquals(_highlighting, read))
                _highlighting = null;
            read.Dispose();
        }
    }

    private void OnPaletteChanged() => Redraw();

    private async void OnDiffOptionChanged(object sender, RoutedEventArgs e)
    {
        if (_active is { } session)
            await LoadComparisonAsync(session.Git, session.Request, session.Checkout);
    }

    private void OnLayoutChanged(object sender, RoutedEventArgs e)
    {
        var viewport = CaptureViewport();
        _layout = ReferenceEquals(sender, UnifiedLayout) ? LayoutMode.Unified :
            ReferenceEquals(sender, StackLayout) ? LayoutMode.Stacked : LayoutMode.SideBySide;
        UnifiedLayout.IsChecked = _layout == LayoutMode.Unified;
        SplitLayout.IsChecked = _layout == LayoutMode.SideBySide;
        StackLayout.IsChecked = _layout == LayoutMode.Stacked;
        if (_displayedVisual is { } visual)
            ApplyLayout(visual, viewport);
    }

    private void ApplyLayout(VisualDiffPage visual, Viewport? viewport)
    {
        var revision = ++_layoutRevision;
        _restoringViewport = viewport;
        _painting = true;
        _scrollFollower = null;
        _forwardedX = _forwardedY = null;
        try
        {
            var both = _layout == LayoutMode.Unified;
            var showSides = !both && visual.Unified.Count > 0;
            BeforeLabel.Visibility = SecondPane.Visibility = showSides ? Visibility.Visible : Visibility.Collapsed;
            SecondColumn.Width = showSides && _layout == LayoutMode.SideBySide ? new GridLength(1, GridUnitType.Star) : new GridLength(0);
            SecondRow.Height = showSides && _layout == LayoutMode.Stacked ? new GridLength(1, GridUnitType.Star) : new GridLength(0);
            Grid.SetRow(SecondPane, _layout == LayoutMode.Stacked ? 1 : 0);
            Grid.SetColumn(SecondPane, _layout == LayoutMode.SideBySide ? 1 : 0);
            SecondPane.BorderThickness = _layout == LayoutMode.Stacked ? new Thickness(0, 1, 0, 0) : new Thickness(1, 0, 0, 0);
            AutomationProperties.SetName(Editor, both ? "Unified diff" : "Before diff");
            var rows = both ? visual.Unified : visual.Before;
            Paint(Editor, _before, _beforeGutter, rows, before: true, both: both, preserveViewport: viewport != null);
            if (showSides)
            {
                var second = GetSecondEditor();
                Paint(second, _after, _afterGutter, visual.After, before: false, both: false, preserveViewport: viewport != null);
            }

            _changeRows = rows.Select((row, index) => (row, index)).Where(item => item.row.BlockStart)
                .Select(item => item.index).ToArray();
            _lastJump = null;
            ChangeMap.Show(both ? rows : visual.Before.Select((row, index) => row.IsChange ? row : visual.After[index]).ToArray());
            ChangeMap.Visibility = _changeRows.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
            Redraw();
        }
        finally { _painting = false; }
        if (viewport != null)
            _ = RestoreAfterLayoutAsync(viewport, revision);
        UpdateButtons();
    }

    private async Task RestoreAfterLayoutAsync(Viewport viewport, int revision)
    {
        await Dispatcher.Yield(DispatcherPriority.Loaded);
        if (revision != _layoutRevision)
            return;

        RestoreViewport(viewport);

        // The ScrollViewer reports queued offsets on the next layout pass.
        await Dispatcher.Yield(DispatcherPriority.ContextIdle);
        if (revision == _layoutRevision)
            _restoringViewport = null;
    }

    private Viewport? CaptureViewport()
    {
        if (_restoringViewport is { } pending)
            return pending;
        if (_before.Rows.Count == 0)
            return null;
        var textView = Editor.TextArea.TextView;
        var y = Editor.VerticalOffset;
        var row = Math.Min(textView.GetDocumentLineByVisualTop(y).LineNumber - 1, _before.Rows.Count - 1);
        var top = textView.GetVisualTopByDocumentLine(row + 1);
        var source = _before.Rows[row];
        var after = source.After ?? (_layout != LayoutMode.Unified && row < _after.Rows.Count ? _after.Rows[row].After : null);
        return new Viewport(row, source.Before, after, Editor.HorizontalOffset, y, Math.Max(0, y - top));
    }

    private void RestoreViewport(Viewport viewport)
    {
        if (_before.Rows.Count == 0)
            return;
        UpdateLayout();
        var rows = _before.Rows;
        var row = -1;
        for (var index = 0; index < rows.Count; index++)
        {
            var line = rows[index];
            var after = line.After ?? (_layout != LayoutMode.Unified && index < _after.Rows.Count ? _after.Rows[index].After : null);
            if (viewport.Before.HasValue ? line.Before == viewport.Before : viewport.After.HasValue && after == viewport.After)
            {
                row = index;
                break;
            }
        }
        if (row < 0)
            row = Math.Min(viewport.Row, rows.Count - 1);
        var xRange = Math.Max(0, Editor.ExtentWidth - Editor.ViewportWidth);
        var yRange = Math.Max(0, Editor.ExtentHeight - Editor.ViewportHeight);
        var x = Math.Clamp(viewport.X, 0, xRange);
        var y = row == viewport.Row ? viewport.Y : Editor.TextArea.TextView.GetVisualTopByDocumentLine(row + 1) + viewport.WithinRow;
        y = Math.Clamp(y, 0, yRange);
        Editor.ScrollToHorizontalOffset(x);
        Editor.ScrollToVerticalOffset(y);
        if (_layout != LayoutMode.Unified && _secondEditor is { } second)
        {
            second.ScrollToHorizontalOffset(ProportionalOffset(x, xRange, second.ExtentWidth - second.ViewportWidth));
            second.ScrollToVerticalOffset(ProportionalOffset(y, yRange, second.ExtentHeight - second.ViewportHeight));
        }
    }

    private TextEditor GetSecondEditor()
    {
        if (_secondEditor != null)
            return _secondEditor;
        var pane = new TextEditor
        {
            Style = (Style)FindResource("DiffTextEditor"),
            IsReadOnly = true, WordWrap = false, FontFamily = Editor.FontFamily, FontSize = Editor.FontSize,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Auto, VerticalScrollBarVisibility = ScrollBarVisibility.Auto
        };
        pane.SetResourceReference(BackgroundProperty, "AppPanel");
        pane.SetResourceReference(ForegroundProperty, "AppText");
        AutomationProperties.SetName(pane, "After diff");
        Configure(pane, _after, _afterGutter);
        SecondEditorHost.Content = _secondEditor = pane;
        return pane;
    }

    private void Configure(TextEditor pane, DiffTextRenderer renderer, DiffLineGutter gutter)
    {
        pane.TextArea.LeftMargins.Add(gutter);
        pane.TextArea.TextView.LineTransformers.Add(renderer);
        pane.TextArea.TextView.BackgroundRenderers.Add(renderer);
        pane.AddHandler(ScrollViewer.ScrollChangedEvent, new ScrollChangedEventHandler(OnScrollChanged));
        pane.PreviewMouseWheel += OnEditorMouseWheel;
        pane.Options.EnableHyperlinks = false;
        pane.Options.EnableEmailHyperlinks = false;
    }

    private static void Paint(TextEditor editor, DiffTextRenderer renderer, DiffLineGutter gutter,
        IReadOnlyList<DiffRow> rows, bool before, bool both, bool preserveViewport = false)
    {
        if (!ReferenceEquals(renderer.Rows, rows))
        {
            var text = string.Join('\n', rows.Select(row => row.Text));
            if (!string.Equals(editor.Text, text, StringComparison.Ordinal))
                editor.Text = text;
        }
        renderer.Rows = rows;
        gutter.Show(rows, before, both);
        if (!preserveViewport)
            editor.ScrollToHome();
    }

    private void Redraw()
    {
        _before.Colors = _after.Colors = _colors;
        Editor.TextArea.TextView.Redraw();
        _secondEditor?.TextArea.TextView.Redraw();
        _beforeGutter.InvalidateVisual();
        _afterGutter.InvalidateVisual();
        ChangeMap.InvalidateVisual();
    }

    private void OnEditorMouseWheel(object sender, MouseWheelEventArgs e)
    {
        if (sender is not TextEditor pane || (Keyboard.Modifiers & ModifierKeys.Shift) == 0)
            return;
        pane.ScrollToHorizontalOffset(Math.Clamp(pane.HorizontalOffset - e.Delta / 120.0 * 48,
            0, Math.Max(0, pane.ExtentWidth - pane.ViewportWidth)));
        e.Handled = true;
    }

    private void OnScrollChanged(object sender, ScrollChangedEventArgs e)
    {
        if (_painting || _restoringViewport != null || _layout == LayoutMode.Unified || _secondEditor == null ||
            sender is not TextEditor source)
            return;

        var horizontal = e.HorizontalChange != 0;
        var vertical = e.VerticalChange != 0;
        if (ReferenceEquals(source, _scrollFollower))
        {
            if (horizontal && _forwardedX is { } x)
            {
                if (Math.Abs(e.HorizontalOffset - x) < 1)
                    horizontal = false;
                _forwardedX = null;
            }
            if (vertical && _forwardedY is { } y)
            {
                if (Math.Abs(e.VerticalOffset - y) < 1)
                    vertical = false;
                _forwardedY = null;
            }
        }

        if (!horizontal && !vertical)
            return;
        var target = ReferenceEquals(source, Editor) ? _secondEditor : Editor;
        if (!ReferenceEquals(_scrollFollower, target))
            _forwardedX = _forwardedY = null;
        _scrollFollower = target;

        if (horizontal)
        {
            var offset = ProportionalOffset(e.HorizontalOffset, e.ExtentWidth - e.ViewportWidth, target.ExtentWidth - target.ViewportWidth);
            if (Math.Abs(offset - target.HorizontalOffset) >= 1)
            {
                _forwardedX = offset;
                target.ScrollToHorizontalOffset(offset);
            }
        }
        if (vertical)
        {
            var offset = ProportionalOffset(e.VerticalOffset, e.ExtentHeight - e.ViewportHeight, target.ExtentHeight - target.ViewportHeight);
            if (Math.Abs(offset - target.VerticalOffset) >= 1)
            {
                _forwardedY = offset;
                target.ScrollToVerticalOffset(offset);
            }
        }
    }

    internal static double ProportionalOffset(double offset, double sourceRange, double targetRange) =>
        sourceRange <= 0 || targetRange <= 0 || !double.IsFinite(sourceRange) || !double.IsFinite(targetRange)
            ? 0 : Math.Clamp(offset / sourceRange, 0, 1) * targetRange;

    private void JumpTo(int row)
    {
        if (row < 0 || row >= _before.Rows.Count)
            return;
        _lastJump = row;
        Editor.ScrollToLine(row + 1);
        if (_layout != LayoutMode.Unified)
            _secondEditor?.ScrollToLine(row + 1);
        UpdateButtons();
    }

    private async void OnPrevious(object sender, RoutedEventArgs e) => await NavigateChangeAsync(forward: false);
    private async void OnNext(object sender, RoutedEventArgs e) => await NavigateChangeAsync(forward: true);

    private async Task NavigateChangeAsync(bool forward)
    {
        if (_active is not { Page: { } page } session || _reading)
            return;
        var origin = _lastJump ?? (forward ? -1 : _before.Rows.Count);
        var next = forward ? _changeRows.FirstOrDefault(row => row > origin, -1)
            : _changeRows.LastOrDefault(row => row < origin, -1);
        if (next >= 0)
        {
            JumpTo(next);
            return;
        }
        if (forward ? !page.HasNext || session.NoLaterChange : page.Number == 0 || session.NoEarlierChange)
            return;
        await ReadPageAsync(session, page.Number + (forward ? 1 : -1), seekDirection: forward ? 1 : -1);
    }

    private void OnCancel(object sender, RoutedEventArgs e)
    {
        if (_export != null)
            _ = _export.CancelAsync();
        else
            Reset("Diff cancelled. Select a file to try again.");
    }

    private async void OnExport(object sender, RoutedEventArgs e)
    {
        if (_active is not { } session || _export != null)
            return;

        var picker = new SaveFileDialog
        {
            Title = "Save patch and open in a text viewer",
            FileName = Path.GetFileName(session.Request.Path) + ".patch",
            Filter = "Git patch (*.patch)|*.patch",
            AddExtension = true
        };
        if (picker.ShowDialog(Window.GetWindow(this)) != true)
            return;

        var read = new CancellationTokenSource();
        _export = read;
        PatchStatus.Text = "Saving full patch…";
        UpdateButtons();
        var temporary = $"{picker.FileName}.{Guid.NewGuid():N}.tmp";
        try
        {
            await using (var output = new FileStream(temporary, FileMode.CreateNew, FileAccess.Write, FileShare.None,
                             64 * 1024, FileOptions.Asynchronous))
                await session.Git.ExportDiffAsync(session.Request, output, read.Token);

            File.Move(temporary, picker.FileName, overwrite: true);
            var program = new ProcessStartInfo { FileName = "notepad.exe", UseShellExecute = true };
            program.ArgumentList.Add(picker.FileName);
            Process.Start(program)?.Dispose();
            if (ReferenceEquals(_active, session))
                PatchStatus.Text = $"Saved {Path.GetFileName(picker.FileName)}";
        }
        catch (OperationCanceledException)
        {
            if (ReferenceEquals(_active, session))
                PatchStatus.Text = "Export cancelled";
        }
        catch (Exception ex) when (MainWindow.IsWorkflowError(ex) || ex is System.ComponentModel.Win32Exception)
        {
            if (ReferenceEquals(_active, session))
            {
                PatchStatus.Text = ex.Message.Split('\n')[0];
                PatchStatus.ToolTip = ex.Message;
            }
        }
        finally
        {
            if (ReferenceEquals(_export, read))
                _export = null;
            read.Dispose();
            try { File.Delete(temporary); }
            catch (IOException) { }
            catch (UnauthorizedAccessException) { }
            UpdateButtons();
        }
    }

    private void UpdateButtons()
    {
        FileLocationActions.Visibility = _active is { Request.Kind: not DiffKind.Commit } ? Visibility.Visible : Visibility.Collapsed;
        PreviousPatch.IsEnabled = !_reading && (_changeRows.Any(row => row < (_lastJump ?? 0)) ||
            _active is { NoEarlierChange: false, Page.Number: > 0 });
        NextPatch.IsEnabled = !_reading && (_changeRows.Any(row => row > (_lastJump ?? -1)) ||
            _active is { NoLaterChange: false, Page.HasNext: true });
        ExportPatch.IsEnabled = _active != null && _export == null && !_reading;
        IgnoreSpaces.IsEnabled = FullContext.IsEnabled = _active != null && _export == null;
        CancelPatchButton.Visibility = PatchProgress.Visibility = _reading || _export != null ? Visibility.Visible : Visibility.Collapsed;
    }

    private void OnOpenFileLocation(object sender, RoutedEventArgs e)
    {
        if (_active is { Request.Kind: not DiffKind.Commit } session && Window.GetWindow(this) is MainWindow owner)
            owner.OpenPatchLocation(session.Request, ReferenceEquals(sender, OpenFileCommandPrompt));
    }
}
