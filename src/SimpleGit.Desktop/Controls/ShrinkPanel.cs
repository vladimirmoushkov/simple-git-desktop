using Avalonia;
using Avalonia.Controls;

namespace SimpleGit.Desktop.Controls;

/// <summary>
/// Lays children out in a row at their natural widths and, when the row does not fit, narrows the widest
/// children first so short names stay whole and long ones trim. Used by the title's worktree and branch
/// chips: the sync button and the window controls keep their full width at every window size.
/// </summary>
public sealed class ShrinkPanel : Panel
{
    public static readonly StyledProperty<double> SpacingProperty =
        AvaloniaProperty.Register<ShrinkPanel, double>(nameof(Spacing));

    /// <summary>The narrowest a child becomes before the row overflows.</summary>
    public static readonly StyledProperty<double> MinItemWidthProperty =
        AvaloniaProperty.Register<ShrinkPanel, double>(nameof(MinItemWidth), 72);

    /// <summary>
    /// A child that keeps its natural width when the row is narrowed (a count, a state tag): the other children give up
    /// the room instead.
    /// </summary>
    public static readonly AttachedProperty<bool> KeepWidthProperty =
        AvaloniaProperty.RegisterAttached<ShrinkPanel, Control, bool>("KeepWidth");

    public static bool GetKeepWidth(Control control) => control.GetValue(KeepWidthProperty);
    public static void SetKeepWidth(Control control, bool value) => control.SetValue(KeepWidthProperty, value);

    private double[] _widths = [];
    private double[] _natural = [];

    static ShrinkPanel() => AffectsMeasure<ShrinkPanel>(SpacingProperty, MinItemWidthProperty);

    public double Spacing { get => GetValue(SpacingProperty); set => SetValue(SpacingProperty, value); }
    public double MinItemWidth { get => GetValue(MinItemWidthProperty); set => SetValue(MinItemWidthProperty, value); }

    protected override Size MeasureOverride(Size availableSize)
    {
        var children = Children;
        if (_widths.Length != children.Count)
        {
            _widths = new double[children.Count];
            _natural = new double[children.Count];
        }
        var visible = 0;
        var natural = 0.0;
        for (var index = 0; index < children.Count; index++)
        {
            var child = children[index];
            if (!child.IsVisible)
            {
                _widths[index] = _natural[index] = 0;
                continue;
            }
            child.Measure(new Size(double.PositiveInfinity, availableSize.Height));
            _widths[index] = _natural[index] = child.DesiredSize.Width;
            natural += _widths[index];
            visible++;
        }

        var gaps = Math.Max(0, visible - 1) * Spacing;
        var room = availableSize.Width - gaps;
        if (visible > 0 && !double.IsInfinity(room) && natural > room)
            Distribute(Math.Max(room, 0), visible);

        var height = 0.0;
        var width = gaps;
        for (var index = 0; index < children.Count; index++)
        {
            var child = children[index];
            if (!child.IsVisible)
                continue;
            // Only a narrowed child is measured again at its narrower width. A child at its natural width keeps the
            // unconstrained measure: its next name is then measured without a limit too, so a longer name makes it
            // report a wider size and the row is laid out again. Measured at its old width it could never grow.
            if (_widths[index] < _natural[index])
                child.Measure(new Size(_widths[index], availableSize.Height));
            height = Math.Max(height, child.DesiredSize.Height);
            width += _widths[index];
        }
        return new Size(width, height);
    }

    /// <summary>
    /// Water-filling: children marked <see cref="KeepWidthProperty"/> keep their natural width, and every other child gets
    /// its natural width up to a common cap that makes the row fit.
    /// </summary>
    private void Distribute(double room, int visible)
    {
        var left = room;
        var remaining = visible;
        for (var index = 0; index < _widths.Length; index++)
        {
            if (Children[index] is { IsVisible: true } child && GetKeepWidth(child))
            {
                left -= _widths[index];
                remaining--;
            }
        }
        left = Math.Max(0, left);
        if (remaining == 0)
            return;
        var floor = Math.Min(MinItemWidth, left / remaining);
        var order = new int[_widths.Length];
        for (var index = 0; index < order.Length; index++)
            order[index] = index;
        Array.Sort(order, (a, b) => _widths[a].CompareTo(_widths[b]));

        foreach (var index in order)
        {
            if (!Children[index].IsVisible || GetKeepWidth(Children[index]))
                continue;
            var share = Math.Max(floor, left / remaining);
            var width = Math.Min(_widths[index], share);
            _widths[index] = Math.Floor(width);
            left = Math.Max(0, left - width);
            remaining--;
        }
    }

    protected override Size ArrangeOverride(Size finalSize)
    {
        var x = 0.0;
        var children = Children;
        for (var index = 0; index < children.Count && index < _widths.Length; index++)
        {
            var child = children[index];
            if (!child.IsVisible)
                continue;
            child.Arrange(new Rect(x, 0, _widths[index], finalSize.Height));
            x += _widths[index] + Spacing;
        }
        return finalSize;
    }
}
