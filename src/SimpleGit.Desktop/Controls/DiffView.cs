using System.Globalization;
using System.Text;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Input.Platform;
using Avalonia.Media;
using Avalonia.Media.Immutable;
using Avalonia.Media.TextFormatting;
using Avalonia.Utilities;
using SimpleGit.Core;
using SimpleGit.Workspace.Comparison;
using SimpleGit.Workspace.Syntax;

namespace SimpleGit.Desktop.Controls;

/// <summary>
/// Custom-drawn, virtualized comparison over one <see cref="ComparisonDocument"/> (no pages). Only rows inside the
/// viewport are drawn. Text is shaped in 256-character chunks that are cached per row, so sideways scrolling across
/// very long lines shapes only the chunk that comes into view. Split and stacked panes share one vertical and one
/// horizontal offset, so they always scroll together. Plain text is drawn at once; syntax colors are requested for the
/// visible range plus lookahead and redrawn when they land. Text can be selected (drag, Shift+click, Shift+arrows,
/// Ctrl+A) within one pane and copied (Ctrl+C).
/// </summary>
public sealed class DiffView : Control
{
    public static readonly StyledProperty<ComparisonDocument?> DocumentProperty =
        AvaloniaProperty.Register<DiffView, ComparisonDocument?>(nameof(Document));
    public static readonly StyledProperty<ComparisonLayout> LayoutModeProperty =
        AvaloniaProperty.Register<DiffView, ComparisonLayout>(nameof(LayoutMode), ComparisonLayout.Split);
    public static readonly StyledProperty<string?> MessageProperty =
        AvaloniaProperty.Register<DiffView, string?>(nameof(Message));

    private const double LineHeight = CodeFont.LineHeight;
    private const double MarkerWidth = 16;
    private const double CodePadding = 8;
    private const double VBarWidth = 12;
    private const double HBarHeight = 10;
    private const double RulerWidth = 4;
    private const double RulerOpacity = 0.5;
    /// <summary>Characters per shaped chunk.</summary>
    internal const int Chunk = 256;

    private readonly CodeFont _font = CodeFont.Shared;
    private readonly ChunkCache _chunks = new(2400);
    private readonly Dictionary<DiffRow, double[]> _complexWidths = new(ReferenceEqualityComparer.Instance);
    private readonly Dictionary<int, GlyphRun> _numbers = new();
    private readonly Dictionary<DiffRow, bool> _simple = new(ReferenceEqualityComparer.Instance);
    private Palette _palette;
    private double _offsetY;
    private double _offsetX;
    private int _rowCount;
    private double _extentColumns;
    private (ComparisonDocument? Document, int First, int Last, int Version) _lastSyntaxRequest;
    private (double Track, int Rows, ComparisonDocument? Document, ComparisonLayout Layout)? _rulerKey;
    private (double Y, double Height, IBrush Brush)[] _ruler = [];
    private enum Drag { None, Vertical, Horizontal, Select }
    private Drag _drag;
    private double _dragOrigin;
    private double _dragOffset;
    private bool _hoverV;
    private bool _hoverH;
    /// <summary>
    /// True inside <see cref="Render"/>. Rule: nothing reachable from the render pass raises an event synchronously or
    /// changes a property of any visual (Avalonia throws "Visual was invalidated during the render pass"); signals that
    /// originate there are posted. The raisers assert it in Debug builds.
    /// </summary>
    private bool _rendering;

    /// <summary>Inside the render pass (the self-check asserts that no event arrives while this is true).</summary>
    internal bool IsInRenderPass => _rendering;
    private bool _signaledFirst;
    private bool _signaledComplete;
    private GlyphRun? _plusRun;
    private GlyphRun? _minusRun;
    private readonly Dictionary<int, FormattedText> _bandsByCount = new();
    private readonly Dictionary<string, FormattedText> _bandsByText = new(StringComparer.Ordinal);
    private readonly Dictionary<string, FormattedText> _tags = new(StringComparer.Ordinal);
    private (int Block, double Offset)? _jump;
    private Restore? _restore;
    private Selection? _selection;
    private bool _keyboardFocus;

    /// <summary>The removed-line marker: a true minus sign, not a hyphen.</summary>
    internal const string MinusSign = "−";

    public DiffView()
    {
        Focusable = true;
        ClipToBounds = true;
        _palette = default;
    }

    public ComparisonDocument? Document { get => GetValue(DocumentProperty); set => SetValue(DocumentProperty, value); }
    public ComparisonLayout LayoutMode { get => GetValue(LayoutModeProperty); set => SetValue(LayoutModeProperty, value); }
    public string? Message { get => GetValue(MessageProperty); set => SetValue(MessageProperty, value); }

    public double VerticalOffset => _offsetY;
    public double HorizontalOffset => _offsetX;
    public double ExtentHeight => _rowCount * LineHeight;
    public double MaxVerticalOffset => MaxOffsetY;
    public double MaxHorizontalOffset => MaxOffsetX;

    /// <summary>
    /// What a render pass drew: the document and the composition batch requested during that pass (the batch that
    /// carries the drawn rows), so a frame probe can wait for exactly that frame although the event itself is raised
    /// after the pass (<see cref="Render"/> never raises events: see <see cref="_rendering"/>).
    /// </summary>
    public sealed record RenderedRows(ComparisonDocument Document, Avalonia.Rendering.Composition.Transport.CompositionBatch? Batch);

    /// <summary>Raised (posted, after the pass) when a render pass drew rows of a document for the first time.</summary>
    public event Action<RenderedRows>? FirstRowsRendered;
    /// <summary>Raised (posted, after the pass) after the first render pass of a completed document.</summary>
    public event Action<RenderedRows>? CompleteRendered;
    /// <summary>Raised when the scroll offset changes (for the change position readout).</summary>
    public event Action? ViewportChanged;
    /// <summary>Raised when the text selection changes (copy commands re-evaluate).</summary>
    public event Action? SelectionChanged;

    /// <summary>Called when rows or tokens of the current document arrive.</summary>
    public void Refresh()
    {
        UpdateRowCount();
        TryRestore();
        InvalidateVisual();
    }

    protected override void OnPropertyChanged(AvaloniaPropertyChangedEventArgs change)
    {
        base.OnPropertyChanged(change);
        if (change.Property == DocumentProperty)
        {
            var previous = change.OldValue as ComparisonDocument;
            var next = change.NewValue as ComparisonDocument;
            // A restore still waiting for its line carries over to the next read of the same file (F5 pressed again).
            _restore = previous != null && next != null && SameFile(previous.Request, next.Request)
                ? _restore is { } pending ? pending with { Scanned = 0 } : Capture(previous)
                : null;
            if (_restore == null)
            {
                _offsetY = _offsetX = 0;
                ClearSelection();
            }
            _jump = null;
            _signaledFirst = _signaledComplete = false;
            _chunks.Clear();
            _complexWidths.Clear();
            _simple.Clear();
            _rulerKey = null;
            UpdateRowCount();
            TryRestore();
            InvalidateVisual();
            RaiseViewportChanged();
        }
        else if (change.Property == LayoutModeProperty)
        {
            // Keep the same source line at the top when switching between unified and split.
            var anchor = TopSource((ComparisonLayout)change.OldValue!);
            ClearSelection();
            _jump = null;
            UpdateRowCount();
            if (anchor >= 0 && Document is { } document)
            {
                var rows = RowsFor(document, LayoutMode);
                for (var index = 0; index < rows.Count; index++)
                    if (rows[index].SourceIndex >= anchor)
                    {
                        _offsetY = Math.Max(0, (index - 1) * LineHeight);
                        break;
                    }
            }
            ClampOffsets();
            _rulerKey = null;
            InvalidateVisual();
            RaiseViewportChanged();
        }
        else if (change.Property == MessageProperty)
            InvalidateVisual();
    }

    private int TopSource(ComparisonLayout layout)
    {
        if (Document is not { } document)
            return -1;
        var rows = RowsFor(document, layout);
        for (var index = (int)(_offsetY / LineHeight) + 1; index < rows.Count; index++)
            if (rows[index].SourceIndex >= 0)
                return rows[index].SourceIndex;
        return -1;
    }

    protected override void OnAttachedToVisualTree(VisualTreeAttachmentEventArgs e)
    {
        base.OnAttachedToVisualTree(e);
        ActualThemeVariantChanged += OnThemeChanged;
        _palette = Palette.Resolve(this);
        ClearTextCaches();
    }

    protected override void OnDetachedFromVisualTree(VisualTreeAttachmentEventArgs e)
    {
        ActualThemeVariantChanged -= OnThemeChanged;
        base.OnDetachedFromVisualTree(e);
    }

