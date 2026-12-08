using SimpleGit.Core;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Selectors;
using SimpleGit.Workspace.Shell;
using SimpleGit.Workspace.Threading;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Workspace.Settings;

/// <summary>
/// The settings feature: Settings, commit identities, Repository settings (alias, identity, remotes, authentication),
/// GitHub accounts, the external editor, and what other features call. Owner: settings feature. UI thread.
/// <list type="bullet">
/// <item><see cref="OpenInEditorAsync"/>: opens a file in the editor chosen in Settings (Export patch, Open in editor).</item>
/// <item><see cref="ForgetRepository"/>: clears a removed repository's identity and remote authentication.</item>
/// <item><see cref="AuthenticationFor(string)"/>: the saved mode per remote for fetch, pull, push,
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
        SpeedUp = new SpeedUpFeature(shell.Workspace, () => Discovery.Probe.Os);
        AttachCommands();
    }

    public ToolDiscovery Discovery { get; internal set; }

    /// <summary>"Speed up Git": Git's file monitor and untracked-files cache per repository.</summary>
    public SpeedUpFeature SpeedUp { get; }

    /// <summary>"Check for updates": the setting in Settings and the status-row notice (the shell owns it).</summary>
    public UpdateCheck Updates => _shell.Updates;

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

    /// <summary>New authentication fields bound to this machine's discovery and the Git in use.</summary>
    public AuthenticationFieldsViewModel CreateAuthenticationFields() =>
        new(Ui, Discovery, () => GitPath) { Files = Files };

    /// <summary>The authentication fields as a form field that follows <paramref name="url"/> (clone dialog).</summary>
    public AuthenticationFormField CreateAuthenticationField(TextField? url = null) => new(CreateAuthenticationFields(), url);


    // ------------------------------------------------------------------ Copy diagnostics

    /// <summary>The status-row notice after Copy diagnostics.</summary>
    public const string DiagnosticsCopiedNotice = "Diagnostics copied. Paste them into your bug report.";

    /// <summary>Raised on the UI thread once Copy diagnostics put its text on the clipboard (the open Settings says so).</summary>
    public event Action? DiagnosticsCopied;

    /// <summary>Copies <see cref="CollectDiagnosticsAsync"/>'s text to the clipboard and says so in the status row.</summary>
    public async Task CopyDiagnosticsAsync()
    {
        var text = await CollectDiagnosticsAsync().ConfigureAwait(true);
        await _shell.Platform.Clipboard.SetTextAsync(text).ConfigureAwait(true);
        Operations.ShowNotice(DiagnosticsCopiedNotice);
        DiagnosticsCopied?.Invoke();
    }

    /// <summary>
    /// The text Copy diagnostics copies (<see cref="DiagnosticsReport"/>): versions, edition, OS, runtime, Git and its path,
    /// scale and theme, and for an open repository only counts and switches. Reads only what is loaded or cheap, each
    /// on a worker with a 3-second limit; what could not be read says "unknown".
    /// </summary>
    public async Task<string> CollectDiagnosticsAsync()
    {
        var process = DiagnosticsReport.Process(Updates.Packaged);
        var session = Workspace.Session;
        var gitPath = session?.Git.ExecutablePath ?? GitPath;
        string? gitVersion = null;
        try
        {
            if (await GitAsync().ConfigureAwait(true) is { } git)
            {
                gitPath ??= git.ExecutablePath;
                using var limit = new CancellationTokenSource(DiagnosticsReadLimit);
                gitVersion = await Task.Run(() => git.ReadVersionAsync(limit.Token), limit.Token).ConfigureAwait(true);
            }
        }
        catch (Exception ex) when (ex is OperationCanceledException || OperationTracker.IsReportable(ex))
        {
        }
        var repository = session == null ? null : await ReadRepositoryDiagnosticsAsync(session).ConfigureAwait(true);
        var facts = new DiagnosticsFacts(process.Version, process.Edition, process.Os, process.Runtime, process.Process,
            process.OsArchitecture, gitVersion, gitPath, NonEmpty(Settings.Current.GitPath) != null, _shell.UiScale,
            Theme.Preference, Theme.IsDark, session != null, repository);
        return DiagnosticsReport.Format(facts, Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), Environment.UserName);
    }

    private static readonly TimeSpan DiagnosticsReadLimit = TimeSpan.FromSeconds(3);

    /// <summary>Counts and switches of the open repository: the cached inventory, the index's submodules, the speed-up keys.</summary>
    private async Task<RepositoryDiagnostics> ReadRepositoryDiagnosticsAsync(WorkspaceSession session)
    {
        using var limit = new CancellationTokenSource(DiagnosticsReadLimit);
        int? worktrees = null, remotes = null, submodules = null;
        string? fileMonitor = null, untrackedCache = null;
        try
        {
            var inventory = await Task.Run(() => _shell.Title.ReadInventoryAsync(session, limit.Token), limit.Token).ConfigureAwait(true);
            worktrees = inventory.Worktrees.Count;
            remotes = inventory.Remotes.Count;
        }
        catch (Exception ex) when (ex is OperationCanceledException || OperationTracker.IsReportable(ex))
        {
        }
        try
        {
            submodules = await Task.Run(() => session.Git.ListSubmoduleCheckouts(session.Location)?.Count, limit.Token).ConfigureAwait(true);
        }
        catch (Exception ex) when (ex is OperationCanceledException || OperationTracker.IsReportable(ex))
        {
        }
        if (!session.Location.IsBare)
        {
            try
            {
                var state = await Task.Run(() => session.Git.ReadSpeedUpAsync(session.Location, limit.Token), limit.Token).ConfigureAwait(true);
                fileMonitor = state.CustomFileMonitor ? "a hook"
                    : state.FileMonitorOn ? "on"
                    : state.FileMonitorUnavailable is { Length: > 0 } reason ? $"off ({reason.TrimEnd('.')})"
                    : "off";
                untrackedCache = state.UntrackedCacheOn ? "on" : "off";
            }
            catch (Exception ex) when (ex is OperationCanceledException || OperationTracker.IsReportable(ex))
            {
            }
        }
        return new RepositoryDiagnostics(session.Location.IsBare, worktrees, submodules, remotes, fileMonitor, untrackedCache,
            session.Status.Operation);
    }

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
        _shell.Title.CloseFlyouts();
        var session = Workspace.Session;
        if (entry == null)
        {
            if (session == null)
                return;
            entry = Settings.Current.Recent.FirstOrDefault(item => PathKeys.Same(item.CommonDirectory, session.Location.CommonDirectory))
                    ?? new RecentRepository(session.Location.CommonDirectory, session.MainPath, session.CheckoutPath);
        }
        // The open checkout, or (for a repository that is not open) found behind the open dialog: it opens at once.
        var path = session != null && PathKeys.Same(entry.CommonDirectory, session.Location.CommonDirectory) ? session.CheckoutPath : null;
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

    /// <summary>The app exits: the Git instance this feature made for itself (no checkout open) stops its helpers.</summary>
    public void Shutdown()
    {
        if (_gitInstance is { Git: { IsCompletedSuccessfully: true, Result: { } own } } && !ReferenceEquals(own, Workspace.Session?.Git))
            own.Dispose();
        _gitInstance = null;
    }

    /// <summary>Settings changed the Git executable: reopen the checkout with it.</summary>
    internal void UseGit(string? path)
    {
        _git.Use(path);
        _gitInstance = null;
        _globalIdentity = null;
        Workspace.UseGit(path);
    }

    /// <summary>
    /// After a repository save: the title bar re-reads the remotes (the sync verb follows an added or removed remote) and
    /// the open checkout refreshes if it is that repository and idle (R32).
    /// </summary>
    internal void RepositorySaved(string commonDirectory)
    {
        if (Workspace.Session is not { } session || !PathKeys.Same(session.Location.CommonDirectory, commonDirectory))
            return;
        _shell.Title.RefreshRemotes();
        if (!Workspace.IsOpening && !Operations.IsWriting)
            Workspace.Refresh(background: true);
    }

    // ------------------------------------------------------------------ commands

    private void AttachCommands()
    {
        var commands = _shell.Commands;
        commands[SettingsCommands.OpenSettings].SetHandler(_ => OpenSettingsAsync(), _ => !Dialogs.IsOpen);
        commands[SettingsCommands.EditIdentities].SetHandler(_ => EditIdentitiesAsync());
        commands[SettingsCommands.GitHubAccounts].SetHandler(_ => ShowGitHubAccountsAsync());
        commands[SettingsCommands.CopyDiagnostics].SetHandler(_ => CopyDiagnosticsAsync());
        commands[SettingsCommands.ConfigureRemote].SetHandler(_ => OpenRepositorySettingsAsync(),
            _ => Workspace.HasSession && _repositoryDialog is not { IsClosed: false });
        commands[RepositoryCommands.RepositorySettings].SetHandler(
            parameter => OpenRepositorySettingsAsync((parameter as RepositoryItem)?.Entry ?? parameter as RecentRepository),
            parameter => (parameter is RepositoryItem or RecentRepository || Workspace.HasSession) && _repositoryDialog is not { IsClosed: false });
        // "Open in editor" (comparison.openInEditor) belongs to the history feature; it delegates to OpenInEditorAsync.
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
