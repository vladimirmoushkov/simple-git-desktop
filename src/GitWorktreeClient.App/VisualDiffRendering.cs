using System.Globalization;
using System.Windows;
using System.Windows.Input;
using System.Windows.Media;
using GitWorktreeClient.Core;
using ICSharpCode.AvalonEdit.Document;
using ICSharpCode.AvalonEdit.Editing;
using ICSharpCode.AvalonEdit.Rendering;

namespace GitWorktreeClient.App;

internal static class DiffBrushes
{
    public static Brush? Get(string name) => Application.Current.TryFindResource(name) as Brush;

    public static Brush? Line(PatchLineKind kind) => kind switch
    {
        PatchLineKind.Added => Get("PatchAdded"),
        PatchLineKind.Removed => Get("PatchRemoved"),
        PatchLineKind.Hunk => Get("AppStatus"),
        _ => null
    };

    public static Brush? Inline(PatchLineKind kind) => kind switch
    {
        PatchLineKind.Added => Get("PatchInlineAdded"),
        PatchLineKind.Removed => Get("PatchInlineRemoved"),
        _ => null
    };
}

internal sealed class DiffTextRenderer : DocumentColorizingTransformer, IBackgroundRenderer
{
    public IReadOnlyList<DiffRow> Rows { get; set; } = [];
    public IReadOnlyDictionary<int, IReadOnlyList<SyntaxSpan>> Colors { get; set; } = new Dictionary<int, IReadOnlyList<SyntaxSpan>>();
    public KnownLayer Layer => KnownLayer.Background;

    public void Draw(TextView textView, DrawingContext drawingContext)
    {
        if (!textView.VisualLinesValid)
            return;
        foreach (var visual in textView.VisualLines)
        {
            var index = visual.FirstDocumentLine.LineNumber - 1;
            if (index >= Rows.Count || DiffBrushes.Line(Rows[index].Kind) is not { } brush)
                continue;
            drawingContext.DrawRectangle(brush, null,
                new Rect(0, visual.VisualTop - textView.VerticalOffset, textView.ActualWidth, visual.Height));
        }
    }

    protected override void ColorizeLine(DocumentLine line)
    {
        var index = line.LineNumber - 1;
        if (index >= Rows.Count || line.Length == 0)
            return;
        var row = Rows[index];
        if (row.Kind == PatchLineKind.Hunk && DiffBrushes.Get("AppMuted") is { } muted)
            ChangeLinePart(line.Offset, line.EndOffset, part => part.TextRunProperties.SetForegroundBrush(muted));

        if (Colors.TryGetValue(row.SourceIndex, out var syntax))
        {
            foreach (var span in syntax)
            {
                var start = Math.Clamp(span.Start - 1, 0, line.Length);
                var end = Math.Clamp(span.End - 1, start, line.Length);
                if (start < end && DiffBrushes.Get(span.Brush) is { } color)
                    ChangeLinePart(line.Offset + start, line.Offset + end, part => part.TextRunProperties.SetForegroundBrush(color));
            }
        }
        if (row.Inline != null && DiffBrushes.Inline(row.Kind) is { } inlineBrush)
        {
            foreach (var span in row.Inline)
            {
                var start = Math.Clamp(span.Start, 0, line.Length);
                var end = Math.Clamp(span.Start + span.Length, start, line.Length);
                if (start < end)
                    ChangeLinePart(line.Offset + start, line.Offset + end, part =>
                    {
                        part.TextRunProperties.SetBackgroundBrush(inlineBrush);
                        if (DiffBrushes.Get("AppText") is { } foreground)
                            part.TextRunProperties.SetForegroundBrush(foreground);
                    });
            }
        }
    }
}

internal sealed class DiffLineGutter : AbstractMargin
{
    private static readonly Typeface NumberFont = new("Consolas");
    private IReadOnlyList<DiffRow> _rows = [];
    private bool _before;
    private bool _both;

    public void Show(IReadOnlyList<DiffRow> rows, bool before, bool both)
    {
        _rows = rows;
        _before = before;
        _both = both;
        InvalidateMeasure();
        InvalidateVisual();
    }

