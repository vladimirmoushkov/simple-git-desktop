using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Dialogs;
using GitWorktreeClient.Workspace.Operations;
using GitWorktreeClient.Workspace.Platform;
using GitWorktreeClient.Workspace.Selectors;
using GitWorktreeClient.Workspace.Shell;
using GitWorktreeClient.Workspace.Threading;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Workspace.Settings;

/// <summary>
/// The settings feature: Settings, commit identities, Repository settings (alias, identity, remotes, authentication),
/// GitHub accounts, the external editor, and what other features call. Owner: settings feature. UI thread.
/// <list type="bullet">
/// <item><see cref="OpenInEditorAsync"/>: opens a file in the editor chosen in Settings (Export patch, Open in editor).</item>
/// <item><see cref="ForgetRepository"/>: clears a removed repository's identity and remote authentication.</item>
/// <item><see cref="AuthenticationFor(string)"/> / <see cref="Route"/>: the saved mode per remote for fetch, pull, push,
/// rewrite and clone.</item>
/// <item><see cref="CreateAuthenticationFields"/>: the reusable authentication fields (the clone dialog embeds them).</item>
/// </list>
/// </summary>
public sealed class SettingsFeature
{
    private readonly ShellViewModel _shell;
    private readonly SavedGitDiscovery _git;
    private Task<ToolCatalog>? _tools;
    private (string? Path, Task<GitRepository?> Git)? _gitInstance;
    private (string? Path, Task<GitIdentity?> Read)? _globalIdentity;
    private RepositorySettingsDialog? _repositoryDialog;

    public SettingsFeature(ShellViewModel shell, SavedGitDiscovery git, ToolDiscovery? discovery = null)
    {
        _shell = shell;
        _git = git;
        Discovery = discovery ?? ToolDiscovery.Current;
        AttachCommands();
    }

    public ToolDiscovery Discovery { get; internal set; }

    /// <summary>Tests and screenshots: replaces the discovery result (for example one that never completes).</summary>
    public void SetTools(Task<ToolCatalog> tools) => _tools = tools;
    public OsFamily Os => Discovery.Probe.Os;
    public SettingsStore Settings => _shell.Settings;
    public DialogService Dialogs => _shell.Dialogs;
    public OperationTracker Operations => _shell.Operations;
    public IUiDispatcher Ui => _shell.Ui;
    public TimeProvider Time => _shell.Time;
    public IThemeService Theme => _shell.Platform.Theme;
    public IFilePicker Files => _shell.Platform.Files;
    public IShellLauncher Shell => _shell.Platform.Shell;
    public WorkspaceController Workspace => _shell.Workspace;

    /// <summary>The Git executable in use (saved in Settings, else discovered); null until discovery ran or when none exists.</summary>
    public string? GitPath => _git.Current ?? NonEmpty(Settings.Current.GitPath);

    /// <summary>Installed Git and editors, discovered once per session on a worker.</summary>
    public Task<ToolCatalog> Tools => _tools ??= Task.Run(Discovery.Discover);

    /// <summary>
    /// Set by the frontend: builds the dialog views once (UI thread, at idle after the first checkout opened) so the
    /// first Settings or Repository settings opens without loading its views.
    /// </summary>
    public static Action? ViewPrewarm { get; set; }

    /// <summary>Starts discovery early (at idle after startup) so Settings has its lists ready.</summary>
    public void Prewarm() => _ = Tools;

    /// <summary>A Git instance for settings work (remote reads, GCM): the open checkout's, or one for <see cref="GitPath"/>.</summary>
    public Task<GitRepository?> GitAsync()
    {
        if (Workspace.Session is { } session)
            return Task.FromResult<GitRepository?>(session.Git);
        var path = GitPath;
        if (_gitInstance is { } cached && cached.Path == path)
            return cached.Git;
        var created = Task.Run(() =>
        {
            var found = path ?? _git.FindGit();
            return found is { } executable && File.Exists(executable) ? new GitRepository(executable) : null;
        });
        _gitInstance = (path, created);
        return created;
    }

    /// <summary>The global Git identity (3 s limit; null when unset or unreadable), read once per Git.</summary>
    public Task<GitIdentity?> GlobalIdentityAsync()
    {
        var path = GitPath;
        if (_globalIdentity is { } cached && cached.Path == path && !cached.Read.IsFaulted)
            return cached.Read;
        var read = ReadGlobalIdentityAsync();
        _globalIdentity = (path, read);
        return read;
    }

