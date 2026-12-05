using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Interactivity;
using Avalonia.Markup.Xaml;
using GitWorktreeClient.Workspace.Settings;

namespace GitWorktreeClient.Desktop.Views.Dialogs;

/// <summary>Body of <see cref="IdentitiesDialog"/>: double-click or Enter on a profile edits it, Delete removes it.</summary>
public sealed partial class IdentitiesDialogView : UserControl
{
    public IdentitiesDialogView()
    {
        InitializeComponent();
        Profiles.DoubleTapped += (_, e) =>
        {
            if (e.Source is Control { DataContext: IdentityEntry entry })
                _ = Dialog?.EditAsync(entry);
        };
        Profiles.KeyDown += (_, e) =>
        {
            if (Dialog?.Editor.Selected is not { } entry || e.KeyModifiers != KeyModifiers.None)
                return;
            if (e.Key == Key.Enter)
            {
                e.Handled = true;
                _ = Dialog.EditAsync(entry);
            }
            else if (e.Key == Key.Delete)
            {
                e.Handled = true;
                _ = Dialog.RemoveAsync(entry);
            }
        };
    }

    private IdentitiesDialog? Dialog => DataContext as IdentitiesDialog;

    private void OnEdit(object? sender, RoutedEventArgs e) => _ = Dialog?.EditAsync(null);

    private void OnRemove(object? sender, RoutedEventArgs e) => _ = Dialog?.RemoveAsync(null);

    private void OnAddSuggestion(object? sender, RoutedEventArgs e)
    {
        if (sender is Control { DataContext: DetectedIdentity suggestion })
            Dialog?.AddSuggestion(suggestion);
    }
}