    private void OnThemeChanged(object? sender, EventArgs e)
    {
        _palette = Palette.Resolve(this);
        _rulerKey = null;
        _chunks.Clear();
        ClearTextCaches();
        InvalidateVisual();
    }

    private void ClearTextCaches()
    {
        _bandsByCount.Clear();
        _bandsByText.Clear();
        _tags.Clear();
    }

    private static IReadOnlyList<DiffRow> RowsFor(ComparisonDocument document, ComparisonLayout layout) =>
        layout == ComparisonLayout.Unified ? document.Unified : document.Before;

    private void UpdateRowCount()
    {
        var document = Document;
        _rowCount = document == null ? 0 : LayoutMode == ComparisonLayout.Unified ? document.Unified.Count : document.Before.Count;
        _extentColumns = document?.MaxColumns ?? 0;
        ClampOffsetsKeepingRestore();
    }

    // ----- viewport preservation (refresh of the same file) -----

    private sealed record Restore(int OldLine, int NewLine, int RowsBelowTop, double Fraction, double OffsetX,
        (int Pane, int OldLine, int NewLine, int Column)? SelectionAnchor, (int OldLine, int NewLine, int Column)? SelectionCaret)
    {
        public int Scanned;
    }

    private static bool SameFile(DiffRequest a, DiffRequest b) =>
        a.Kind == b.Kind && a.Path == b.Path && a.Directory == b.Directory && a.Commit == b.Commit && a.Parent == b.Parent;

    private Restore? Capture(ComparisonDocument previous)
    {
        var rows = RowsFor(previous, LayoutMode);
        var top = (int)(_offsetY / LineHeight);
        for (var index = top; index < Math.Min(rows.Count, top + 200); index++)
        {
            var row = rows[index];
            if (row.OldLine <= 0 && row.NewLine <= 0)
                continue;
            (int, int, int, int)? anchor = null;
            (int, int, int)? caret = null;
            if (_selection is { } selection)
            {
                var paneRows = PaneRows(previous, selection.Pane);
                if (selection.AnchorRow < paneRows.Count && selection.CaretRow < paneRows.Count)
                {
                    var a = paneRows[selection.AnchorRow];
                    var c = paneRows[selection.CaretRow];
                    anchor = (selection.Pane, a.OldLine, a.NewLine, selection.AnchorColumn);
                    caret = (c.OldLine, c.NewLine, selection.CaretColumn);
                }
            }
            return new Restore(row.OldLine, row.NewLine, index - top, _offsetY - top * LineHeight, _offsetX, anchor, caret);
        }
        return null;
    }

    /// <summary>Scrolls a refreshed comparison of the same file back to the line that was at the top (by line numbers).</summary>
    private void TryRestore()
    {
        if (_restore is not { } restore || Document is not { } document)
            return;
        var rows = RowsFor(document, LayoutMode);
        for (var index = restore.Scanned; index < rows.Count; index++)
        {
            var row = rows[index];
            var reached = restore.NewLine > 0 ? row.NewLine >= restore.NewLine : row.OldLine >= restore.OldLine;
            if (row.NewLine <= 0 && row.OldLine <= 0 || !reached)
                continue;
            var target = Math.Max(0, (index - restore.RowsBelowTop) * LineHeight + restore.Fraction);
            if (target > MaxOffsetY && document.Status == ComparisonStatus.Loading)
            {
                // The line has arrived but not yet the rows below it that let the view scroll that far (the first rows
                // are shown after 30 ms however few there are, so on a slow machine this happens): wait for more rows
                // instead of settling at the clamped offset, the top.
                restore.Scanned = index;
                return;
            }
            _restore = null;
            _offsetY = target;
            _offsetX = restore.OffsetX;
            ClampOffsets();
            RestoreSelection(document, restore);
            RaiseViewportChanged();
            return;
        }
        restore.Scanned = rows.Count;
        if (document.Status != ComparisonStatus.Loading)
        {
            // The line is gone: keep the offset (clamped) rather than jumping to the top.
            _restore = null;
            ClampOffsets();
            ClearSelection();
        }
    }

    private void RestoreSelection(ComparisonDocument document, Restore restore)
    {
        if (restore is not { SelectionAnchor: { } anchor, SelectionCaret: { } caret })
        {
            ClearSelection();
            return;
        }
        var rows = PaneRows(document, anchor.Pane);
        int Find(int oldLine, int newLine)
        {
            for (var index = 0; index < rows.Count; index++)
                if (rows[index].OldLine == oldLine && rows[index].NewLine == newLine)
                    return index;
            return -1;
        }
        var a = Find(anchor.OldLine, anchor.NewLine);
        var c = Find(caret.OldLine, caret.NewLine);
        _selection = a >= 0 && c >= 0 ? new Selection(anchor.Pane, a, anchor.Column, c, caret.Column) : null;
        RaiseSelectionChanged();
    }

    // ----- geometry -----

    private readonly record struct Pane(Rect Bounds, IReadOnlyList<DiffRow> Rows, bool Unified, bool Before, double NumberWidth, int Index);

    private Rect ContentBounds
    {
        get
        {
            var bounds = new Rect(Bounds.Size);
            var hBar = NeedsHorizontalBar(bounds.Width) ? HBarHeight : 0;
            return new Rect(0, 0, Math.Max(0, bounds.Width - VBarWidth), Math.Max(0, bounds.Height - hBar));
        }
    }

    private double NumberColumnWidth(ComparisonDocument document)
    {
        var digits = Math.Max(3, document.MaxLineNumber.ToString(CultureInfo.InvariantCulture).Length);
        return Math.Ceiling(digits * _font.CharWidth + 16);
    }

    private double GutterWidth(ComparisonDocument document, bool unified) =>
        NumberColumnWidth(document) * (unified ? 2 : 1) + MarkerWidth;

    private Pane[] Panes(ComparisonDocument document, Rect content)
    {
        var numbers = NumberColumnWidth(document);
        switch (LayoutMode)
        {
            case ComparisonLayout.Unified:
                return [new Pane(content, document.Unified, true, false, numbers, 0)];
            case ComparisonLayout.Stacked:
            {
                var half = Math.Floor(content.Height / 2);
                return
                [
                    new Pane(new Rect(content.X, content.Y, content.Width, half), document.Before, false, true, numbers, 0),
                    new Pane(new Rect(content.X, content.Y + half + 1, content.Width, content.Height - half - 1), document.After, false, false, numbers, 1)
                ];
            }
            default:
            {
                var half = Math.Floor(content.Width / 2);
                return
                [
                    new Pane(new Rect(content.X, content.Y, half, content.Height), document.Before, false, true, numbers, 0),
                    new Pane(new Rect(content.X + half + 1, content.Y, content.Width - half - 1, content.Height), document.After, false, false, numbers, 1)
                ];
            }
        }
    }

    private static IReadOnlyList<DiffRow> PaneRows(ComparisonDocument document, int pane, ComparisonLayout layout) =>
        layout == ComparisonLayout.Unified ? document.Unified : pane == 0 ? document.Before : document.After;

    private IReadOnlyList<DiffRow> PaneRows(ComparisonDocument document, int pane) => PaneRows(document, pane, LayoutMode);

    private double PaneHeight(Rect content) => LayoutMode == ComparisonLayout.Stacked ? Math.Floor(content.Height / 2) : content.Height;

    private double CodeViewportWidth(Rect content)
    {
        if (Document is not { } document)
            return content.Width;
        var paneWidth = LayoutMode == ComparisonLayout.Split ? Math.Floor(content.Width / 2) : content.Width;
        return Math.Max(0, paneWidth - GutterWidth(document, LayoutMode == ComparisonLayout.Unified) - CodePadding);
    }

    private double ExtentWidth => Document != null ? _extentColumns * _font.CharWidth + 2 * CodePadding : 0;

    private bool NeedsHorizontalBar(double width)
    {
        if (Document is not { } document)
            return false;
        var paneWidth = LayoutMode == ComparisonLayout.Split ? Math.Floor((width - VBarWidth) / 2) : width - VBarWidth;
        return ExtentWidth > paneWidth - GutterWidth(document, LayoutMode == ComparisonLayout.Unified) - CodePadding;
    }

    private double MaxOffsetY => Math.Max(0, _rowCount * LineHeight - PaneHeight(ContentBounds));
    private double MaxOffsetX => Math.Max(0, ExtentWidth - CodeViewportWidth(ContentBounds));

    /// <summary>
    /// Clamps the offsets, except the vertical one while a refreshed comparison waits for its old top line and the rows
    /// below it (<see cref="TryRestore"/>): the view keeps its place, blank below the rows read so far, rather than
    /// showing the top of the file first.
    /// </summary>
    private void ClampOffsetsKeepingRestore()
    {
        if (_restore == null)
            ClampOffsets();
        else
            _offsetX = Math.Clamp(_offsetX, 0, MaxOffsetX);
    }

