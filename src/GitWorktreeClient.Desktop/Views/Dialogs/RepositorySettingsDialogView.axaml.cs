using Avalonia.Controls;
using Avalonia.Markup.Xaml;
using GitWorktreeClient.Workspace.Settings;

namespace GitWorktreeClient.Desktop.Views.Dialogs;

/// <summary>Body of <see cref="RepositorySettingsDialog"/>; the account list loads when its drop-down opens.</summary>
public sealed partial class RepositorySettingsDialogView : UserControl
{
    public RepositorySettingsDialogView()
    {
        InitializeComponent();
        AccountBox.DropDownOpened += (_, _) => _ = (DataContext as RepositorySettingsDialog)?.LoadAccountsAsync();
    }
}
