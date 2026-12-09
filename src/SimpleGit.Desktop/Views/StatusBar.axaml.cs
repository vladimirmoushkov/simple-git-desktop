using Avalonia.Controls;
using Avalonia.Markup.Xaml;

namespace SimpleGit.Desktop.Views;

/// <summary>Status row (idle, busy, error). All state is in <c>StatusViewModel</c>. Owner: shell.</summary>
public sealed partial class StatusBar : UserControl
{
    public StatusBar()
    {
        InitializeComponent();
    }

    /// <summary>Width of the location column (the path, the folder and the terminal): follows the sidebar, like the
    /// repository chip above it.</summary>
    public double SidebarWidth
    {
        get => Live.ColumnDefinitions[0].Width.Value;
        set => Live.ColumnDefinitions[0].Width = new GridLength(value);
    }
}