    private void ClampOffsets()
    {
        _offsetY = Math.Clamp(_offsetY, 0, MaxOffsetY);
        _offsetX = Math.Clamp(_offsetX, 0, MaxOffsetX);
    }

    public void ScrollTo(double y, double? x = null)
    {
        var oldY = _offsetY;
        var oldX = _offsetX;
        _offsetY = Math.Round(y);
        if (x is { } horizontal)
            _offsetX = Math.Round(horizontal);
        ClampOffsets();
        if (oldY != _offsetY || oldX != _offsetX)
        {
            _restore = null;
            InvalidateVisual();
            RaiseViewportChanged();
        }
    }

    // ----- rendering -----

    private void RaiseViewportChanged()
    {
        System.Diagnostics.Debug.Assert(!_rendering, "ViewportChanged raised during the render pass");
        ViewportChanged?.Invoke();
    }

    private void RaiseSelectionChanged()
    {
        System.Diagnostics.Debug.Assert(!_rendering, "SelectionChanged raised during the render pass");
        SelectionChanged?.Invoke();
    }

    /// <summary>
    /// A signal from the render pass: the composition batch is requested now (inside the pass, so it is the batch that
    /// carries what was just drawn, as the bench's probe did when the event was synchronous); the event runs after the pass.
    /// </summary>
    private void PostRendered(ComparisonDocument document, bool complete)
    {
        var batch = Avalonia.Rendering.Composition.ElementComposition.GetElementVisual(this)?.Compositor.RequestCompositionBatchCommitAsync();
        var signal = new RenderedRows(document, batch);
        Avalonia.Threading.Dispatcher.UIThread.Post(() =>
        {
            System.Diagnostics.Debug.Assert(!_rendering);
            (complete ? CompleteRendered : FirstRowsRendered)?.Invoke(signal);
        });
    }

    public override void Render(DrawingContext context)
    {
        var started = System.Diagnostics.Stopwatch.GetTimestamp();
        var offsets = (_offsetY, _offsetX);
        _rendering = true;
        try { RenderCore(context); }
        finally
        {
            _rendering = false;
            // Offsets clamped during the pass (rows or size changed): the readout follows after the pass.
            if (offsets != (_offsetY, _offsetX))
                Avalonia.Threading.Dispatcher.UIThread.Post(RaiseViewportChanged);
            var ms = System.Diagnostics.Stopwatch.GetElapsedTime(started).TotalMilliseconds;
            if (ms > 16 && SimpleGit.Workspace.Diagnostics.PerfTrace.Enabled)
                SimpleGit.Workspace.Diagnostics.PerfTrace.Write("slow-render", w =>
                {
                    w.WriteNumber("ms", Math.Round(ms, 1));
                    w.WriteNumber("offsetY", _offsetY);
                    w.WriteNumber("offsetX", _offsetX);
                    w.WriteNumber("cache", _chunks.Count);
                });
        }
    }

    private void RenderCore(DrawingContext context)
    {
        var bounds = new Rect(Bounds.Size);
        if (_palette.Surface == null)
            _palette = Palette.Resolve(this);
        context.FillRectangle(_palette.Surface!, bounds);
        var document = Document;
        if (document == null || document.Before.Count == 0 && document.Unified.Count == 0)
        {
            DrawMessage(context, bounds, Message ?? "");
            return;
        }

        UpdateRowCount();
        if (!_signaledFirst)
            SimpleGit.Workspace.Diagnostics.PerfTrace.Phase("diff-render-start");
        var content = ContentBounds;
        var panes = Panes(document, content);
        var minSource = int.MaxValue;
        var maxSource = -1;
        var drew = false;
        foreach (var pane in panes)
            drew |= DrawPane(context, document, pane, ref minSource, ref maxSource);

        // Pane separator.
        if (panes.Length == 2)
        {
            var second = panes[1].Bounds;
            var line = LayoutMode == ComparisonLayout.Split
                ? new Rect(second.X - 1, content.Y, 1, content.Height)
                : new Rect(content.X, second.Y - 1, content.Width, 1);
            context.FillRectangle(_palette.Line!, line);
        }

        DrawVerticalBar(context, document, bounds, content);
        if (NeedsHorizontalBar(bounds.Width))
            DrawHorizontalBar(context, bounds, content);
        if (_keyboardFocus && IsFocused)
            context.DrawRectangle(null, _palette.FocusPen, new Rect(bounds.Size).Deflate(1));

        if (maxSource >= 0)
            RequestSyntax(document, minSource, maxSource);

        if (drew && !_signaledFirst)
        {
            SimpleGit.Workspace.Diagnostics.PerfTrace.Phase("diff-render-end");
            _signaledFirst = true;
            PostRendered(document, complete: false);
        }
        if (drew && document.IsComplete && !_signaledComplete)
        {
            _signaledComplete = true;
            PostRendered(document, complete: true);
        }
    }

    private bool DrawPane(DrawingContext context, ComparisonDocument document, Pane pane, ref int minSource, ref int maxSource)
    {
        var rows = pane.Rows;
        var count = rows.Count;
        if (count == 0 || pane.Bounds.Width <= 0 || pane.Bounds.Height <= 0)
            return false;
        using var clip = context.PushClip(pane.Bounds);
        var first = (int)Math.Floor(_offsetY / LineHeight);
        var visible = (int)Math.Ceiling(pane.Bounds.Height / LineHeight) + 1;
        var last = Math.Min(count - 1, first + visible);
        var gutter = pane.NumberWidth * (pane.Unified ? 2 : 1) + MarkerWidth;
        var codeLeft = pane.Bounds.X + gutter;
        var codeRect = new Rect(codeLeft, pane.Bounds.Y, Math.Max(0, pane.Bounds.Width - gutter), pane.Bounds.Height);
        var selection = _selection is { } selected && selected.Pane == pane.Index ? selected.Normalized : default(Selection?);

        // Gutter background.
        context.FillRectangle(_palette.Gutter!, new Rect(pane.Bounds.X, pane.Bounds.Y, gutter, pane.Bounds.Height));

        var fillerStart = -1;
        for (var index = first; index <= last + 1; index++)
        {
            var row = index <= last ? rows[index] : null;
            var top = pane.Bounds.Y + index * LineHeight - _offsetY;
            if (row is { IsFiller: true })
            {
                if (fillerStart < 0)
                    fillerStart = index;
                continue;
            }
            if (fillerStart >= 0)
            {
                DrawFiller(context, pane.Bounds, fillerStart, index - 1);
                fillerStart = -1;
            }
            if (row == null)
                break;

            var rowRect = new Rect(pane.Bounds.X, top, pane.Bounds.Width, LineHeight);
            if (row.IsNote)
            {
                // Collapsed context: a band across gutter and code with a centered count, not code text.
                context.FillRectangle(_palette.HunkBg!, rowRect);
                var band = Band(row);
                context.DrawText(band, new Point(Math.Round(pane.Bounds.X + (pane.Bounds.Width - band.Width) / 2),
                    Math.Round(top + (LineHeight - band.Height) / 2)));
                continue;
            }

            var (background, gutterTint, mark, inline) = row.Kind switch
            {
                PatchLineKind.Added => (_palette.AddedBg, _palette.AddedGutter, _palette.AddedMark, _palette.AddedInline),
                PatchLineKind.Removed => (_palette.RemovedBg, _palette.RemovedGutter, _palette.RemovedMark, _palette.RemovedInline),
                _ => (null, null, null, null)
            };
            if (background != null)
            {
                context.FillRectangle(background, new Rect(codeLeft, top, codeRect.Width, LineHeight));
                context.FillRectangle(gutterTint!, new Rect(pane.Bounds.X, top, gutter, LineHeight));
            }

            // Line numbers and marker.
            if (pane.Unified)
            {
                DrawNumber(context, row.OldLine, pane.Bounds.X + pane.NumberWidth - 8, top);
                DrawNumber(context, row.NewLine, pane.Bounds.X + 2 * pane.NumberWidth - 8, top);
            }
            else
                DrawNumber(context, pane.Before ? row.OldLine : row.NewLine, pane.Bounds.X + pane.NumberWidth - 8, top);
            if (mark != null && Marker(row.Kind == PatchLineKind.Added) is { } marker)
                using (context.PushTransform(Matrix.CreateTranslation(
                           pane.Bounds.X + gutter - MarkerWidth + (MarkerWidth - _font.CharWidth) / 2, top)))
                    context.DrawGlyphRun(mark, marker);

            if (row.SourceIndex >= 0)
            {
                minSource = Math.Min(minSource, row.SourceIndex);
                maxSource = Math.Max(maxSource, row.SourceIndex);
            }

            using (context.PushClip(codeRect))
            {
                var x = codeLeft + CodePadding - _offsetX;
                if (selection is { } range && index >= range.AnchorRow && index <= range.CaretRow)
                    DrawSelection(context, row, range, index, x, top, codeRect);
                DrawCode(context, document, row, x, top, codeRect, inline);
            }
        }
        if (fillerStart >= 0)
            DrawFiller(context, pane.Bounds, fillerStart, last);

        // The change reached with Previous/Next: an accent bar along its rows at the gutter edge.
        if (_jump is { } jump && Math.Abs(jump.Offset - _offsetY) < 0.5 && Blocks is { } blocks && jump.Block <= blocks.Count)
        {
            var start = blocks[jump.Block - 1];
            var end = start;
            while (end + 1 < count && (rows[end + 1].IsChange || rows[end + 1].IsFiller))
                end++;
            var barTop = pane.Bounds.Y + start * LineHeight - _offsetY;
            context.FillRectangle(_palette.Accent!, new Rect(pane.Bounds.X, barTop, 3, (end - start + 1) * LineHeight));
        }

        // Look ahead one screen below and half a screen above for syntax.
        var ahead = Math.Min(count - 1, last + visible);
        for (var index = Math.Max(0, first - visible / 2); index <= ahead; index++)
        {
            var source = rows[index].SourceIndex;
            if (source < 0)
                continue;
            minSource = Math.Min(minSource, source);
            maxSource = Math.Max(maxSource, source);
        }
        return true;
    }

