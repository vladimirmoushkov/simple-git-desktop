using System.Globalization;
using Avalonia;
using Avalonia.Automation.Peers;
using Avalonia.Controls;
using Avalonia.Controls.Documents;
using Avalonia.Media;
using Avalonia.Media.TextFormatting;

namespace GitWorktreeClient.Desktop.Controls;

/// <summary>
/// A repository path drawn as the file name in normal text, then the directory in muted, slightly smaller text.
/// When space runs out the directory is trimmed first (end ellipsis), and only when the name alone does not fit is
/// the name trimmed, in the middle, so its extension stays visible. The file name never disappears.
/// One custom-drawn control with one cached layout per width, so it is cheap in virtualized lists.
/// </summary>
public sealed class PathLabel : Control
{
    public static readonly StyledProperty<string?> PathProperty =
        AvaloniaProperty.Register<PathLabel, string?>(nameof(Path));
    public static readonly StyledProperty<IBrush?> ForegroundProperty =
        TextElement.ForegroundProperty.AddOwner<PathLabel>();
    public static readonly StyledProperty<IBrush?> MutedForegroundProperty =
        AvaloniaProperty.Register<PathLabel, IBrush?>(nameof(MutedForeground));
    public static readonly StyledProperty<FontFamily> FontFamilyProperty =
        TextElement.FontFamilyProperty.AddOwner<PathLabel>();
    public static readonly StyledProperty<double> FontSizeProperty =
        TextElement.FontSizeProperty.AddOwner<PathLabel>();
    public static readonly StyledProperty<FontWeight> FontWeightProperty =
        TextElement.FontWeightProperty.AddOwner<PathLabel>();
    public static readonly StyledProperty<double> DirectoryFontSizeProperty =
        AvaloniaProperty.Register<PathLabel, double>(nameof(DirectoryFontSize), 12);

    private const double Gap = 8;
    private const string Ellipsis = "…";
    private const double MinimumDirectoryWidth = 24;

    private string _name = "";
    private string _directory = "";
    private IBrush? _themeMuted;
    // Full-width layouts (for Measure) and the arranged ones for the last width.
    private TextLayout? _nameFull;
    private TextLayout? _directoryFull;
    private TextLayout? _nameShown;
    private TextLayout? _directoryShown;
    private double _shownWidth = double.NaN;

    static PathLabel()
    {
        AffectsMeasure<PathLabel>(PathProperty, FontFamilyProperty, FontSizeProperty, FontWeightProperty, DirectoryFontSizeProperty);
        AffectsRender<PathLabel>(ForegroundProperty, MutedForegroundProperty);
        ClipToBoundsProperty.OverrideDefaultValue<PathLabel>(true);
    }

    /// <summary>Repository-relative path with forward slashes, e.g. <c>docs/notes/README.md</c>.</summary>
    public string? Path { get => GetValue(PathProperty); set => SetValue(PathProperty, value); }
    public IBrush? Foreground { get => GetValue(ForegroundProperty); set => SetValue(ForegroundProperty, value); }
    /// <summary>Directory color; defaults to the theme's <c>GwcTextMuted</c>.</summary>
    public IBrush? MutedForeground { get => GetValue(MutedForegroundProperty); set => SetValue(MutedForegroundProperty, value); }
    public FontFamily FontFamily { get => GetValue(FontFamilyProperty); set => SetValue(FontFamilyProperty, value); }
    public double FontSize { get => GetValue(FontSizeProperty); set => SetValue(FontSizeProperty, value); }
    public FontWeight FontWeight { get => GetValue(FontWeightProperty); set => SetValue(FontWeightProperty, value); }
    public double DirectoryFontSize { get => GetValue(DirectoryFontSizeProperty); set => SetValue(DirectoryFontSizeProperty, value); }

    /// <summary>The file name part of <see cref="Path"/>.</summary>
    public string FileName => _name;
    /// <summary>The directory part of <see cref="Path"/> (empty at the root).</summary>
    public string Directory => _directory;

    protected override void OnPropertyChanged(AvaloniaPropertyChangedEventArgs change)
    {
        base.OnPropertyChanged(change);
        if (change.Property == PathProperty)
        {
            var path = Path ?? "";
            var slash = path.LastIndexOf('/');
            _name = slash < 0 ? path : path[(slash + 1)..];
            _directory = slash < 0 ? "" : path[..slash];
            Reset();
        }
        else if (change.Property == ForegroundProperty || change.Property == MutedForegroundProperty ||
                 change.Property == FontFamilyProperty || change.Property == FontSizeProperty ||
                 change.Property == FontWeightProperty || change.Property == DirectoryFontSizeProperty)
            Reset();
    }

    protected override void OnAttachedToVisualTree(VisualTreeAttachmentEventArgs e)
    {
        base.OnAttachedToVisualTree(e);
        ActualThemeVariantChanged += OnThemeChanged;
        ResolveTheme();
    }

    protected override void OnDetachedFromVisualTree(VisualTreeAttachmentEventArgs e)
    {
        ActualThemeVariantChanged -= OnThemeChanged;
        base.OnDetachedFromVisualTree(e);
    }

