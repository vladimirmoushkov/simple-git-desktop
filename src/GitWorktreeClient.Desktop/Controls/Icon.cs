using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.Documents;
using Avalonia.Media;

namespace GitWorktreeClient.Desktop.Controls;

/// <summary>
/// Draws one outline icon from Theme/Icons.axaml. The geometry is on a 24-unit grid and is stroked
/// in the inherited text color, so an icon always matches the label beside it and stays sharp at
/// every display scale.
/// </summary>
public sealed class Icon : Control
{
    private const double Grid = 24;

    public static readonly StyledProperty<Geometry?> DataProperty =
        AvaloniaProperty.Register<Icon, Geometry?>(nameof(Data));

    public static readonly StyledProperty<IBrush?> ForegroundProperty =
        TextElement.ForegroundProperty.AddOwner<Icon>();

    public static readonly StyledProperty<double> SizeProperty =
        AvaloniaProperty.Register<Icon, double>(nameof(Size), 16);

    /// <summary>Stroke width in grid units. 2 gives 1.33 px at the default 16 px size.</summary>
    public static readonly StyledProperty<double> StrokeProperty =
        AvaloniaProperty.Register<Icon, double>(nameof(Stroke), 2);

    /// <summary>Resource key of the geometry (e.g. <c>IconFetch</c>), for icons that come from view-models.</summary>
    public static readonly StyledProperty<string?> IconKeyProperty =
        AvaloniaProperty.Register<Icon, string?>(nameof(IconKey));

    private Pen? _pen;

    static Icon()
    {
        AffectsRender<Icon>(DataProperty, ForegroundProperty, StrokeProperty);
        AffectsMeasure<Icon>(SizeProperty);
        IsHitTestVisibleProperty.OverrideDefaultValue<Icon>(false);
    }

    public Geometry? Data
    {
        get => GetValue(DataProperty);
        set => SetValue(DataProperty, value);
    }

    public string? IconKey
    {
        get => GetValue(IconKeyProperty);
        set => SetValue(IconKeyProperty, value);
    }

    public IBrush? Foreground
    {
        get => GetValue(ForegroundProperty);
        set => SetValue(ForegroundProperty, value);
    }

    public double Size
    {
        get => GetValue(SizeProperty);
        set => SetValue(SizeProperty, value);
    }

    public double Stroke
    {
        get => GetValue(StrokeProperty);
        set => SetValue(StrokeProperty, value);
    }

    protected override Size MeasureOverride(Size availableSize) => new(Size, Size);

    protected override void OnPropertyChanged(AvaloniaPropertyChangedEventArgs change)
    {
        base.OnPropertyChanged(change);
        if (change.Property == ForegroundProperty || change.Property == StrokeProperty)
            _pen = null;
        else if (change.Property == IconKeyProperty)
            ResolveKey();
    }

    protected override void OnAttachedToLogicalTree(Avalonia.LogicalTree.LogicalTreeAttachmentEventArgs e)
    {
        base.OnAttachedToLogicalTree(e);
        ResolveKey();
    }

    private void ResolveKey()
    {
        if (IconKey is { Length: > 0 } key)
            Data = this.TryFindResource(key, out var value) && value is Geometry geometry ? geometry
                : Application.Current?.TryFindResource(key, out var global) == true ? global as Geometry : null;
    }

    public override void Render(DrawingContext context)
    {
        if (Data is not { } data || Foreground is not { } brush)
            return;

        var side = Math.Min(Bounds.Width, Bounds.Height);
        if (side <= 0)
            return;

        _pen ??= new Pen(brush, Stroke, lineCap: PenLineCap.Round, lineJoin: PenLineJoin.Round);
        var scale = side / Grid;
        var offset = new Vector((Bounds.Width - side) / 2, (Bounds.Height - side) / 2);
        using (context.PushTransform(Matrix.CreateScale(scale, scale) * Matrix.CreateTranslation(offset)))
            context.DrawGeometry(null, _pen, data);
    }
}