    private void DrawFiller(DrawingContext context, Rect pane, int firstRow, int lastRow)
    {
        var top = pane.Y + firstRow * LineHeight - _offsetY;
        var height = (lastRow - firstRow + 1) * LineHeight;
        var rect = new Rect(pane.X, top, pane.Width, height).Intersect(pane);
        if (rect.Width <= 0 || rect.Height <= 0)
            return;
        context.FillRectangle(_palette.FillerBg!, rect);
        using var clip = context.PushClip(rect);
        // 45-degree hatch anchored to content coordinates so it scrolls with the rows.
        const double spacing = 8;
        var contentTop = firstRow * LineHeight;
        var startK = Math.Floor((rect.X + contentTop) / spacing) * spacing;
        var endK = rect.Right + contentTop + height;
        for (var k = startK; k <= endK; k += spacing)
        {
            var x0 = k - contentTop;
            context.DrawLine(_palette.HatchPen!, new Point(x0, top), new Point(x0 - height, top + height));
        }
    }

    private void DrawCode(DrawingContext context, ComparisonDocument document, DiffRow row, double x, double top, Rect codeRect,
        IBrush? inlineBrush)
    {
        var text = row.Text;
        if (text.Length > 0)
        {
            var tokens = document.Tokens.Get(row.SourceIndex);
            if (IsSimple(row))
                DrawSimple(context, row, tokens, x, top, codeRect, inlineBrush);
            else
                DrawComplex(context, row, tokens, x, top, codeRect, inlineBrush);
        }
        if (row.InvisibleChange is { } note)
        {
            // What the text does not show: the line ending or tabs versus spaces when the shown text is identical on both
            // sides, or "No newline at end of file" on a changed last line without a terminator.
            if (!_tags.TryGetValue(note, out var tag))
                _tags[note] = tag = TagText(note);
            var end = x + ColumnX(row, text.Length) + 6;
            var rect = new Rect(end - 3, top + 3, tag.Width + 6, LineHeight - 6);
            if (inlineBrush != null)
                context.FillRectangle(inlineBrush, rect);
            context.DrawText(tag, new Point(end, Math.Round(top + (LineHeight - tag.Height) / 2)));
        }
    }

    private FormattedText TagText(string text) =>
        new(text, CultureInfo.InvariantCulture, FlowDirection.LeftToRight, _palette.UiTypeface, 10, _palette.HunkText);

    /// <summary>Monospace rows: glyph runs per 256-character chunk; only chunks that intersect the viewport are built.</summary>
    private void DrawSimple(DrawingContext context, DiffRow row, SyntaxSpan[]? tokens, double x, double top, Rect codeRect,
        IBrush? inlineBrush)
    {
        var charWidth = _font.CharWidth;
        if (inlineBrush != null && row.Inline is { Length: > 0 } spans)
            foreach (var span in spans)
            {
                var left = x + span.Start * charWidth;
                var width = span.Length * charWidth;
                if (left + width >= codeRect.X && left <= codeRect.Right)
                    context.FillRectangle(inlineBrush, new Rect(left, top + 2, Math.Max(width, 2), LineHeight - 4));
            }
        var firstChar = Math.Max(0, (int)Math.Floor((codeRect.X - x) / charWidth));
        var lastChar = Math.Min(row.Text.Length - 1, (int)Math.Ceiling((codeRect.Right - x) / charWidth));
        if (lastChar < firstChar)
            return;
        for (var chunk = firstChar / Chunk; chunk <= lastChar / Chunk; chunk++)
        {
            var visual = _chunks.GetSimple(row, chunk, tokens, this);
            foreach (var segment in visual.Segments)
            {
                var left = x + segment.Start * charWidth;
                if (left > codeRect.Right || left + segment.Length * charWidth < codeRect.X)
                    continue;
                using (context.PushTransform(Matrix.CreateTranslation(left, top)))
                    context.DrawGlyphRun(_palette.Code(segment.Class), segment.Run);
            }
        }
    }

    /// <summary>
    /// Rows the direct glyph path can't draw (wide or combining characters, surrogates, characters the code font lacks):
    /// shaped with the text layout in 256-character chunks laid end to end, with each chunk's measured width cached, so a
    /// 10,000-character line is drawn completely and only the visible chunks are kept shaped.
    /// </summary>
    private void DrawComplex(DrawingContext context, DiffRow row, SyntaxSpan[]? tokens, double x, double top, Rect codeRect,
        IBrush? inlineBrush)
    {
        var widths = ComplexWidths(row, upToX: codeRect.Right - x, tokens);
        var left = x;
        for (var chunk = 0; chunk < widths.Length; chunk++)
        {
            var width = widths[chunk];
            if (double.IsNaN(width))
                break;
            if (left > codeRect.Right)
                break;
            if (left + width >= codeRect.X)
            {
                var layout = _chunks.GetComplex(row, chunk, tokens, this);
                var start = chunk * Chunk;
                if (inlineBrush != null && row.Inline is { Length: > 0 } spans)
                    foreach (var span in spans)
                    {
                        var from = Math.Max(span.Start, start);
                        var to = Math.Min(span.Start + span.Length, start + layout.Length);
                        if (to <= from)
                            continue;
                        foreach (var rect in layout.Layout.HitTestTextRange(from - start, to - from))
                            context.FillRectangle(inlineBrush, new Rect(left + rect.X, top + 2, Math.Max(rect.Width, 2), LineHeight - 4));
                    }
                layout.Layout.Draw(context, new Point(left, top + (LineHeight - layout.Layout.Height) / 2));
            }
            left += width;
        }
    }

    /// <summary>Measured chunk widths of a complex row (NaN for chunks not measured yet), measuring up to <paramref name="upToX"/>.</summary>
    private double[] ComplexWidths(DiffRow row, double upToX, SyntaxSpan[]? tokens)
    {
        var chunks = (row.Text.Length + Chunk - 1) / Chunk;
        if (!_complexWidths.TryGetValue(row, out var widths))
        {
            if (_complexWidths.Count > 4096)
                _complexWidths.Clear();
            widths = new double[chunks];
            Array.Fill(widths, double.NaN);
            _complexWidths[row] = widths;
        }
        var position = 0.0;
        for (var chunk = 0; chunk < chunks && position <= upToX; chunk++)
        {
            if (double.IsNaN(widths[chunk]))
                widths[chunk] = _chunks.GetComplex(row, chunk, tokens, this).Layout.WidthIncludingTrailingWhitespace;
            position += widths[chunk];
        }
        return widths;
    }

    /// <summary>X of a character position within the row's code (0 = start of the text).</summary>
    private double ColumnX(DiffRow row, int column)
    {
        if (IsSimple(row))
            return column * _font.CharWidth;
        if (!_complexWidths.TryGetValue(row, out var widths))
            return row.Columns * _font.CharWidth * column / Math.Max(1, row.Text.Length);
        var x = 0.0;
        var chunk = column / Chunk;
        for (var index = 0; index < Math.Min(chunk, widths.Length); index++)
        {
            if (double.IsNaN(widths[index]))
                return x + (column - index * Chunk) * _font.CharWidth;
            x += widths[index];
        }
        if (chunk >= widths.Length || double.IsNaN(widths[chunk]))
            return x;
        var layout = _chunks.GetComplex(row, chunk, Document?.Tokens.Get(row.SourceIndex), this);
        return x + layout.Layout.HitTestTextPosition(column - chunk * Chunk).X;
    }