    private async Task<GitIdentity?> ReadGlobalIdentityAsync()
    {
        try
        {
            var git = await GitAsync().ConfigureAwait(false);
            if (git == null)
                return null;
            using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(3));
            var identity = await git.GetConfiguredIdentityAsync(null, limit.Token).ConfigureAwait(false);
            return identity.IsComplete ? identity : null;
        }
        catch (Exception ex) when (ex is OperationCanceledException || OperationTracker.IsReportable(ex))
        {
            return null;
        }
    }

    // ------------------------------------------------------------------ APIs for other features

    /// <summary>
    /// Opens <paramref name="file"/> in the editor chosen in Settings (inconsistency 3), else the OS default editor.
    /// </summary>
    public Task OpenInEditorAsync(string file) => Shell is IEditorLauncher editor
        ? editor.OpenInEditorAsync(NonEmpty(Settings.Current.EditorPath), file)
        : Shell.OpenFileAsync(file);

    /// <summary>Clears the repository's saved identity choice and every saved remote authentication. UI thread.</summary>
    public void ForgetRepository(string commonDirectory) => RepositoryPreferences.Forget(Settings, commonDirectory);

    /// <summary>Saved authentication by remote name, for Core's fetch, pull and push.</summary>
    public IReadOnlyDictionary<string, GitAuthentication> AuthenticationFor(string commonDirectory) =>
        RemoteAuthenticationStore.ForRepository(Settings.Current, commonDirectory);

    public GitAuthentication? AuthenticationFor(string commonDirectory, string remote) =>
        RemoteAuthenticationStore.Get(Settings.Current, commonDirectory, remote);

    /// <summary>
    /// The Git instance and Core authentication for one remote command (see <see cref="TransportRoute"/>). Call off the
    /// UI thread when it may create a Git instance (OpenSSH modes on macOS and Linux).
    /// </summary>
    public TransportRoute Route(GitRepository session, GitAuthentication? authentication) =>
        TransportRoute.For(session, GitPath, authentication, Os);

    /// <summary>New authentication fields bound to this machine's discovery and the Git in use.</summary>
    public AuthenticationFieldsViewModel CreateAuthenticationFields() =>
        new(Ui, Discovery, () => GitPath) { Files = Files };

    /// <summary>The authentication fields as a form field that follows <paramref name="url"/> (clone dialog).</summary>
    public AuthenticationFormField CreateAuthenticationField(TextField? url = null) => new(CreateAuthenticationFields(), url);


    // ------------------------------------------------------------------ dialogs

    public Task OpenSettingsAsync() => Dialogs.ShowAsync(new SettingsDialog(this));

    /// <summary>The identities manager on its own: Save writes the profiles at once.</summary>
    public Task EditIdentitiesAsync()
    {
        var profiles = Settings.Current.AuthorProfiles;
        var editor = new IdentityEditor(profiles, CommitIdentities.Detected(Settings.Current, profiles, null));
        var shown = Dialogs.ShowOverAsync(new IdentitiesDialog(this, editor, deferred: false));
        _ = OfferGlobalIdentityAsync(editor);
        return shown;
    }

    /// <summary>Adds the Git global identity to the manager's suggestions when its read completes (the dialog is already open).</summary>
    internal async Task OfferGlobalIdentityAsync(IdentityEditor editor)
    {
        if (await GlobalIdentityAsync().ConfigureAwait(true) is { } global)
            editor.Offer(new DetectedIdentity(global, "Git global configuration"));
    }

    /// <param name="backend">GCM access (tests and screenshots pass a fake; null uses Git's credential-manager).</param>
    public Task ShowGitHubAccountsAsync(IGitHubAccounts? backend = null) => Dialogs.ShowOverAsync(new GitHubAccountsDialog(this, backend));

    /// <summary>
    /// Repository settings for a registered repository (or the open one). One at a time: a second request while it is
    /// open does nothing (inconsistency 17).
    /// </summary>
    public async Task OpenRepositorySettingsAsync(RecentRepository? entry = null)
    {
        if (_repositoryDialog is { IsClosed: false })
            return;
        var session = Workspace.Session;
        if (entry == null)
        {
            if (session == null)
                return;
            entry = Settings.Current.Recent.FirstOrDefault(item => PathKeys.Same(item.CommonDirectory, session.Location.CommonDirectory))
                    ?? new RecentRepository(session.Location.CommonDirectory, session.MainPath, session.CheckoutPath);
        }
        var path = session != null && PathKeys.Same(entry.CommonDirectory, session.Location.CommonDirectory)
            ? session.CheckoutPath
            : await Task.Run(() => Directory.Exists(entry.CheckoutPath) ? entry.CheckoutPath : entry.MainPath).ConfigureAwait(true);
        if (_repositoryDialog is { IsClosed: false })
            return;
        var dialog = _repositoryDialog = new RepositorySettingsDialog(this, entry, path);
        try { await Dialogs.ShowAsync(dialog).ConfigureAwait(true); }
        finally
        {
            if (ReferenceEquals(_repositoryDialog, dialog))
                _repositoryDialog = null;
        }
    }

    /// <summary>The repository dialog that is open, if any (tests and shots).</summary>
    public RepositorySettingsDialog? OpenRepositoryDialog => _repositoryDialog is { IsClosed: false } dialog ? dialog : null;

    /// <summary>Settings changed the Git executable: reopen the checkout with it.</summary>
    internal void UseGit(string? path)
    {
        _git.Use(path);
        _gitInstance = null;
        _globalIdentity = null;
        Workspace.UseGit(path);
    }

    /// <summary>After a repository save: refresh the open checkout if it is that repository and idle (R32).</summary>
    internal void RepositorySaved(string commonDirectory)
    {
        if (Workspace.Session is { } session && PathKeys.Same(session.Location.CommonDirectory, commonDirectory) &&
            !Workspace.IsOpening && !Operations.IsWriting)
            Workspace.Refresh(background: true);
    }

    // ------------------------------------------------------------------ commands

    private void AttachCommands()
    {
        var commands = _shell.Commands;
        commands[SettingsCommands.OpenSettings].SetHandler(_ => OpenSettingsAsync(), _ => !Dialogs.IsOpen);
        commands[SettingsCommands.EditIdentities].SetHandler(_ => EditIdentitiesAsync());
        commands[SettingsCommands.GitHubAccounts].SetHandler(_ => ShowGitHubAccountsAsync());
        commands[SettingsCommands.ConfigureRemote].SetHandler(_ => OpenRepositorySettingsAsync(),
            _ => Workspace.HasSession && _repositoryDialog is not { IsClosed: false });
        commands[RepositoryCommands.RepositorySettings].SetHandler(
            parameter => OpenRepositorySettingsAsync((parameter as RepositoryItem)?.Entry ?? parameter as RecentRepository),
            parameter => (parameter is RepositoryItem or RecentRepository || Workspace.HasSession) && _repositoryDialog is not { IsClosed: false });
        commands[SettingsCommands.OpenInEditor].SetHandler(_ => OpenInEditorAsync(_shell.ActiveFilePath()!),
            _ => _shell.ActiveFilePath() != null, _ => "Select a file");
        foreach (var comparison in new[] { Workspace.Changes.Comparison, Workspace.History.Comparison })
            comparison.PropertyChanged += (_, e) =>
            {
                if (e.PropertyName == nameof(ComparisonWorkflow.Request))
                    commands[SettingsCommands.OpenInEditor].Refresh();
            };
        Workspace.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(WorkspaceController.View))
                commands[SettingsCommands.OpenInEditor].Refresh();
        };
        Dialogs.Changed += () => commands[SettingsCommands.OpenSettings].Refresh();
        Workspace.Opened += PrewarmAfterOpen;
    }

    /// <summary>
    /// After the first checkout is usable, discover tools in the background; with several Git installations or editors
    /// the Settings tooltip says so (R32: "Settings and available tools").
    /// </summary>
    private void PrewarmAfterOpen()
    {
        Workspace.Opened -= PrewarmAfterOpen;
        _ = Task.Run(async () =>
        {
            await Task.Delay(TimeSpan.FromSeconds(2)).ConfigureAwait(false);
            if (ViewPrewarm is { } prewarm)
                Ui.Post(prewarm);
            var catalog = await Tools.ConfigureAwait(false);
            if (catalog.Git.Count > 1 || catalog.Editors.Count > 1)
                Ui.Post(() => _shell.Commands[SettingsCommands.OpenSettings].Description = "Settings and available tools");
        });
    }

    private static string? NonEmpty(string? text) => string.IsNullOrWhiteSpace(text) ? null : text;
}
