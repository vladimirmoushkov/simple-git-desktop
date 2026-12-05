using System.Globalization;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Media;
using Avalonia.Media.Immutable;
using Avalonia.Media.TextFormatting;
using Avalonia.Styling;
using Avalonia.Utilities;
using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Comparison;
using GitWorktreeClient.Workspace.Syntax;

namespace GitWorktreeClient.Desktop.Controls;

/// <summary>
/// Custom-drawn, virtualized comparison. Only rows inside the viewport are drawn; shaped text is cached per
/// row. Split and stacked panes share one vertical and one horizontal offset, so they always scroll together.
/// Plain text is drawn at once; syntax colors are requested for the visible range and redrawn when they land.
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
    private const int WindowAlign = 256;
    private const int LongLine = 2048;
    private const int FallbackLimit = 2000;

    private readonly CodeFont _font = CodeFont.Shared;
    private readonly RowCache _cache = new(900);
    private readonly Dictionary<int, GlyphRun> _numbers = new();
    private Palette _palette;
    private double _offsetY;
    private double _offsetX;
    private int _rowCount;
    private (ComparisonDocument? Document, int First, int Last, int Version) _lastSyntaxRequest;
    private (double Track, int Rows, ComparisonDocument? Document, ComparisonLayout Layout)? _rulerKey;
    private (double Y, double Height, IBrush Brush)[] _ruler = [];
    private enum Drag { None, Vertical, Horizontal }
    private Drag _drag;
    private double _dragOrigin;
    private double _dragOffset;
    private bool _hoverV;
    private bool _hoverH;
    private bool _signaledFirst;
    private bool _signaledComplete;
    private GlyphRun? _plusRun;
    private GlyphRun? _minusRun;
    private readonly Dictionary<int, FormattedText> _bandsByCount = new();
    private readonly Dictionary<string, FormattedText> _bandsByText = new(StringComparer.Ordinal);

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

    /// <summary>Raised after a render pass that drew rows of a document for the first time.</summary>
    public event Action<ComparisonDocument>? FirstRowsRendered;
    /// <summary>Raised after the first render pass of a completed document.</summary>
    public event Action<ComparisonDocument>? CompleteRendered;
    /// <summary>Raised when the scroll offset changes (for the change position readout).</summary>
    public event Action? ViewportChanged;

    /// <summary>Called when rows or tokens of the current document arrive.</summary>
    public void Refresh()
    {
        UpdateRowCount();
        InvalidateVisual();
    }

    protected override void OnPropertyChanged(AvaloniaPropertyChangedEventArgs change)
    {
        base.OnPropertyChanged(change);
        if (change.Property == DocumentProperty)
        {
            // The same file re-read (a refresh after an edit): come back to the same place once its rows are in.
            var keep = change.OldValue is ComparisonDocument previous && change.NewValue is ComparisonDocument next &&
                       previous.Request == next.Request && (_offsetY > 0 || _offsetX > 0);
            _restore = keep ? (_offsetY, _offsetX) : null;
            _offsetY = _offsetX = 0;
            _signaledFirst = _signaledComplete = false;
            _cache.Clear();
            _rulerKey = null;
            UpdateRowCount();
            InvalidateVisual();
            ViewportChanged?.Invoke();
        }
        else if (change.Property == LayoutModeProperty)
        {
            UpdateRowCount();
            _rulerKey = null;
            InvalidateVisual();
            ViewportChanged?.Invoke();
        }
        else if (change.Property == MessageProperty)
            InvalidateVisual();
    }

    protected override void OnAttachedToVisualTree(VisualTreeAttachmentEventArgs e)
    {
        base.OnAttachedToVisualTree(e);
        ActualThemeVariantChanged += OnThemeChanged;
        _palette = Palette.Resolve(this);
        _bandsByCount.Clear();
        _bandsByText.Clear();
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
        _cache.Clear();
        _bandsByCount.Clear();
        _bandsByText.Clear();
        InvalidateVisual();
    }

    private void UpdateRowCount()
    {
        var document = Document;
        _rowCount = document == null ? 0 : LayoutMode == ComparisonLayout.Unified ? document.Unified.Count : document.Before.Count;
        ClampOffsets();
        if (_restore is { } restore && document != null && (document.IsComplete || MaxOffsetY >= restore.Y))
        {
            _restore = null;
            _offsetY = restore.Y;
            _offsetX = restore.X;
            ClampOffsets();
            ViewportChanged?.Invoke();
        }
    }

    /// <summary>Viewport to return to when a refreshed document of the same file has enough rows (cleared by any scroll).</summary>
    private (double Y, double X)? _restore;

    // ----- geometry -----

    private readonly record struct Pane(Rect Bounds, IReadOnlyList<DiffRow> Rows, bool Unified, bool Before, double NumberWidth);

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
                return [new Pane(content, document.Unified, true, false, numbers)];
            case ComparisonLayout.Stacked:
            {
                var half = Math.Floor(content.Height / 2);
                return
                [
                    new Pane(new Rect(content.X, content.Y, content.Width, half), document.Before, false, true, numbers),
                    new Pane(new Rect(content.X, content.Y + half + 1, content.Width, content.Height - half - 1), document.After, false, false, numbers)
                ];
            }
            default:
            {
                var half = Math.Floor(content.Width / 2);
                return
                [
                    new Pane(new Rect(content.X, content.Y, half, content.Height), document.Before, false, true, numbers),
                    new Pane(new Rect(content.X + half + 1, content.Y, content.Width - half - 1, content.Height), document.After, false, false, numbers)
                ];
            }
        }
    }

    private double PaneHeight(Rect content) => LayoutMode == ComparisonLayout.Stacked ? Math.Floor(content.Height / 2) : content.Height;

    private double CodeViewportWidth(Rect content)
    {
        if (Document is not { } document)
            return content.Width;
        var paneWidth = LayoutMode == ComparisonLayout.Split ? Math.Floor(content.Width / 2) : content.Width;
        return Math.Max(0, paneWidth - GutterWidth(document, LayoutMode == ComparisonLayout.Unified) - CodePadding);
    }

    private double ExtentWidth => Document is { } document ? document.MaxColumns * _font.CharWidth + 2 * CodePadding : 0;

    private bool NeedsHorizontalBar(double width)
    {
        if (Document is not { } document)
            return false;
        var paneWidth = LayoutMode == ComparisonLayout.Split ? Math.Floor((width - VBarWidth) / 2) : width - VBarWidth;
        return ExtentWidth > paneWidth - GutterWidth(document, LayoutMode == ComparisonLayout.Unified) - CodePadding;
    }

    private double MaxOffsetY => Math.Max(0, _rowCount * LineHeight - PaneHeight(ContentBounds));
    private double MaxOffsetX => Math.Max(0, ExtentWidth - CodeViewportWidth(ContentBounds));

    private void ClampOffsets()
    {
        _offsetY = Math.Clamp(_offsetY, 0, MaxOffsetY);
        _offsetX = Math.Clamp(_offsetX, 0, MaxOffsetX);
    }

    public void ScrollTo(double y, double? x = null)
    {
        _restore = null;
        var oldY = _offsetY;
        var oldX = _offsetX;
        _offsetY = Math.Round(y);
        if (x is { } horizontal)
            _offsetX = Math.Round(horizontal);
        ClampOffsets();
        if (oldY != _offsetY || oldX != _offsetX)
        {
            InvalidateVisual();
            ViewportChanged?.Invoke();
        }
    }

    // ----- rendering -----

    public override void Render(DrawingContext context)
    {
        var started = System.Diagnostics.Stopwatch.GetTimestamp();
        try { RenderCore(context); }
        finally
        {
            var ms = System.Diagnostics.Stopwatch.GetElapsedTime(started).TotalMilliseconds;
            if (ms > 16 && GitWorktreeClient.Workspace.Diagnostics.PerfTrace.Enabled)
                GitWorktreeClient.Workspace.Diagnostics.PerfTrace.Write("slow-render", w => { w.WriteNumber("ms", Math.Round(ms, 1)); w.WriteNumber("offsetY", _offsetY); w.WriteNumber("cache", _cache.Count); });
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
            DrawMessage(context, bounds, Message ?? document?.Message ?? "");
            return;
        }

        UpdateRowCount();
        if (!_signaledFirst)
            GitWorktreeClient.Workspace.Diagnostics.PerfTrace.Phase("diff-render-start");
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

        if (maxSource >= 0)
            RequestSyntax(document, minSource, maxSource);

        if (drew && !_signaledFirst)
        {
            GitWorktreeClient.Workspace.Diagnostics.PerfTrace.Phase("diff-render-end");
            _signaledFirst = true;
            FirstRowsRendered?.Invoke(document);
        }
        if (drew && document.IsComplete && !_signaledComplete)
        {
            _signaledComplete = true;
            CompleteRendered?.Invoke(document);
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
                DrawCode(context, document, row, codeLeft + CodePadding - _offsetX, top, codeRect, inline);
        }
        if (fillerStart >= 0)
            DrawFiller(context, pane.Bounds, fillerStart, last);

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
        if (text.Length == 0)
            return;
        var charWidth = _font.CharWidth;
        var tokens = document.Tokens.Get(row.SourceIndex);
        // Only simple text is windowed; the shaped fallback is capped and never depends on the offset.
        var window = IsSimple(row) ? WindowFor(row, codeRect.Width) : (0, row.Text.Length);
        var visual = _cache.Get(row, tokens, window, this);

        if (visual.Fallback is { } layout)
        {
            if (inlineBrush != null && row.Inline is { Length: > 0 } fallbackSpans)
                foreach (var span in fallbackSpans)
                    foreach (var rect in layout.HitTestTextRange(span.Start, Math.Min(span.Length, Math.Max(0, visual.Length - span.Start))))
                        context.FillRectangle(inlineBrush, new Rect(x + rect.X, top + 2, rect.Width, LineHeight - 4));
            layout.Draw(context, new Point(x, top + (LineHeight - layout.Height) / 2));
            return;
        }

        if (inlineBrush != null && row.Inline is { Length: > 0 } spans)
            foreach (var span in spans)
            {
                var left = x + span.Start * charWidth;
                var width = span.Length * charWidth;
                if (left + width >= codeRect.X && left <= codeRect.Right)
                    context.FillRectangle(inlineBrush, new Rect(left, top + 2, Math.Max(width, 2), LineHeight - 4));
            }

        foreach (var segment in visual.Runs)
        {
            var left = x + segment.Start * charWidth;
            if (left > codeRect.Right || left + segment.Length * charWidth < codeRect.X)
                continue;
            using (context.PushTransform(Matrix.CreateTranslation(left, top)))
                context.DrawGlyphRun(_palette.Code(segment.Class), segment.Run);
        }
    }

    private readonly Dictionary<DiffRow, bool> _simple = new(ReferenceEqualityComparer.Instance);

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

    /// <summary>The character window to shape: whole line when short, else the part near the viewport.</summary>
    private (int Start, int End) WindowFor(DiffRow row, double codeWidth)
    {
        if (row.Text.Length <= LongLine)
            return (0, row.Text.Length);
        var firstChar = (int)(_offsetX / _font.CharWidth);
        var visibleChars = (int)(codeWidth / _font.CharWidth) + 2;
        var start = Math.Max(0, (firstChar - WindowAlign) / WindowAlign * WindowAlign);
        var end = Math.Min(row.Text.Length, (firstChar + visibleChars + 2 * WindowAlign) / WindowAlign * WindowAlign);
        return (start, Math.Max(start, end));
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
            (_lastSyntaxRequest.Version == version || AllTokenized(document, first, last)))
            return;
        if (AllTokenized(document, first, last))
        {
            _lastSyntaxRequest = (document, first, last, version);
            return;
        }
        _lastSyntaxRequest = (document, first, last, version);
        SyntaxService.Shared.Request(document, first, last);
    }

    private static bool AllTokenized(ComparisonDocument document, int first, int last)
    {
        for (var source = first; source <= last; source++)
        {
            var row = document.Sources[source];
            if (row.Text.Length > 0 && document.Tokens.Get(source) == null)
                return false;
        }
        return true;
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
        var top = (track.Height - height) * (_offsetY / Math.Max(1, MaxOffsetY));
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
        var rows = LayoutMode == ComparisonLayout.Unified ? (IReadOnlyList<DiffRow>)document.Unified : document.Before;
        var after = document.After;
        var count = Math.Min(_rowCount, rows.Count);
        if (count == 0 || track.Height <= 0)
            return _ruler = [];
        var pixels = (int)track.Height;
        var marks = new byte[pixels];
        for (var index = 0; index < count; index++)
        {
            var row = rows[index];
            var kind = row.Kind;
            if (LayoutMode != ComparisonLayout.Unified && !row.IsChange && index < after.Count)
                kind = after[index].Kind;
            if (kind is not (PatchLineKind.Added or PatchLineKind.Removed))
                continue;
            var from = (int)((long)index * pixels / count);
            var to = Math.Max(from + 1, (int)((long)(index + 1) * pixels / count));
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
        _restore = null;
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

    protected override void OnPointerPressed(PointerPressedEventArgs e)
    {
        base.OnPointerPressed(e);
        Focus();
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
        }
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
        var hoverV = VerticalTrack(bounds, ContentBounds).Contains(point);
        var hoverH = NeedsHorizontalBar(bounds.Width) && HorizontalTrack(bounds).Contains(point);
        if (hoverV != _hoverV || hoverH != _hoverH)
        {
            _hoverV = hoverV;
            _hoverH = hoverH;
            InvalidateVisual();
        }
    }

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
        var page = Math.Max(LineHeight, PaneHeight(ContentBounds) - LineHeight);
        var ctrl = (e.KeyModifiers & KeyModifiers.Control) != 0;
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
            case Key.F7 when (e.KeyModifiers & KeyModifiers.Shift) != 0: PreviousChange(); break;
            case Key.F7: NextChange(); break;
            default: return;
        }
        e.Handled = true;
    }

    protected override Size MeasureOverride(Size availableSize) => availableSize;

    protected override Size ArrangeOverride(Size finalSize)
    {
        var size = base.ArrangeOverride(finalSize);
        _rulerKey = null;
        ClampOffsets();
        return size;
    }

    // ----- change navigation -----

    private IReadOnlyList<int> Blocks => Document is not { } document ? []
        : LayoutMode == ComparisonLayout.Unified ? document.UnifiedBlocks : document.SplitBlocks;

    /// <summary>1-based index of the change block at the top of the viewport, and the block count.</summary>
    public (int Current, int Total) ChangePosition()
    {
        var blocks = Blocks;
        if (blocks.Count == 0)
            return (0, 0);
        var row = (int)(_offsetY / LineHeight) + 2;
        var current = 0;
        for (var index = 0; index < blocks.Count && blocks[index] <= row; index++)
            current = index + 1;
        return (Math.Max(1, current), blocks.Count);
    }

    public void NextChange()
    {
        var blocks = Blocks;
        var row = (int)(_offsetY / LineHeight) + 3;
        for (var index = 0; index < blocks.Count; index++)
            if (blocks[index] > row)
            {
                ScrollTo((blocks[index] - 2) * LineHeight);
                return;
            }
    }

    public void PreviousChange()
    {
        var blocks = Blocks;
        var row = (int)(_offsetY / LineHeight) + 2;
        for (var index = blocks.Count - 1; index >= 0; index--)
            if (blocks[index] < row)
            {
                ScrollTo((blocks[index] - 2) * LineHeight);
                return;
            }
    }

    // ----- palette -----

    private struct Palette
    {
        public IBrush? Surface, Gutter, Line, LineStrong, Muted, Text;
        public IBrush? AddedBg, AddedGutter, AddedMark, AddedInline, AddedMarkSoft;
        public IBrush? RemovedBg, RemovedGutter, RemovedMark, RemovedInline, RemovedMarkSoft;
        public IBrush? FillerBg, HunkBg, HunkText, LineNumber, Thumb, ThumbHover;
        public IPen? HatchPen;
        public IBrush[] CodeBrushes;
        public Typeface UiTypeface;

        public readonly IBrush Code(SyntaxClass kind) => CodeBrushes[(int)kind];

        public static Palette Resolve(Control control)
        {
            IBrush Get(string key)
            {
                if (control.TryFindResource("Gwc" + key, control.ActualThemeVariant, out var value) && value is IBrush brush)
                    return brush.ToImmutable();
                return Brushes.Magenta;
            }
            IBrush Soft(string key)
            {
                var brush = Get(key);
                return brush is ISolidColorBrush solid ? new ImmutableSolidColorBrush(solid.Color, RulerOpacity) : brush;
            }
            var hatch = Get("DiffFillerHatch");
            var ui = control.TryFindResource("GwcUiFont", control.ActualThemeVariant, out var family) && family is FontFamily uiFamily
                ? uiFamily : FontFamily.Default;
            return new Palette
            {
                UiTypeface = new Typeface(ui),
                Surface = Get("SurfaceBg"), Gutter = Get("DiffGutterBg"), Line = Get("Line"), LineStrong = Get("LineStrong"),
                Muted = Get("TextMuted"), Text = Get("CodeText"),
                AddedBg = Get("DiffAddedBg"), AddedGutter = Get("DiffAddedGutter"), AddedMark = Get("DiffAddedMark"),
                AddedInline = Get("DiffAddedInline"), AddedMarkSoft = Soft("DiffAddedMark"),
                RemovedBg = Get("DiffRemovedBg"), RemovedGutter = Get("DiffRemovedGutter"), RemovedMark = Get("DiffRemovedMark"),
                RemovedInline = Get("DiffRemovedInline"), RemovedMarkSoft = Soft("DiffRemovedMark"),
                FillerBg = Get("DiffFillerBg"), HunkBg = Get("DiffHunkBg"), HunkText = Get("DiffHunkText"),
                LineNumber = Get("DiffLineNumber"), Thumb = Get("ScrollThumb"), ThumbHover = Get("ScrollThumbHover"),
                HatchPen = new ImmutablePen(hatch.ToImmutable(), 1),
                CodeBrushes =
                [
                    Get("CodeText"), Get("CodeComment"), Get("CodeString"), Get("CodeKeyword"), Get("CodeNumber"),
                    Get("CodeType"), Get("CodeFunction"), Get("CodeTag")
                ]
            };
        }
    }

    // ----- shaped text cache -----

    internal sealed class RowVisual
    {
        public required (int Start, int Length, SyntaxClass Class, GlyphRun Run)[] Segments;
        public TextLayout? Fallback;
        public int Length;
        public IEnumerable<(int Start, int Length, SyntaxClass Class, GlyphRun Run)> Runs => Segments;

        public void Dispose()
        {
            foreach (var segment in Segments)
                segment.Run.Dispose();
            Fallback?.Dispose();
        }
    }

    private sealed class RowCache(int capacity)
    {
        private readonly Dictionary<(DiffRow Row, int Window, bool Colored), LinkedListNode<((DiffRow, int, bool) Key, RowVisual Value)>> _map = new();
        private readonly LinkedList<((DiffRow, int, bool) Key, RowVisual Value)> _order = new();

        public int Count => _map.Count;

        public void Clear()
        {
            foreach (var entry in _order)
                entry.Value.Dispose();
            _map.Clear();
            _order.Clear();
        }

        public RowVisual Get(DiffRow row, SyntaxSpan[]? tokens, (int Start, int End) window, DiffView owner)
        {
            var key = (row, window.Start, tokens != null);
            if (_map.TryGetValue(key, out var node))
            {
                _order.Remove(node);
                _order.AddFirst(node);
                return node.Value.Value;
            }
            var visual = Build(row, tokens, window, owner);
            _map[key] = _order.AddFirst((key, visual));
            while (_map.Count > capacity)
            {
                var last = _order.Last!;
                _order.RemoveLast();
                _map.Remove(last.Value.Key);
                last.Value.Value.Dispose();
            }
            return visual;
        }

        private static RowVisual Build(DiffRow row, SyntaxSpan[]? tokens, (int Start, int End) window, DiffView owner)
        {
            var font = owner._font;
            var text = row.Text;
            if (row.IsAscii || font.IsSimple(text))
            {
                var segments = new List<(int, int, SyntaxClass, GlyphRun)>();
                var position = window.Start;
                void Emit(int start, int end, SyntaxClass kind)
                {
                    start = Math.Max(start, window.Start);
                    end = Math.Min(end, window.End);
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
                        if (span.Start + span.Length <= window.Start)
                            continue;
                        if (span.Start >= window.End)
                            break;
                        Emit(position, span.Start, SyntaxClass.None);
                        Emit(span.Start, span.Start + span.Length, span.Class);
                        position = Math.Max(position, span.Start + span.Length);
                    }
                Emit(position, window.End, SyntaxClass.None);
                return new RowVisual { Segments = segments.ToArray(), Length = text.Length };
            }

            // Complex text (wide or combining characters, surrogates): shape with the text layout, capped.
            var shown = text.Length > FallbackLimit ? text[..FallbackLimit] + " …" : text;
            List<ValueSpan<TextRunProperties>>? overrides = null;
            if (tokens != null)
            {
                overrides = [];
                foreach (var span in tokens)
                {
                    if (span.Start >= shown.Length)
                        break;
                    var length = Math.Min(span.Length, shown.Length - span.Start);
                    overrides.Add(new ValueSpan<TextRunProperties>(span.Start, length,
                        new GenericTextRunProperties(font.Typeface, CodeFont.Size, foregroundBrush: owner._palette.Code(span.Class))));
                }
            }
            var layout = new TextLayout(shown, font.Typeface, CodeFont.Size, owner._palette.Text, textStyleOverrides: overrides);
            return new RowVisual { Segments = [], Fallback = layout, Length = shown.Length };
        }
    }
}