    /// <summary>Character position under an x within the row's code.</summary>
    private int ColumnAt(DiffRow row, double x)
    {
        if (x <= 0)
            return 0;
        if (IsSimple(row))
            return Math.Clamp((int)Math.Round(x / _font.CharWidth), 0, row.Text.Length);
        var widths = ComplexWidths(row, x, Document?.Tokens.Get(row.SourceIndex));
        var left = 0.0;
        for (var chunk = 0; chunk < widths.Length; chunk++)
        {
            if (double.IsNaN(widths[chunk]))
                break;
            if (x < left + widths[chunk])
            {
                var layout = _chunks.GetComplex(row, chunk, Document?.Tokens.Get(row.SourceIndex), this);
                var hit = layout.Layout.HitTestPoint(new Point(x - left, LineHeight / 2));
                return Math.Clamp(chunk * Chunk + hit.TextPosition + (hit.IsTrailing ? 1 : 0), 0, row.Text.Length);
            }
            left += widths[chunk];
        }
        return row.Text.Length;
    }

    private bool IsSimple(DiffRow row)
    {
        if (row.IsAscii)
            return true;
        if (!_simple.TryGetValue(row, out var simple))
        {
            if (_simple.Count > 4096)
                _simple.Clear();
            _simple[row] = simple = _font.IsSimple(row.Text);
        }
        return simple;
    }

    private void DrawNumber(DrawingContext context, int number, double right, double top)
    {
        if (number <= 0)
            return;
        if (!_numbers.TryGetValue(number, out var run))
        {
            if (_numbers.Count > 4000)
            {
                foreach (var old in _numbers.Values)
                    old.Dispose();
                _numbers.Clear();
            }
            var text = number.ToString(CultureInfo.InvariantCulture);
            run = _font.CreateRun(text, 0, text.Length)!;
            _numbers[number] = run;
        }
        var width = run.Characters.Length * _font.CharWidth;
        using (context.PushTransform(Matrix.CreateTranslation(right - width, top)))
            context.DrawGlyphRun(_palette.LineNumber!, run);
    }

    /// <summary>The "+" or true minus (U+2212) marker run, shaped once.</summary>
    private GlyphRun? Marker(bool added) => added
        ? _plusRun ??= _font.CreateRun("+", 0, 1)
        : _minusRun ??= _font.CreateRun(MinusSign, 0, 1);

    /// <summary>Centered band text for a collapsed-context row, cached per hidden-line count (or note text).</summary>
    private FormattedText Band(DiffRow row)
    {
        if (row.Kind == PatchLineKind.Hunk)
        {
            var hidden = row.HiddenLines;
            if (!_bandsByCount.TryGetValue(hidden, out var counted))
            {
                if (_bandsByCount.Count > 256)
                    _bandsByCount.Clear();
                var text = hidden > 0
                    ? $"⋯  {hidden.ToString("N0", CultureInfo.CurrentCulture)} unchanged line{(hidden == 1 ? "" : "s")}"
                    : "⋯";
                _bandsByCount[hidden] = counted = BandText(text);
            }
            return counted;
        }
        if (!_bandsByText.TryGetValue(row.Text, out var noted))
        {
            if (_bandsByText.Count > 64)
                _bandsByText.Clear();
            _bandsByText[row.Text] = noted = BandText(row.Text);
        }
        return noted;
    }

    private FormattedText BandText(string text) =>
        new(text, CultureInfo.CurrentUICulture, FlowDirection.LeftToRight, _palette.UiTypeface, 11.5, _palette.HunkText);

    private void DrawMessage(DrawingContext context, Rect bounds, string message)
    {
        if (message.Length == 0)
            return;
        var text = new FormattedText(message, CultureInfo.CurrentUICulture, FlowDirection.LeftToRight,
            new Typeface(FontFamily.Default), 13, _palette.Muted);
        context.DrawText(text, new Point(Math.Round((bounds.Width - text.Width) / 2), Math.Round((bounds.Height - text.Height) / 2)));
    }

    private void RequestSyntax(ComparisonDocument document, int first, int last)
    {
        if (document.Tokens.Supported == false)
            return;
        var version = document.Tokens.Version;
        if (_lastSyntaxRequest.Document == document && _lastSyntaxRequest.First == first && _lastSyntaxRequest.Last == last &&
            _lastSyntaxRequest.Version == version)
            return;
        _lastSyntaxRequest = (document, first, last, version);
        if (AllFinal(document, first, last))
            return;
        SyntaxService.Shared.Request(document, first, last);
    }

    private static bool AllFinal(ComparisonDocument document, int first, int last)
    {
        for (var source = first; source <= last; source++)
        {
            var row = document.Sources[source];
            if (row.Text.Length > 0 && !document.Tokens.IsFinal(source))
                return false;
        }
        return true;
    }

    // ----- selection -----

    /// <summary>A selection in one pane, from an anchor to a caret (row and character position).</summary>
    private readonly record struct Selection(int Pane, int AnchorRow, int AnchorColumn, int CaretRow, int CaretColumn)
    {
        /// <summary>Ordered so Anchor is before Caret.</summary>
        public Selection Normalized => AnchorRow < CaretRow || AnchorRow == CaretRow && AnchorColumn <= CaretColumn
            ? this : new Selection(Pane, CaretRow, CaretColumn, AnchorRow, AnchorColumn);

        public bool IsEmpty => AnchorRow == CaretRow && AnchorColumn == CaretColumn;
    }

    public bool HasSelection => _selection is { IsEmpty: false };

    private void ClearSelection()
    {
        if (_selection == null)
            return;
        _selection = null;
        RaiseSelectionChanged();
    }

    private void DrawSelection(DrawingContext context, DiffRow row, Selection range, int index, double x, double top, Rect codeRect)
    {
        if (row.IsFiller || row.IsNote)
            return;
        var from = index == range.AnchorRow ? range.AnchorColumn : 0;
        var to = index == range.CaretRow ? range.CaretColumn : row.Text.Length;
        var left = x + ColumnX(row, Math.Min(from, row.Text.Length));
        var right = x + ColumnX(row, Math.Min(to, row.Text.Length));
        // A selected line break shows as a little extra width.
        if (index != range.CaretRow)
            right += _font.CharWidth / 2;
        if (right <= left)
            return;
        context.FillRectangle(_palette.Selection!, new Rect(left, top, right - left, LineHeight));
    }

    /// <summary>The selected text (one side): partial first and last lines, filler and collapsed bands skipped.</summary>
    public string SelectedText()
    {
        if (_selection is not { } selection || Document is not { } document || selection.IsEmpty)
            return "";
        var range = selection.Normalized;
        var rows = PaneRows(document, range.Pane);
        var builder = new StringBuilder();
        var firstLine = true;
        for (var index = range.AnchorRow; index <= Math.Min(range.CaretRow, rows.Count - 1); index++)
        {
            var row = rows[index];
            if (row.IsFiller || row.IsNote)
                continue;
            var from = index == range.AnchorRow ? Math.Min(range.AnchorColumn, row.Text.Length) : 0;
            var to = index == range.CaretRow ? Math.Min(range.CaretColumn, row.Text.Length) : row.Text.Length;
            if (!firstLine)
                builder.Append(Environment.NewLine);
            firstLine = false;
            builder.Append(row.Text, from, Math.Max(0, to - from));
        }
        return builder.ToString();
    }

    /// <summary>Selects every line of the pane that has focus (or the first pane).</summary>
    public void SelectAll()
    {
        if (Document is not { } document)
            return;
        var pane = _selection?.Pane ?? 0;
        var rows = PaneRows(document, pane);
        if (rows.Count == 0)
            return;
        _selection = new Selection(pane, 0, 0, rows.Count - 1, rows[^1].Text.Length);
        RaiseSelectionChanged();
        InvalidateVisual();
    }

    public async Task CopySelectionAsync()
    {
        var text = SelectedText();
        if (text.Length == 0 || TopLevel.GetTopLevel(this)?.Clipboard is not { } clipboard)
            return;
        await clipboard.SetTextAsync(text);
    }

    private (int Pane, int Row, int Column)? HitText(Point point)
    {
        if (Document is not { } document)
            return null;
        var content = ContentBounds;
        foreach (var pane in Panes(document, content))
        {
            if (!pane.Bounds.Contains(point))
                continue;
            var rows = pane.Rows;
            if (rows.Count == 0)
                return null;
            var row = Math.Clamp((int)Math.Floor((point.Y - pane.Bounds.Y + _offsetY) / LineHeight), 0, rows.Count - 1);
            var gutter = pane.NumberWidth * (pane.Unified ? 2 : 1) + MarkerWidth;
            var x = point.X - (pane.Bounds.X + gutter + CodePadding) + _offsetX;
            return (pane.Index, row, ColumnAt(rows[row], x));
        }
        return null;
    }

