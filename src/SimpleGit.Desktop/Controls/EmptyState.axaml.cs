using Avalonia.Controls;
using Avalonia.Markup.Xaml;

namespace SimpleGit.Desktop.Controls;

/// <summary>Centered empty, loading or error message bound to a <c>ViewState</c> (set it as DataContext).</summary>
public sealed partial class EmptyState : UserControl
{
    public EmptyState()
    {
        InitializeComponent();
    }
}
