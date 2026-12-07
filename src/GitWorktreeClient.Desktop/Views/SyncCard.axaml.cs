using Avalonia.Controls;
using Avalonia.Markup.Xaml;

namespace GitWorktreeClient.Desktop.Views;

/// <summary>
/// Content of the sync button's commits card. All state is in <c>SyncCardViewModel</c>; <see cref="TitleBar"/> shows it
/// in a flyout and forwards the pointer and focus events. Owner: header feature.
/// </summary>
public sealed partial class SyncCard : UserControl
{
    public SyncCard()
    {
        InitializeComponent();
    }
}