    // ----- scrollbars and overview ruler -----

    private Rect VerticalTrack(Rect bounds, Rect content) => new(bounds.Width - VBarWidth, 0, VBarWidth, content.Height);

    private (double Top, double Height) VerticalThumb(Rect track)
    {
        var paneHeight = PaneHeight(ContentBounds);
        var extent = Math.Max(_rowCount * LineHeight, 1);
        if (extent <= paneHeight)
            return (0, 0);
        var height = Math.Max(24, track.Height * paneHeight / extent);
        var top = (track.Height - height) * Math.Clamp(_offsetY / Math.Max(1, MaxOffsetY), 0, 1);
        return (track.Y + top, height);
    }

    private void DrawVerticalBar(DrawingContext context, ComparisonDocument document, Rect bounds, Rect content)
    {
        // Transparent track: a thin neutral thumb, with the overview ruler's change marks in a 4 px lane beside it.
        var track = VerticalTrack(bounds, content);
        var lane = track.Right - RulerWidth;
        foreach (var (y, height, brush) in Ruler(document, track))
            context.FillRectangle(brush, new Rect(lane, track.Y + y, RulerWidth, height));
        var (thumbTop, thumbHeight) = VerticalThumb(track);
        if (thumbHeight > 0)
        {
            var active = _hoverV || _drag == Drag.Vertical;
            var width = active ? 8 : 6;
            var left = active ? track.X : track.X + 1;
            context.DrawRectangle(active ? _palette.ThumbHover : _palette.Thumb, null,
                new RoundedRect(new Rect(left, thumbTop, width, thumbHeight), width / 2.0));
        }
    }

    private (double Y, double Height, IBrush Brush)[] Ruler(ComparisonDocument document, Rect track)
    {
        var key = (track.Height, _rowCount, (ComparisonDocument?)document, LayoutMode);
        if (_rulerKey == key)
            return _ruler;
        _rulerKey = key;
        var rows = RowsFor(document, LayoutMode);
        var after = document.After;
        var count = Math.Min(_rowCount, rows.Count);
        if (count == 0 || track.Height <= 0)
            return _ruler = [];
        var pixels = (int)track.Height;
        // A row never claims more of the lane than its own height, so in a file shorter than the view each mark
        // sits beside its rows instead of stretching down the lane.
        var perRow = Math.Min((double)pixels / count, LineHeight);
        var marks = new byte[pixels];
        for (var index = 0; index < count; index++)
        {
            var row = rows[index];
            var kind = row.Kind;
            if (LayoutMode != ComparisonLayout.Unified && !row.IsChange && index < after.Count)
                kind = after[index].Kind;
            if (kind is not (PatchLineKind.Added or PatchLineKind.Removed))
                continue;
            var from = (int)(index * perRow);
            var to = Math.Max(from + 1, (int)((index + 1) * perRow));
            var bit = kind == PatchLineKind.Added ? (byte)1 : (byte)2;
            for (var pixel = from; pixel < to && pixel < pixels; pixel++)
                marks[pixel] |= bit;
        }
        var list = new List<(double, double, IBrush)>();
        for (var pixel = 0; pixel < pixels;)
        {
            var value = marks[pixel];
            if (value == 0)
            {
                pixel++;
                continue;
            }
            var start = pixel;
            while (pixel < pixels && marks[pixel] == value)
                pixel++;
            var brush = value == 1 ? _palette.AddedMarkSoft! : value == 2 ? _palette.RemovedMarkSoft! : _palette.LineStrong!;
            list.Add((start, Math.Max(2, pixel - start), brush));
        }
        return _ruler = list.ToArray();
    }

    private Rect HorizontalTrack(Rect bounds) => new(0, bounds.Height - HBarHeight, bounds.Width - VBarWidth, HBarHeight);

    private (double Left, double Width) HorizontalThumb(Rect track)
    {
        var viewport = CodeViewportWidth(ContentBounds);
        var extent = Math.Max(ExtentWidth, 1);
        if (extent <= viewport)
            return (0, 0);
        var width = Math.Max(24, track.Width * viewport / extent);
        var left = (track.Width - width) * (_offsetX / Math.Max(1, MaxOffsetX));
        return (track.X + left, width);
    }

    private void DrawHorizontalBar(DrawingContext context, Rect bounds, Rect content)
    {
        var track = HorizontalTrack(bounds);
        var (left, width) = HorizontalThumb(track);
        if (width <= 0)
            return;
        var height = _hoverH || _drag == Drag.Horizontal ? 8 : 6;
        context.DrawRectangle(_hoverH || _drag == Drag.Horizontal ? _palette.ThumbHover : _palette.Thumb, null,
            new RoundedRect(new Rect(left, track.Y + (track.Height - height) / 2 + 0.5, width, height), height / 2.0));
    }

    // ----- input -----

    protected override void OnPointerWheelChanged(PointerWheelEventArgs e)
    {
        base.OnPointerWheelChanged(e);
        var dx = e.Delta.X;
        var dy = e.Delta.Y;
        if ((e.KeyModifiers & KeyModifiers.Shift) != 0 && dx == 0)
        {
            dx = dy;
            dy = 0;
        }
        ScrollTo(_offsetY - dy * 3 * LineHeight, _offsetX - dx * 6 * _font.CharWidth);
        e.Handled = true;
    }

    protected override void OnGotFocus(FocusChangedEventArgs e)
    {
        base.OnGotFocus(e);
        _keyboardFocus = e.NavigationMethod is NavigationMethod.Tab or NavigationMethod.Directional;
        InvalidateVisual();
    }

    protected override void OnLostFocus(FocusChangedEventArgs e)
    {
        base.OnLostFocus(e);
        _keyboardFocus = false;
        InvalidateVisual();
    }

    protected override void OnPointerPressed(PointerPressedEventArgs e)
    {
        base.OnPointerPressed(e);
        Focus();
        if (_keyboardFocus)
        {
            _keyboardFocus = false;
            InvalidateVisual();
        }
        var point = e.GetPosition(this);
        var bounds = new Rect(Bounds.Size);
        var content = ContentBounds;
        var vTrack = VerticalTrack(bounds, content);
        if (vTrack.Contains(point))
        {
            var (thumbTop, thumbHeight) = VerticalThumb(vTrack);
            if (thumbHeight <= 0)
                return;
            if (point.Y < thumbTop || point.Y > thumbTop + thumbHeight)
            {
                // Jump: center the thumb on the pointer.
                var fraction = (point.Y - vTrack.Y - thumbHeight / 2) / Math.Max(1, vTrack.Height - thumbHeight);
                ScrollTo(Math.Clamp(fraction, 0, 1) * MaxOffsetY);
            }
            _drag = Drag.Vertical;
            _dragOrigin = point.Y;
            _dragOffset = _offsetY;
            e.Pointer.Capture(this);
            e.Handled = true;
            return;
        }
        if (NeedsHorizontalBar(bounds.Width) && HorizontalTrack(bounds).Contains(point))
        {
            var hTrack = HorizontalTrack(bounds);
            var (left, width) = HorizontalThumb(hTrack);
            if (width <= 0)
                return;
            if (point.X < left || point.X > left + width)
            {
                var fraction = (point.X - hTrack.X - width / 2) / Math.Max(1, hTrack.Width - width);
                ScrollTo(_offsetY, Math.Clamp(fraction, 0, 1) * MaxOffsetX);
            }
            _drag = Drag.Horizontal;
            _dragOrigin = point.X;
            _dragOffset = _offsetX;
            e.Pointer.Capture(this);
            e.Handled = true;
            return;
        }
        if (!e.GetCurrentPoint(this).Properties.IsLeftButtonPressed || HitText(point) is not { } hit)
            return;
        if ((e.KeyModifiers & KeyModifiers.Shift) != 0 && _selection is { } existing && existing.Pane == hit.Pane)
            _selection = existing with { CaretRow = hit.Row, CaretColumn = hit.Column };
        else if (e.ClickCount >= 2 && Document is { } document && hit.Row < PaneRows(document, hit.Pane).Count)
            _selection = new Selection(hit.Pane, hit.Row, 0, hit.Row, PaneRows(document, hit.Pane)[hit.Row].Text.Length);
        else
            _selection = new Selection(hit.Pane, hit.Row, hit.Column, hit.Row, hit.Column);
        _drag = Drag.Select;
        e.Pointer.Capture(this);
        RaiseSelectionChanged();
        InvalidateVisual();
        e.Handled = true;
    }

