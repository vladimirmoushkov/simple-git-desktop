namespace GitWorktreeClient.Workspace.Commands;

/// <summary>
/// Settings, remotes, authentication and identities. Owner: settings feature (handlers in
/// <see cref="Settings.SettingsFeature"/>, which also handles <see cref="RepositoryCommands.RepositorySettings"/>).
/// </summary>
public static class SettingsCommands
{
    public const string OpenSettings = "settings.open";
    public const string EditIdentities = "settings.identities";
    public const string GitHubAccounts = "settings.githubAccounts";
    public const string ConfigureRemote = "settings.configureRemote";

    /// <summary>Opens the file of the visible comparison in the editor chosen in Settings.</summary>
    public const string OpenInEditor = "comparison.openInEditor";

    public static void Register(CommandRegistry registry)
    {
        registry.Register(OpenSettings, "Settings", "Settings", "Primary+OemComma", "IconSettings");
        registry.Register(EditIdentities, "Edit identities…", "Edit commit identities", null, "IconUser");
        registry.Register(GitHubAccounts, "GitHub accounts…", "Sign in to GitHub accounts", null, null);
        registry.Register(ConfigureRemote, "Add remote…", "Add or edit a remote", null, null, CommandFlags.NeedsWorkspace);
        registry.Register(OpenInEditor, "Open in editor", "Open the file in the editor chosen in Settings", null, "IconOpenExternal",
            CommandFlags.NeedsWorkspace);
    }
}
