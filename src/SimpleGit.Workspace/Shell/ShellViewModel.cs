using System.ComponentModel;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Comparison;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Threading;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Workspace.Shell;

/// <summary>
/// The root view-model of the main window: commands, operations, dialogs, settings and the workspace with its
/// title, status, Changes, composer and History parts. Frontend-neutral; the window is a thin host over it. UI thread.
/// </summary>
public sealed class ShellViewModel : ObservableObject
{
    private readonly Task _settingsLoaded;
    private bool _starting = true;

    public ShellViewModel(IUiDispatcher ui, PlatformServices platform, SettingsStore settings, Task settingsLoaded,
        ComparisonService? comparisons = null, TimeProvider? time = null)
    {
        Ui = ui;
        Platform = platform;
        Settings = settings;
        Time = time ?? TimeProvider.System;
        _settingsLoaded = settingsLoaded;
        Operations = new OperationTracker(ui, Time);
        Commands = new CommandRegistry(OsInfo.Current);
        WorkspaceCommands.Register(Commands);
        RepositoryCommands.Register(Commands);
        ChangesCommands.Register(Commands);
        StashCommands.Register(Commands);
        SubmoduleCommands.Register(Commands);
        HistoryCommands.Register(Commands);
        CherryPickCommands.Register(Commands);
        SettingsCommands.Register(Commands);
        Dialogs = new DialogService(platform.Files);
        var git = new SavedGitDiscovery(platform.Git, settings, settingsLoaded);
        Workspace = new WorkspaceController(ui, git, Operations, settings, settingsLoaded, comparisons, Time, platform.Watcher);
        Title = new TitleBarViewModel(ui, Workspace, Commands, Time);
        Status = new StatusViewModel(Operations, Workspace, Commands);
        // Before the composer: a stopped cherry-pick takes the commit over (CherryPickBanner.OwnsCommit).
        CherryPick = new CherryPickBanner(Workspace);
        Composer = new ComposerViewModel(this);
        StashActions = new StashActions(this);
        SubmoduleActions = new SubmoduleActions(this);

        Commands.SetContext(() => Workspace.HasSession, () => Operations.IsWriting);
        Commands.Failed += (command, exception) =>
        {
            if (OperationTracker.IsReportable(exception))
                Operations.ReportError(exception, command.Label);
            else
                Operations.ReportError(new OperationError($"{command.Label} failed: {exception.Message}", exception.ToString(), command.Label));
        };
        Operations.StateChanged += Commands.RefreshAll;
        Operations.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName is nameof(OperationTracker.Error) or nameof(OperationTracker.Current))
            {
                Commands[WorkspaceCommands.ShowErrorDetails].Refresh();
                Commands[WorkspaceCommands.DismissError].Refresh();
                Commands[WorkspaceCommands.CancelOperation].Refresh();
            }
        };
        Workspace.PropertyChanged += OnWorkspaceChanged;
        Updates = new UpdateCheck(settings, Operations, platform.Shell, ui, Time);
        settings.WriteFailed += problem => Operations.ReportError(new OperationError(problem.Message, problem.Message, "Settings"));
        SettingsFeature = new SettingsFeature(this, git);
        AttachHandlers();
        // History and comparison commands, including the comparison's file commands (history feature).
        HistoryActions.Attach(this);
        // Cherry-pick from History of another branch, the stopped cherry-pick's banner and the conflict tools.
        CherryPickActions.Attach(this);
        ConnectAreas();
    }

    /// <summary>Settings, identities, repository settings, remotes and authentication (settings feature).</summary>
    public SettingsFeature SettingsFeature { get; }

    /// <summary>
    /// "Check for updates" (settings feature). It checks only after the desktop app's own start hands it an HTTP client
    /// (<see cref="UpdateCheck.Enable"/>); tests, self-checks and renders never do.
    /// </summary>
    public UpdateCheck Updates { get; }

    /// <summary>The window's display scale (1.5 at 150 %), set by the window; for Copy diagnostics.</summary>
    public double UiScale { get; set; } = 1;

    public IUiDispatcher Ui { get; }
    public PlatformServices Platform { get; }
    public SettingsStore Settings { get; }
    public TimeProvider Time { get; }
    public OperationTracker Operations { get; }
    public CommandRegistry Commands { get; }
    public DialogService Dialogs { get; }
    public WorkspaceController Workspace { get; }
    public TitleBarViewModel Title { get; }
    public StatusViewModel Status { get; }
    public ComposerViewModel Composer { get; }
    public ChangesWorkflow Changes => Workspace.Changes;
    public HistoryWorkflow History => Workspace.History;

    /// <summary>The repository's stashes (the row under the Changes lists, the stash list and one stash).</summary>
    public StashWorkflow Stashes => Workspace.Stashes;

    /// <summary>Stash, apply and delete (the stash commands).</summary>
    public StashActions StashActions { get; }

    /// <summary>The open checkout's submodules: the Submodules row and list, and a submodule's detail.</summary>
    public SubmodulesWorkflow Submodules => Workspace.SubmoduleList;

    /// <summary>Open, initialize, check out, stage and sync submodules (the submodule commands).</summary>
    public SubmoduleActions SubmoduleActions { get; }

    /// <summary>The banner under the header while a cherry-pick is stopped in the open checkout.</summary>
    public CherryPickBanner CherryPick { get; }

    /// <summary>Nothing is open and nothing is opening: the welcome state replaces the sidebar and comparison.</summary>
    public bool ShowWelcome => !_starting && !Workspace.HasSession && !Workspace.IsOpening;

    public bool ShowWorkspace => Workspace.HasSession;

    /// <summary>The Welcome view's text when no Git was found (<see cref="WorkspaceController.GitMissing"/>).</summary>
    public string GitMissingNotice { get; } = GitRequirement.Notice(OsInfo.Current);

    /// <summary>
    /// Opens <paramref name="path"/>, or the last checkout in the registry that still exists (R32 startup rule),
    /// or shows the welcome state. Also applies the saved theme and reports a settings problem.
    /// </summary>
    public void Start(string? path)
    {
        if (path != null)
        {
            Workspace.Open(path);
            _starting = false;
        }
        _ = StartAfterSettingsAsync(path == null);
    }

    private async Task StartAfterSettingsAsync(bool openRecent)
    {
        await _settingsLoaded.ConfigureAwait(true);
        // The list as loaded, before this start's open adds its checkout: what the one-time speed-up offer counts.
        var listed = Settings.Current.Recent.ToArray();
        Platform.Theme.Preference = Settings.Current.Theme;
        if (Settings.Problem is { } problem)
            Operations.ReportError(new OperationError(problem.Message, problem.PreservedPath is { } preserved
                ? $"{problem.Message}\n\nThe unreadable file was kept as {preserved}." : problem.Message, "Settings"));
        if (openRecent)
        {
            var recent = Settings.Current.Recent.ToArray();
            var existing = await Task.Run(() => recent.Select(entry =>
                    Directory.Exists(entry.CheckoutPath) ? entry.CheckoutPath : Directory.Exists(entry.MainPath) ? entry.MainPath : null)
                .FirstOrDefault(candidate => candidate != null)).ConfigureAwait(true);
            if (existing != null && !Workspace.HasSession && !Workspace.IsOpening)
                Workspace.Open(existing);
        }
        _starting = false;
        RaiseShellState();
        _ = SettingsFeature.SpeedUp.OfferOnceAsync(listed);
        // After the startup open's reads, never in their way; nothing unless the desktop app enabled it.
        Updates.StartAfterStartup(Workspace);
    }

    /// <summary>Remembers window placement and sidebar width (written atomically off the UI thread).</summary>
    public void SaveLayout(WindowPlacement? window, double? sidebarWidth) => Settings.Update(settings =>
    {
        if (window != null)
            settings.Window = window;
        if (sidebarWidth is { } width)
            settings.SidebarWidth = Math.Round(width);
    });

    private void OnWorkspaceChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (e.PropertyName is nameof(WorkspaceController.Session) or nameof(WorkspaceController.IsOpening))
        {
            RaiseShellState();
            Commands.RefreshAll();
        }
    }

    private void RaiseShellState()
    {
        Raise(nameof(ShowWelcome));
        Raise(nameof(ShowWorkspace));
    }

    private void AttachHandlers()
    {
        Commands[WorkspaceCommands.Refresh].SetHandler(_ => Workspace.Refresh(), _ => !Workspace.IsOpening);
        // A bare repository has no working files: Changes is disabled there (PARITY §1) and says why.
        Commands[WorkspaceCommands.ShowChanges].SetHandler(_ => Workspace.SetView(WorkspaceView.Changes),
            _ => Workspace.Session is not { Location.IsBare: true },
            _ => Workspace.Session is { Location.IsBare: true } ? BareHasNoChanges : null);
        Commands[WorkspaceCommands.ShowHistory].SetHandler(_ => Workspace.SetView(WorkspaceView.History));
        // No Git found: the Welcome view's notice (GitMissing) offers the download page and another look.
        Commands[WorkspaceCommands.GetGit].SetHandler(_ => Platform.Shell.OpenUriAsync(GitRequirement.DownloadPage(OsInfo.Current)));
        Commands[WorkspaceCommands.CheckGit].SetHandler(_ => Workspace.Prepare());
        // The app icon in the window's top-left corner: the project's page on GitHub.
        Commands[WorkspaceCommands.OpenProjectPage].SetHandler(_ => Platform.Shell.OpenUriAsync(UpdateCheck.ProjectPage));
        Commands[WorkspaceCommands.OpenFolder].SetHandler(
            _ => Platform.Shell.OpenFolderAsync(Workspace.Session!.CheckoutPath));
        Commands[WorkspaceCommands.OpenTerminal].SetHandler(
            _ => Platform.Shell.OpenTerminalAsync(Workspace.Session!.CheckoutPath));
        Commands[WorkspaceCommands.CancelOperation].SetHandler(_ => Operations.Cancel(),
            _ => Operations.Current?.CanCancel == true, _ => "Nothing to cancel");
        Commands[WorkspaceCommands.ShowErrorDetails].SetHandler(_ => ShowErrorDetailsAsync(), _ => Operations.HasError);
        Commands[WorkspaceCommands.DismissError].SetHandler(_ => Operations.DismissError(), _ => Operations.HasError);

        // Title bar: repository registry, worktrees, branches and sync (header feature).
        Title.AttachActions(Dialogs, Platform, SettingsFeature);
        // The comparison's file commands and the commit commands belong to the history area (HistoryActions).
    }

    /// <summary>
    /// The seams between areas: the clone dialog's authentication comes from the settings area; removing a repository
    /// drops the composer's drafts of its checkouts.
    /// </summary>
    private void ConnectAreas()
    {
        Title.AuthenticationChoice = url => new SettingsAuthenticationChoice(SettingsFeature.CreateAuthenticationField(url));
        Title.RepositoryRemoved += Composer.ForgetRepository;
    }

    /// <summary>Full path of the file in the visible comparison, or null.</summary>
    public string? ActiveFilePath()
    {
        var comparison = Workspace.ActiveComparison;
        return comparison.Request is { } request && Workspace.HasSession
            ? Path.GetFullPath(Path.Combine(request.Directory, request.Path))
            : null;
    }

    // ------------------------------------------------------------------ refresh when the window comes back

    private ITimer? _activationRefresh;
    private bool _wasDeactivated;

    /// <summary>The window lost activation: the next activation refreshes (R32's focus refresh).</summary>
    public void WindowDeactivated() => _wasDeactivated = true;

    /// <summary>
    /// The window was activated again: after 500 ms (so a quick Alt+Tab does not read twice) the open checkout is
    /// re-read as background work, which never clears an error that is shown (inconsistency 2), unless the file watcher
    /// and the repository's stamps show that nothing changed since the last read (<see cref="WorkspaceController.RefreshIfChanged"/>).
    /// </summary>
    public void WindowActivated()
    {
        if (!_wasDeactivated)
            return;
        _wasDeactivated = false;
        _activationRefresh?.Dispose();
        _activationRefresh = Time.CreateTimer(_ => Ui.Post(() =>
        {
            if (!Dialogs.IsOpen && !Operations.IsWriting && Workspace.HasSession && !Workspace.IsOpening)
                Workspace.RefreshIfChanged();
        }), null, TimeSpan.FromMilliseconds(500), Timeout.InfiniteTimeSpan);
    }

    /// <summary>
    /// The window is closing for good: drafts are written, and every Git instance stops its helper processes and closes
    /// its repository handles (Core's <see cref="Core.GitRepository.Dispose"/>).
    /// </summary>
    /// <summary>The Changes tab's tooltip in a bare repository.</summary>
    public const string BareHasNoChanges = "A bare repository has no working files";

    public void Shutdown()
    {
        Composer.Drafts.Flush();
        Updates.Dispose();
        SettingsFeature.Shutdown();
        Workspace.Dispose();
    }

    public Task ShowErrorDetailsAsync()
    {
        if (Operations.Error is not { } error)
            return Task.CompletedTask;
        return Dialogs.ShowMessageAsync(error.Operation is { Length: > 0 } operation ? operation.TrimEnd('…') : "Operation details",
            error.Summary, error.Details, isError: true);
    }
}
