using System.Windows;
using System.Windows.Controls;

namespace GitWorktreeClient.App;

public sealed class HeaderPicker : ComboBox
{
    public static readonly DependencyProperty ActionsProperty =
        DependencyProperty.Register(nameof(Actions), typeof(object), typeof(HeaderPicker));

    public object? Actions
    {
        get => GetValue(ActionsProperty);
        set => SetValue(ActionsProperty, value);
    }
}