    protected override void OnPointerMoved(PointerEventArgs e)
    {
        base.OnPointerMoved(e);
        var point = e.GetPosition(this);
        var bounds = new Rect(Bounds.Size);
        if (_drag == Drag.Vertical)
        {
            var track = VerticalTrack(bounds, ContentBounds);
            var (_, height) = VerticalThumb(track);
            var perPixel = MaxOffsetY / Math.Max(1, track.Height - height);
            ScrollTo(_dragOffset + (point.Y - _dragOrigin) * perPixel);
            return;
        }
        if (_drag == Drag.Horizontal)
        {
            var track = HorizontalTrack(bounds);
            var (_, width) = HorizontalThumb(track);
            var perPixel = MaxOffsetX / Math.Max(1, track.Width - width);
            ScrollTo(_offsetY, _dragOffset + (point.X - _dragOrigin) * perPixel);
            return;
        }
        if (_drag == Drag.Select && _selection is { } selection && Document is { } document)
        {
            // Dragging past an edge scrolls.
            var content = ContentBounds;
            if (point.Y < content.Y)
                ScrollTo(_offsetY - LineHeight);
            else if (point.Y > content.Bottom)
                ScrollTo(_offsetY + LineHeight);
            var pane = Panes(document, content)[Math.Min(selection.Pane, LayoutMode == ComparisonLayout.Unified ? 0 : 1)];
            var clamped = new Point(Math.Clamp(point.X, pane.Bounds.X, pane.Bounds.Right - 1), Math.Clamp(point.Y, pane.Bounds.Y, pane.Bounds.Bottom - 1));
            if (HitText(clamped) is { } hit && hit.Pane == selection.Pane &&
                (hit.Row != selection.CaretRow || hit.Column != selection.CaretColumn))
            {
                _selection = selection with { CaretRow = hit.Row, CaretColumn = hit.Column };
                RaiseSelectionChanged();
                InvalidateVisual();
            }
            return;
        }
        var hoverV = VerticalTrack(bounds, ContentBounds).Contains(point);
        var hoverH = NeedsHorizontalBar(bounds.Width) && HorizontalTrack(bounds).Contains(point);
        var cursor = !hoverV && !hoverH && HitText(point) != null ? TextCursor : null;
        if (!ReferenceEquals(Cursor, cursor))
            Cursor = cursor;
        if (hoverV != _hoverV || hoverH != _hoverH)
        {
            _hoverV = hoverV;
            _hoverH = hoverH;
            InvalidateVisual();
        }
    }

    private static readonly Cursor TextCursor = new(StandardCursorType.Ibeam);

    protected override void OnPointerReleased(PointerReleasedEventArgs e)
    {
        base.OnPointerReleased(e);
        if (_drag != Drag.None)
        {
            _drag = Drag.None;
            e.Pointer.Capture(null);
            InvalidateVisual();
        }
    }

    protected override void OnPointerExited(PointerEventArgs e)
    {
        base.OnPointerExited(e);
        if (_hoverV || _hoverH)
        {
            _hoverV = _hoverH = false;
            InvalidateVisual();
        }
    }

    protected override void OnKeyDown(KeyEventArgs e)
    {
        base.OnKeyDown(e);
        if (e.Handled)
            return;
        var page = Math.Max(LineHeight, PaneHeight(ContentBounds) - LineHeight);
        var ctrl = (e.KeyModifiers & (KeyModifiers.Control | KeyModifiers.Meta)) != 0;
        var shift = (e.KeyModifiers & KeyModifiers.Shift) != 0;
        if (ctrl && e.Key == Key.C)
        {
            _ = CopySelectionAsync();
            e.Handled = true;
            return;
        }
        if (ctrl && e.Key == Key.A)
        {
            SelectAll();
            e.Handled = true;
            return;
        }
        if (shift && !ctrl && e.Key is Key.Up or Key.Down or Key.Left or Key.Right or Key.PageUp or Key.PageDown or Key.Home or Key.End)
        {
            ExtendSelection(e.Key, (int)(page / LineHeight));
            e.Handled = true;
            return;
        }
        if (e.Key == Key.Escape && _selection != null)
        {
            ClearSelection();
            InvalidateVisual();
            e.Handled = true;
            return;
        }
        switch (e.Key)
        {
            case Key.Down: ScrollTo(_offsetY + LineHeight); break;
            case Key.Up: ScrollTo(_offsetY - LineHeight); break;
            case Key.PageDown: ScrollTo(_offsetY + page); break;
            case Key.PageUp: ScrollTo(_offsetY - page); break;
            case Key.Home: ScrollTo(ctrl ? 0 : _offsetY, 0); break;
            case Key.End: ScrollTo(ctrl ? MaxOffsetY : _offsetY, ctrl ? _offsetX : MaxOffsetX); break;
            case Key.Right: ScrollTo(_offsetY, _offsetX + 4 * _font.CharWidth); break;
            case Key.Left: ScrollTo(_offsetY, _offsetX - 4 * _font.CharWidth); break;
            default: return;
        }
        e.Handled = true;
    }

    /// <summary>Shift+arrows: moves the caret end of the selection (starting at the top visible line) and keeps it in view.</summary>
    private void ExtendSelection(Key key, int pageRows)
    {
        if (Document is not { } document)
            return;
        var selection = _selection ?? new Selection(0, (int)(_offsetY / LineHeight), 0, (int)(_offsetY / LineHeight), 0);
        var rows = PaneRows(document, selection.Pane);
        if (rows.Count == 0)
            return;
        var row = Math.Clamp(selection.CaretRow, 0, rows.Count - 1);
        var column = selection.CaretColumn;
        switch (key)
        {
            case Key.Up: row = Math.Max(0, row - 1); break;
            case Key.Down: row = Math.Min(rows.Count - 1, row + 1); break;
            case Key.PageUp: row = Math.Max(0, row - pageRows); break;
            case Key.PageDown: row = Math.Min(rows.Count - 1, row + pageRows); break;
            case Key.Home: column = 0; break;
            case Key.End: column = rows[row].Text.Length; break;
            case Key.Left when column > 0: column--; break;
            case Key.Left when row > 0: row--; column = rows[row].Text.Length; break;
            case Key.Right when column < rows[row].Text.Length: column++; break;
            case Key.Right when row < rows.Count - 1: row++; column = 0; break;
        }
        column = Math.Min(column, rows[row].Text.Length);
        _selection = selection with { CaretRow = row, CaretColumn = column };
        var top = row * LineHeight;
        var height = PaneHeight(ContentBounds);
        if (top < _offsetY)
            ScrollTo(top);
        else if (top + LineHeight > _offsetY + height)
            ScrollTo(top + LineHeight - height);
        RaiseSelectionChanged();
        InvalidateVisual();
    }

    protected override Size MeasureOverride(Size availableSize) => availableSize;

    protected override Size ArrangeOverride(Size finalSize)
    {
        var size = base.ArrangeOverride(finalSize);
        _rulerKey = null;
        ClampOffsetsKeepingRestore();
        return size;
    }

    // ----- change navigation -----

    private IReadOnlyList<int> Blocks => Document is not { } document ? []
        : LayoutMode == ComparisonLayout.Unified ? document.UnifiedBlocks : document.SplitBlocks;

    /// <summary>
    /// The change block the reader is at (1-based; 0 above the first) and the block count. After Previous/Next the block
    /// jumped to stays current even when the end of the file stops the scroll; at the bottom the last visible block is
    /// current, so both ends have correct enabled states (inconsistency 4).
    /// </summary>
    public (int Current, int Total) ChangePosition()
    {
        var blocks = Blocks;
        if (blocks.Count == 0)
            return (0, 0);
        if (_jump is { } jump && Math.Abs(jump.Offset - _offsetY) < 0.5 && jump.Block <= blocks.Count)
            return (jump.Block, blocks.Count);
        // A change jumped to sits two rows below the top; a hunk's first change is three rows below its start.
        var anchor = (int)(_offsetY / LineHeight) + 3;
        var atBottom = MaxOffsetY > 0 && _offsetY >= MaxOffsetY - 0.5 && Document?.Status != ComparisonStatus.Loading;
        if (atBottom)
            anchor = (int)((_offsetY + PaneHeight(ContentBounds)) / LineHeight) - 1;
        // Blocks are in row order: the number of blocks starting at or above the anchor (binary search; a rewritten
        // 60,000-line file has thousands of blocks and this runs on every viewport change).
        int low = 0, high = blocks.Count;
        while (low < high)
        {
            var middle = (low + high) >>> 1;
            if (blocks[middle] <= anchor)
                low = middle + 1;
            else
                high = middle;
        }
        return (low, blocks.Count);
    }

    public bool CanGoToNextChange => ChangePosition() is var (current, total) && current < total;
    public bool CanGoToPreviousChange => ChangePosition() is var (current, _) && current > 1;

