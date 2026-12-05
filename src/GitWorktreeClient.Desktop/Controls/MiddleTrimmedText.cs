using Avalonia;
using Avalonia.Automation.Peers;
using Avalonia.Controls;
using Avalonia.Controls.Documents;
using Avalonia.Media;
using Avalonia.Media.TextFormatting;

namespace GitWorktreeClient.Desktop.Controls;

/// <summary>
/// One line of text that trims in the middle ("import-ai…next-docs") so both the start and the end of a long
/// worktree or branch name stay readable (docs/DESIGN.md: "Long names trim in the middle").
/// </summary>
public sealed class MiddleTrimmedText : Control
{
    public static readonly StyledProperty<string?> TextProperty =
        AvaloniaProperty.Register<MiddleTrimmedText, string?>(nameof(Text));
    public static readonly StyledProperty<IBrush?> ForegroundProperty = TextElement.ForegroundProperty.AddOwner<MiddleTrimmedText>();
    public static readonly StyledProperty<FontFamily> FontFamilyProperty = TextElement.FontFamilyProperty.AddOwner<MiddleTrimmedText>();
    public static readonly StyledProperty<double> FontSizeProperty = TextElement.FontSizeProperty.AddOwner<MiddleTrimmedText>();
    public static readonly StyledProperty<FontWeight> FontWeightProperty = TextElement.FontWeightProperty.AddOwner<MiddleTrimmedText>();

    private TextLayout? _full;
    private TextLayout? _shown;
    private double _shownWidth = double.NaN;

    static MiddleTrimmedText()
    {
        AffectsMeasure<MiddleTrimmedText>(TextProperty, FontFamilyProperty, FontSizeProperty, FontWeightProperty);
        AffectsRender<MiddleTrimmedText>(ForegroundProperty);
    }

    public string? Text { get => GetValue(TextProperty); set => SetValue(TextProperty, value); }
    public IBrush? Foreground { get => GetValue(ForegroundProperty); set => SetValue(ForegroundProperty, value); }
    public FontFamily FontFamily { get => GetValue(FontFamilyProperty); set => SetValue(FontFamilyProperty, value); }
    public double FontSize { get => GetValue(FontSizeProperty); set => SetValue(FontSizeProperty, value); }
    public FontWeight FontWeight { get => GetValue(FontWeightProperty); set => SetValue(FontWeightProperty, value); }

    /// <summary>The text is trimmed at the current width.</summary>
    public bool IsTrimmed { get; private set; }

    protected override void OnPropertyChanged(AvaloniaPropertyChangedEventArgs change)
    {
        base.OnPropertyChanged(change);
        if (change.Property == TextProperty || change.Property == FontFamilyProperty || change.Property == FontSizeProperty ||
            change.Property == FontWeightProperty || change.Property == ForegroundProperty)
        {
            _full = _shown = null;
            _shownWidth = double.NaN;
        }
    }

    private TextLayout Layout(string text) => new(text, new Typeface(FontFamily, FontStyle.Normal, FontWeight), FontSize, Foreground,
        maxLines: 1);

    protected override Size MeasureOverride(Size availableSize)
    {
        _full ??= Layout(Text ?? "");
        return new Size(Math.Min(_full.WidthIncludingTrailingWhitespace, availableSize.Width), _full.Height);
    }

    protected override Size ArrangeOverride(Size finalSize)
    {
        if (!_shownWidth.Equals(finalSize.Width))
        {
            _shownWidth = finalSize.Width;
            _shown = Fit(finalSize.Width);
        }
        return finalSize;
    }

    private TextLayout Fit(double width)
    {
        var text = Text ?? "";
        _full ??= Layout(text);
        IsTrimmed = false;
        if (_full.WidthIncludingTrailingWhitespace <= width + 0.5 || text.Length < 4)
            return _full;
        IsTrimmed = true;
        // Binary search the number of characters kept, split between the start and the end.
        int low = 1, high = text.Length - 1;
        TextLayout best = Layout("…");
        while (low <= high)
        {
            var keep = (low + high) / 2;
            var head = (keep + 1) / 2;
            var candidate = Layout(string.Concat(text.AsSpan(0, head), "…", text.AsSpan(text.Length - (keep - head))));
            if (candidate.WidthIncludingTrailingWhitespace <= width)
            {
                best = candidate;
                low = keep + 1;
            }
            else
                high = keep - 1;
        }
        return best;
    }

    public override void Render(DrawingContext context)
    {
        // A foreground change drops the layouts without a new arrange: rebuild them for the current width.
        if (_shown == null && Bounds.Width > 0)
        {
            _shownWidth = Bounds.Width;
            _shown = Fit(Bounds.Width);
        }
        var layout = _shown ?? _full;
        layout?.Draw(context, new Point(0, Math.Max(0, (Bounds.Height - layout.Height) / 2)));
    }

    protected override AutomationPeer OnCreateAutomationPeer() => new MiddleTrimmedTextPeer(this);

    private sealed class MiddleTrimmedTextPeer(MiddleTrimmedText owner) : ControlAutomationPeer(owner)
    {
        protected override string? GetNameCore() => owner.Text;
        protected override AutomationControlType GetAutomationControlTypeCore() => AutomationControlType.Text;
    }
}
