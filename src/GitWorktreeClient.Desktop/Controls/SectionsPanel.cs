using Avalonia;
using Avalonia.Controls;

namespace GitWorktreeClient.Desktop.Controls;

/// <summary>
/// Stacks section headers and lists vertically like one column, but gives each list a bounded height so it keeps
/// its own virtualization: short lists take their natural height (the next header follows right after them); when
/// the content is taller than the panel, the lists share the space (the last list gets at most 45% unless the
/// others need less). Children marked <see cref="FillProperty"/> are the lists; the rest are measured naturally.
/// </summary>
public sealed class SectionsPanel : Panel
{
    public static readonly AttachedProperty<bool> FillProperty =
        AvaloniaProperty.RegisterAttached<SectionsPanel, Control, bool>("Fill");

    public static bool GetFill(Control control) => control.GetValue(FillProperty);
    public static void SetFill(Control control, bool value) => control.SetValue(FillProperty, value);

    static SectionsPanel()
    {
        AffectsParentMeasure<SectionsPanel>(FillProperty);
    }

    protected override Size MeasureOverride(Size availableSize)
    {
        var width = availableSize.Width;
        double fixedHeight = 0, desiredWidth = 0;
        var lists = new List<Control>(2);
        foreach (var child in Children)
        {
            if (!child.IsVisible)
                continue;
            if (GetFill(child))
            {
                lists.Add(child);
                continue;
            }
            child.Measure(new Size(width, double.PositiveInfinity));
            fixedHeight += child.DesiredSize.Height;
            desiredWidth = Math.Max(desiredWidth, child.DesiredSize.Width);
        }

        var remaining = double.IsInfinity(availableSize.Height) ? double.PositiveInfinity : Math.Max(0, availableSize.Height - fixedHeight);
        double listsHeight = 0;
        if (lists.Count == 1)
        {
            lists[0].Measure(new Size(width, remaining));
            listsHeight = lists[0].DesiredSize.Height;
        }
        else if (lists.Count > 1)
        {
            // The last list first, capped, then the others share the rest; give the last list back what they leave.
            var last = lists[^1];
            var cap = double.IsInfinity(remaining) ? remaining : remaining * 0.45;
            last.Measure(new Size(width, cap));
            var others = remaining - last.DesiredSize.Height;
            double othersHeight = 0;
            for (var index = 0; index < lists.Count - 1; index++)
            {
                var share = double.IsInfinity(others) ? others : Math.Max(0, others - othersHeight) / (lists.Count - 1 - index);
                lists[index].Measure(new Size(width, share));
                othersHeight += lists[index].DesiredSize.Height;
            }
            if (!double.IsInfinity(remaining) && othersHeight + last.DesiredSize.Height < remaining)
                last.Measure(new Size(width, remaining - othersHeight));
            listsHeight = othersHeight + last.DesiredSize.Height;
        }
        foreach (var list in lists)
            desiredWidth = Math.Max(desiredWidth, list.DesiredSize.Width);
        return new Size(desiredWidth, fixedHeight + listsHeight);
    }

    protected override Size ArrangeOverride(Size finalSize)
    {
        double y = 0;
        foreach (var child in Children)
        {
            if (!child.IsVisible)
                continue;
            var height = child.DesiredSize.Height;
            child.Arrange(new Rect(0, y, finalSize.Width, height));
            y += height;
        }
        return finalSize;
    }
}
