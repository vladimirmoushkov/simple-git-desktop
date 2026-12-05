using Avalonia.Controls;
using Avalonia.Markup.Xaml;

namespace GitWorktreeClient.Desktop.Views.Dialogs;

/// <summary>Body of the squash dialog (registered with <see cref="DialogViews"/>). Owner: history feature.</summary>
public sealed partial class SquashDialogView : UserControl
{
    public SquashDialogView() => InitializeComponent();
}
