using Avalonia.Controls;
using Avalonia.Markup.Xaml;

namespace GitWorktreeClient.Desktop.Views;

/// <summary>The commit composer. State and commands are in <c>ComposerViewModel</c>. Owner: changes feature.</summary>
public sealed partial class ComposerView : UserControl
{
    public ComposerView()
    {
        InitializeComponent();
    }
}
