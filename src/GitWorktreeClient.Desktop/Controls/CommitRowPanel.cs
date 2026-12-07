using Avalonia;
using Avalonia.Controls;

namespace GitWorktreeClient.Desktop.Controls;

/// <summary>
/// The composer's action row: the identity chip (first child) at the left and the Commit button (second child) at the
/// right. The button takes its natural width, at least its <see cref="Layoutable.MinWidth"/> and at most
/// <see cref="MaxButtonShare"/> of the row, so a long branch name trims in the middle; the chip gets the rest, trimming
/// its name first and never narrower than its own <see cref="Layoutable.MinWidth"/> (its avatar and chevron).
/// </summary>
public sealed class CommitRowPanel : Panel
{
    public static readonly StyledProperty<double> SpacingProperty =
        AvaloniaProperty.Register<CommitRowPanel, double>(nameof(Spacing), 8);

    public static readonly StyledProperty<double> MaxButtonShareProperty =
        AvaloniaProperty.Register<CommitRowPanel, double>(nameof(MaxButtonShare), 0.6);

    private double _chip;
    private double _button;

    static CommitRowPanel() => AffectsMeasure<CommitRowPanel>(SpacingProperty, MaxButtonShareProperty);

    public double Spacing { get => GetValue(SpacingProperty); set => SetValue(SpacingProperty, value); }

    /// <summary>The largest part of the row the button takes (0.6: about 60 %).</summary>
    public double MaxButtonShare { get => GetValue(MaxButtonShareProperty); set => SetValue(MaxButtonShareProperty, value); }

    protected override Size MeasureOverride(Size availableSize)
    {
        if (Children.Count < 2)
            return default;
        var chip = Children[0];
        var button = Children[1];
        var unbounded = new Size(double.PositiveInfinity, availableSize.Height);
        chip.Measure(unbounded);
        button.Measure(unbounded);
        var chipNatural = chip.DesiredSize.Width;
        var buttonNatural = button.DesiredSize.Width;
        if (double.IsInfinity(availableSize.Width))
        {
            (_chip, _button) = (chipNatural, buttonNatural);
            return new Size(chipNatural + Spacing + buttonNatural, Math.Max(chip.DesiredSize.Height, button.DesiredSize.Height));
        }

        var width = availableSize.Width;
        // At most the share of the row, and never so wide that the chip loses its avatar and chevron.
        var cap = Math.Min(Math.Floor(width * MaxButtonShare), width - Spacing - chip.MinWidth);
        _button = Math.Max(button.MinWidth, Math.Min(buttonNatural, Math.Floor(cap)));
        _chip = Math.Max(chip.MinWidth, Math.Min(chipNatural, Math.Floor(width - Spacing - _button)));
        if (_button < buttonNatural)
            button.Measure(new Size(_button, availableSize.Height));
        if (_chip < chipNatural)
            chip.Measure(new Size(_chip, availableSize.Height));
        return new Size(Math.Min(width, _chip + Spacing + _button), Math.Max(chip.DesiredSize.Height, button.DesiredSize.Height));
    }

    protected override Size ArrangeOverride(Size finalSize)
    {
        if (Children.Count < 2)
            return finalSize;
        Children[0].Arrange(new Rect(0, 0, _chip, finalSize.Height));
        Children[1].Arrange(new Rect(Math.Max(_chip + Spacing, finalSize.Width - _button), 0, _button, finalSize.Height));
        return finalSize;
    }
}
