using Avalonia.Controls;
using Avalonia.Markup.Xaml;

namespace GitWorktreeClient.Desktop.Views;

/// <summary>Shown when no repository is open. Owner: shell.</summary>
public sealed partial class WelcomeView : UserControl
{
    public WelcomeView()
    {
        InitializeComponent();
    }

    public Control FocusTarget => AddExistingButton;
}
