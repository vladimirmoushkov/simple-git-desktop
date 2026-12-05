using Avalonia.Controls;
using Avalonia.Markup.Xaml;

namespace GitWorktreeClient.Desktop.Views;

/// <summary>Status row (idle, busy, error). All state is in <c>StatusViewModel</c>. Owner: shell.</summary>
public sealed partial class StatusBar : UserControl
{
    public StatusBar()
    {
        InitializeComponent();
    }
}