    private void OnThemeChanged(object? sender, EventArgs e)
    {
        ResolveTheme();
        Reset();
        InvalidateVisual();
    }

    private void ResolveTheme() =>
        _themeMuted = this.TryFindResource("GwcTextMuted", ActualThemeVariant, out var value) && value is IBrush brush ? brush : null;

    private void Reset()
    {
        _nameFull?.Dispose();
        _directoryFull?.Dispose();
        DisposeShown();
        _nameFull = _directoryFull = null;
    }

    private void DisposeShown()
    {
        if (!ReferenceEquals(_nameShown, _nameFull))
            _nameShown?.Dispose();
        if (!ReferenceEquals(_directoryShown, _directoryFull))
            _directoryShown?.Dispose();
        _nameShown = _directoryShown = null;
        _shownWidth = double.NaN;
    }

    private Typeface Typeface => new(FontFamily, FontStyle.Normal, FontWeight);
    private IBrush? Muted => MutedForeground ?? _themeMuted ?? Foreground;

    private TextLayout NameLayout(string text, double maxWidth = double.PositiveInfinity) =>
        new(text, Typeface, FontSize, Foreground, maxWidth: maxWidth);

    private TextLayout DirectoryLayout(double maxWidth) =>
        new(_directory, new Typeface(FontFamily), DirectoryFontSize, Muted,
            textTrimming: double.IsPositiveInfinity(maxWidth) ? null : TextTrimming.CharacterEllipsis, maxWidth: maxWidth);

    private void EnsureFull()
    {
        _nameFull ??= NameLayout(_name);
        if (_directoryFull == null && _directory.Length > 0)
            _directoryFull = DirectoryLayout(double.PositiveInfinity);
    }

    protected override Size MeasureOverride(Size availableSize)
    {
        EnsureFull();
        var width = _nameFull!.WidthIncludingTrailingWhitespace;
        if (_directoryFull != null)
            width += Gap + _directoryFull.WidthIncludingTrailingWhitespace;
        var height = Math.Max(_nameFull.Height, _directoryFull?.Height ?? 0);
        return new Size(Math.Min(Math.Ceiling(width), availableSize.Width), Math.Ceiling(height));
    }

    /// <summary>Builds the layouts shown at <paramref name="width"/>; reused until the width or the content changes.</summary>
    private void Arrange(double width)
    {
        if (width == _shownWidth && _nameShown != null)
            return;
        DisposeShown();
        EnsureFull();
        _shownWidth = width;
        var name = _nameFull!;
        var nameWidth = name.WidthIncludingTrailingWhitespace;
        if (nameWidth <= width)
        {
            _nameShown = name;
            if (_directoryFull == null)
                return;
            var room = width - nameWidth - Gap;
            if (_directoryFull.WidthIncludingTrailingWhitespace <= room)
                _directoryShown = _directoryFull;
            else if (room >= MinimumDirectoryWidth)
                _directoryShown = DirectoryLayout(room);
            return;
        }
        _nameShown = MiddleTrimmed(width);
    }

    /// <summary>The longest "start…end.ext" form of the name that fits, keeping the extension.</summary>
    private TextLayout MiddleTrimmed(double width)
    {
        var dot = _name.LastIndexOf('.');
        var extension = dot > 0 && _name.Length - dot <= 12 ? _name[dot..] : "";
        var stem = _name[..(_name.Length - extension.Length)];
        TextLayout? best = null;
        int low = 0, high = stem.Length - 1;
        while (low <= high)
        {
            var keep = (low + high) / 2;
            var head = (keep + 1) / 2;
            var candidate = NameLayout(string.Concat(stem.AsSpan(0, head), Ellipsis, stem.AsSpan(stem.Length - (keep - head)), extension));
            if (candidate.WidthIncludingTrailingWhitespace <= width)
            {
                best?.Dispose();
                best = candidate;
                low = keep + 1;
            }
            else
            {
                candidate.Dispose();
                high = keep - 1;
            }
        }
        // Nothing fits: the ellipsis and extension, clipped. The control clips to its bounds.
        return best ?? NameLayout(Ellipsis + extension);
    }

    public override void Render(DrawingContext context)
    {
        var bounds = Bounds;
        if (bounds.Width <= 0 || _name.Length == 0)
            return;
        Arrange(bounds.Width);
        var name = _nameShown!;
        var top = Math.Round((bounds.Height - name.Height) / 2);
        name.Draw(context, new Point(0, top));
        if (_directoryShown is { } directory)
        {
            // Baselines aligned: the directory is smaller than the name.
            var left = Math.Round(name.WidthIncludingTrailingWhitespace + Gap);
            directory.Draw(context, new Point(left, top + name.Baseline - directory.Baseline));
        }
    }

    protected override AutomationPeer OnCreateAutomationPeer() => new PathLabelAutomationPeer(this);

    private sealed class PathLabelAutomationPeer(PathLabel owner) : ControlAutomationPeer(owner)
    {
        protected override AutomationControlType GetAutomationControlTypeCore() => AutomationControlType.Text;

        protected override string? GetNameCore() =>
            base.GetNameCore() is { Length: > 0 } name ? name : owner.Path;
    }
}
