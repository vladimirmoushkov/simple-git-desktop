using Avalonia.Controls;
using Avalonia.Markup.Xaml;

namespace GitWorktreeClient.Desktop.Views.Dialogs;

/// <summary>
/// The authentication fields of a remote over <see cref="Workspace.Settings.AuthenticationFieldsViewModel"/>. Reusable:
/// place it with <c>DataContext</c> bound to the view-model (Repository settings and the clone dialog do).
/// </summary>
public sealed partial class AuthenticationFieldsView : UserControl
{
    public AuthenticationFieldsView()
    {
        InitializeComponent();
    }
}
