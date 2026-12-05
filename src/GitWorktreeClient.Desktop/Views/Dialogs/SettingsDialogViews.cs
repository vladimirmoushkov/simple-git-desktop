using System.Runtime.CompilerServices;
using GitWorktreeClient.Workspace.Settings;

namespace GitWorktreeClient.Desktop.Views.Dialogs;

/// <summary>
/// Registers the settings feature's dialog bodies with <see cref="DialogViews"/> when the assembly loads, so no shared
/// startup file needs a line for them. The identity form uses the generic form template.
/// </summary>
internal static class SettingsDialogViews
{

    [ModuleInitializer]
    internal static void Register()
    {
        DialogViews.Register<SettingsDialog>(() => new SettingsDialogView());
        DialogViews.Register<IdentitiesDialog>(() => new IdentitiesDialogView());
        DialogViews.Register<RepositorySettingsDialog>(() => new RepositorySettingsDialogView());
        DialogViews.Register<GitHubAccountsDialog>(() => new GitHubAccountsDialogView());
        // AuthenticationFormField inside any form dialog (the clone dialog embeds the authentication fields this way).
        DialogViews.RegisterField<AuthenticationFormField>(field => new AuthenticationFieldsView { DataContext = field.Fields });
        // Load the views' XAML once at idle (SettingsFeature calls this after the first checkout opened).
        SettingsFeature.ViewPrewarm = () =>
        {
            _ = new SettingsDialogView();
            _ = new RepositorySettingsDialogView();
            _ = new IdentitiesDialogView();
        };
    }
}