    protected override Size MeasureOverride(Size availableSize) => new(_both ? 94 : 55, 0);

    protected override void OnTextViewChanged(TextView? oldTextView, TextView? newTextView)
    {
        if (oldTextView != null)
        {
            oldTextView.VisualLinesChanged -= OnLinesChanged;
            oldTextView.ScrollOffsetChanged -= OnLinesChanged;
        }
        base.OnTextViewChanged(oldTextView, newTextView);
        if (newTextView != null)
        {
            newTextView.VisualLinesChanged += OnLinesChanged;
            newTextView.ScrollOffsetChanged += OnLinesChanged;
        }
        InvalidateVisual();
    }

    private void OnLinesChanged(object? sender, EventArgs e) => InvalidateVisual();

    protected override void OnRender(DrawingContext dc)
    {
        dc.DrawRectangle(DiffBrushes.Get("AppStatus"), null, new Rect(RenderSize));
        if (TextView is not { VisualLinesValid: true } view)
            return;
        var color = DiffBrushes.Get("AppMuted") ?? Brushes.Gray;
        var dpi = VisualTreeHelper.GetDpi(this).PixelsPerDip;
        foreach (var visual in view.VisualLines)
        {
            var index = visual.FirstDocumentLine.LineNumber - 1;
            if (index >= _rows.Count)
                continue;
            var row = _rows[index];
            var top = visual.VisualTop - view.VerticalOffset;
            if (DiffBrushes.Line(row.Kind) is { } background)
                dc.DrawRectangle(background, null, new Rect(0, top, ActualWidth, visual.Height));
            if (_both)
            {
                Number(row.Before, 36);
                Number(row.After, 76);
            }
            else
            {
                Number(_before ? row.Before : row.After, 38);
            }

            if (row.IsChange)
            {
                var marker = row.Kind == PatchLineKind.Added ? "+" : "−";
                Write(marker, ActualWidth - 5);
            }

            void Number(int? number, double right)
            {
                if (number.HasValue)
                    Write(number.Value.ToString(CultureInfo.InvariantCulture), right);
            }

            void Write(string text, double right)
            {
                var formatted = new FormattedText(text, CultureInfo.InvariantCulture, FlowDirection.LeftToRight,
                    NumberFont, 11, color, dpi);
                dc.DrawText(formatted, new Point(right - formatted.Width, top + (visual.Height - formatted.Height) / 2));
            }
        }
        if (DiffBrushes.Get("AppLine") is { } line)
            dc.DrawRectangle(line, null, new Rect(ActualWidth - 1, 0, 1, ActualHeight));
    }
}

public sealed class DiffOverview : FrameworkElement
{
    private IReadOnlyList<DiffRow> _rows = [];

    internal event Action<int>? JumpToRow;

    internal void Show(IReadOnlyList<DiffRow> rows)
    {
        _rows = rows;
        InvalidateVisual();
    }

    protected override void OnRender(DrawingContext drawingContext)
    {
        drawingContext.DrawRectangle(DiffBrushes.Get("AppStatus"), null, new Rect(RenderSize));
        if (_rows.Count == 0)
            return;
        var rowHeight = ActualHeight / _rows.Count;
        for (var index = 0; index < _rows.Count; index++)
        {
            var row = _rows[index];
            if (!row.IsChange || DiffBrushes.Inline(row.Kind) is not { } mark)
                continue;
            drawingContext.DrawRectangle(mark, null, new Rect(1, index * rowHeight, Math.Max(0, ActualWidth - 2), Math.Max(2, rowHeight)));
        }
    }

    protected override void OnMouseLeftButtonDown(MouseButtonEventArgs e)
    {
        if (_rows.Count > 0 && ActualHeight > 0)
            JumpToRow?.Invoke(Math.Clamp((int)(e.GetPosition(this).Y / ActualHeight * _rows.Count), 0, _rows.Count - 1));
        e.Handled = true;
    }
}