    public void NextChange()
    {
        var (current, total) = ChangePosition();
        if (current < total)
            GoToBlock(current + 1);
    }

    public void PreviousChange()
    {
        var (current, _) = ChangePosition();
        if (current > 1)
            GoToBlock(current - 1);
    }

    private void GoToBlock(int block)
    {
        var blocks = Blocks;
        ScrollTo((blocks[block - 1] - 2) * LineHeight);
        _jump = (block, _offsetY);
        RaiseViewportChanged();
    }

    // ----- palette -----

    private struct Palette
    {
        public IBrush? Surface, Gutter, Line, LineStrong, Muted, Text, Selection, Accent;
        public IBrush? AddedBg, AddedGutter, AddedMark, AddedInline, AddedMarkSoft;
        public IBrush? RemovedBg, RemovedGutter, RemovedMark, RemovedInline, RemovedMarkSoft;
        public IBrush? FillerBg, HunkBg, HunkText, LineNumber, Thumb, ThumbHover;
        public IPen? HatchPen, FocusPen;
        public IBrush[] CodeBrushes;
        public Typeface UiTypeface;

        public readonly IBrush Code(SyntaxClass kind) => CodeBrushes[(int)kind];

        public static Palette Resolve(Control control)
        {
            IBrush Get(string key)
            {
                if (control.TryFindResource("Sg" + key, control.ActualThemeVariant, out var value) && value is IBrush brush)
                    return brush.ToImmutable();
                return Brushes.Magenta;
            }
            IBrush Soft(string key)
            {
                var brush = Get(key);
                return brush is ISolidColorBrush solid ? new ImmutableSolidColorBrush(solid.Color, RulerOpacity) : brush;
            }
            var hatch = Get("DiffFillerHatch");
            var ui = control.TryFindResource("SgUiFont", control.ActualThemeVariant, out var family) && family is FontFamily uiFamily
                ? uiFamily : FontFamily.Default;
            return new Palette
            {
                UiTypeface = new Typeface(ui),
                Surface = Get("SurfaceBg"), Gutter = Get("DiffGutterBg"), Line = Get("Line"), LineStrong = Get("LineStrong"),
                Muted = Get("TextMuted"), Text = Get("CodeText"), Selection = Get("SelectionBg"), Accent = Get("Accent"),
                AddedBg = Get("DiffAddedBg"), AddedGutter = Get("DiffAddedGutter"), AddedMark = Get("DiffAddedMark"),
                AddedInline = Get("DiffAddedInline"), AddedMarkSoft = Soft("DiffAddedMark"),
                RemovedBg = Get("DiffRemovedBg"), RemovedGutter = Get("DiffRemovedGutter"), RemovedMark = Get("DiffRemovedMark"),
                RemovedInline = Get("DiffRemovedInline"), RemovedMarkSoft = Soft("DiffRemovedMark"),
                FillerBg = Get("DiffFillerBg"), HunkBg = Get("DiffHunkBg"), HunkText = Get("DiffHunkText"),
                LineNumber = Get("DiffLineNumber"), Thumb = Get("ScrollThumb"), ThumbHover = Get("ScrollThumbHover"),
                HatchPen = new ImmutablePen(hatch.ToImmutable(), 1),
                FocusPen = new ImmutablePen(Get("FocusRing").ToImmutable(), 1.5),
                CodeBrushes =
                [
                    Get("CodeText"), Get("CodeComment"), Get("CodeString"), Get("CodeKeyword"), Get("CodeNumber"),
                    Get("CodeType"), Get("CodeFunction"), Get("CodeTag")
                ]
            };
        }
    }

    // ----- shaped text cache -----

    internal sealed class SimpleChunk(IReadOnlyList<(int Start, int Length, SyntaxClass Class, GlyphRun Run)> segments)
    {
        public IReadOnlyList<(int Start, int Length, SyntaxClass Class, GlyphRun Run)> Segments { get; } = segments;

        public void Dispose()
        {
            foreach (var segment in Segments)
                segment.Run.Dispose();
        }
    }

    internal sealed class ComplexChunk(TextLayout layout, int length)
    {
        public TextLayout Layout { get; } = layout;
        public int Length { get; } = length;
    }

    /// <summary>
    /// Least-recently-used cache of shaped chunks, keyed by row, chunk index and whether colors were applied. Bounded by
    /// entry count; evicted glyph runs and layouts are disposed.
    /// </summary>
    private sealed class ChunkCache(int capacity)
    {
        private readonly Dictionary<(DiffRow Row, int Chunk, bool Colored), LinkedListNode<((DiffRow, int, bool) Key, object Value)>> _map = new();
        private readonly LinkedList<((DiffRow, int, bool) Key, object Value)> _order = new();

        public int Count => _map.Count;

        public void Clear()
        {
            foreach (var entry in _order)
                Dispose(entry.Value);
            _map.Clear();
            _order.Clear();
        }

        private static void Dispose(object value)
        {
            if (value is SimpleChunk simple)
                simple.Dispose();
            else if (value is ComplexChunk complex)
                complex.Layout.Dispose();
        }

        private object Get((DiffRow, int, bool) key, Func<object> build)
        {
            if (_map.TryGetValue(key, out var node))
            {
                _order.Remove(node);
                _order.AddFirst(node);
                return node.Value.Value;
            }
            var value = build();
            _map[key] = _order.AddFirst((key, value));
            while (_map.Count > capacity)
            {
                var last = _order.Last!;
                _order.RemoveLast();
                _map.Remove(last.Value.Key);
                Dispose(last.Value.Value);
            }
            return value;
        }

        public SimpleChunk GetSimple(DiffRow row, int chunk, SyntaxSpan[]? tokens, DiffView owner) =>
            (SimpleChunk)Get((row, chunk, tokens != null), () => BuildSimple(row, chunk, tokens, owner));

        public ComplexChunk GetComplex(DiffRow row, int chunk, SyntaxSpan[]? tokens, DiffView owner) =>
            (ComplexChunk)Get((row, chunk, tokens != null), () => BuildComplex(row, chunk, tokens, owner));

        private static SimpleChunk BuildSimple(DiffRow row, int chunk, SyntaxSpan[]? tokens, DiffView owner)
        {
            var font = owner._font;
            var text = row.Text;
            var windowStart = chunk * Chunk;
            var windowEnd = Math.Min(text.Length, windowStart + Chunk);
            var segments = new List<(int, int, SyntaxClass, GlyphRun)>();
            var position = windowStart;
            void Emit(int start, int end, SyntaxClass kind)
            {
                start = Math.Max(start, windowStart);
                end = Math.Min(end, windowEnd);
                if (end <= start)
                    return;
                // Skip leading and trailing spaces; they draw nothing.
                while (start < end && text[start] == ' ') start++;
                while (end > start && text[end - 1] == ' ') end--;
                if (end > start && font.CreateRun(text, start, end - start) is { } run)
                    segments.Add((start, end - start, kind, run));
            }
            if (tokens != null)
                foreach (var span in tokens)
                {
                    if (span.Start + span.Length <= windowStart)
                        continue;
                    if (span.Start >= windowEnd)
                        break;
                    Emit(position, span.Start, SyntaxClass.None);
                    Emit(span.Start, span.Start + span.Length, span.Class);
                    position = Math.Max(position, span.Start + span.Length);
                }
            Emit(position, windowEnd, SyntaxClass.None);
            return new SimpleChunk(segments);
        }

        private static ComplexChunk BuildComplex(DiffRow row, int chunk, SyntaxSpan[]? tokens, DiffView owner)
        {
            var text = row.Text;
            var start = chunk * Chunk;
            var end = Math.Min(text.Length, start + Chunk);
            // Never split a surrogate pair across chunks (the pair goes to the chunk where it starts).
            if (start > 0 && char.IsLowSurrogate(text[start]))
                start++;
            if (end < text.Length && char.IsHighSurrogate(text[end - 1]))
                end++;
            var shown = text[start..end];
            List<ValueSpan<TextRunProperties>>? overrides = null;
            if (tokens != null)
            {
                overrides = [];
                foreach (var span in tokens)
                {
                    var from = Math.Max(span.Start, start);
                    var to = Math.Min(span.Start + span.Length, end);
                    if (to <= from)
                        continue;
                    overrides.Add(new ValueSpan<TextRunProperties>(from - start, to - from,
                        new GenericTextRunProperties(owner._font.Typeface, CodeFont.Size, foregroundBrush: owner._palette.Code(span.Class))));
                }
            }
            var layout = new TextLayout(shown, owner._font.Typeface, CodeFont.Size, owner._palette.Text, textStyleOverrides: overrides);
            return new ComplexChunk(layout, shown.Length);
        }
    }
}
