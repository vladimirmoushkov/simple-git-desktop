using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Text;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Threading;
using GitWorktreeClient.Core;

namespace GitWorktreeClient.App;

public partial class MainWindow : Window
{
    private readonly SettingsStore _store = new();
    private ClientSettings _settings = new();
    private readonly Task<ClientSettings> _startupSettings;
    private readonly string? _startupPath;
    private readonly Task<(string? Preference, string? Detected, GitRepository? Repository)> _gitOnStartup;
    private string? _detectedGit;
    private readonly DispatcherTimer _focusRefresh;
    private sealed record CommitDraft(string Text, long Revision);
    private readonly Dictionary<string, CommitDraft> _drafts = new(StringComparer.OrdinalIgnoreCase);
    private long _draftRevision;
    private long _nextDraftRevision;
    private GitRepository? _git;
    private RepositoryLocation? _repository;
    private IReadOnlyList<Worktree> _worktrees = [];
    private IReadOnlyList<BranchReference> _branches = [];
    private IReadOnlyList<string> _remotes = [];
    private RepositoryStatus? _status;
    private CancellationTokenSource? _openRead;
    private CancellationTokenSource? _refreshRead;
    private CancellationTokenSource? _inventoryRead;
    private bool _updating;
    private bool _writing;
    private bool _loaded;
    private bool _settingsReady;
    private bool _closed;
    private bool _hasStaged;
    private string? _error;
    private Task _settingsSave = Task.CompletedTask;

    public MainWindow() : this(null) { }

    internal MainWindow(string? startupPath)
    {
        _startupPath = startupPath;
        _startupSettings = Task.Run(_store.Read);
        _gitOnStartup = Task.Run(async () =>
        {
            var preferredGit = (await _startupSettings.ConfigureAwait(false)).GitPath;
            var detected = string.IsNullOrWhiteSpace(preferredGit) ? GitRepository.FindGit() : null;
            return (preferredGit, detected, CreateGit(detected ?? preferredGit));
        });
        _focusRefresh = new DispatcherTimer(DispatcherPriority.Background) { Interval = TimeSpan.FromMilliseconds(500) };
        _focusRefresh.Tick += async (_, _) =>
        {
            _focusRefresh.Stop();
            if (_repository != null && !_writing && _openRead == null && _refreshRead == null)
                await RefreshWorkspaceAsync(refreshWorktrees: true, deferInventory: true);
        };
        StartStartupDiscovery();
        InitializeWorkspace();
    }

    private void InitializeWorkspace()
    {
        (Application.Current as App)?.InitializeWorkspaceTheme();
        InitializeComponent();
        ConstrainSidebar(Width);
        InitializeInteractions();
        CommitFilterTimer.Tick += (_, _) =>
        {
            CommitFilterTimer.Stop();
            ShowFilteredFiles();
        };
        UpdateControls();
    }

    internal async Task LoadWorkspaceAsync()
    {
        if (_loaded)
            return;
        _loaded = true;
        var settings = await _startupSettings;
        if (_closed)
            return;
        _settings = settings;
        _settingsReady = true;
        BindRecent(null);
        await UseStartupGitAsync();
        if (_closed)
            return;
        UpdateControls();
        if (_git == null)
        {
            if (TakeStartupDiscovery() is { } unused)
                await StopStartupDiscoveryAsync(unused);
            SetFooter("Git for Windows is required. Choose git.exe in Settings.");
            return;
        }

        if (_repository != null || _openRead != null)
            return;

        if (TakeStartupDiscovery() is { } startup)
        {
            var hint = _startupPath is { Length: > 0 } ? _startupPath : _settings.Recent.FirstOrDefault()?.CheckoutPath;
            if (hint == null)
                await StopStartupDiscoveryAsync(startup);
            else
                await OpenWorkspaceAsync(hint, resetTab: true, startup);
        }
        else if (_startupPath is { Length: > 0 })
            await OpenPathAsync(_startupPath, resetTab: true);
        else
        {
            var recent = _settings.Recent.ToArray();
            var last = await Task.Run(() => FindStartupCheckout(null, recent));
            if (last != null && !_closed && _repository == null && _openRead == null)
                await OpenPathAsync(last, resetTab: true);
        }
        if (!_closed && _repository == null && _openRead == null && _error == null)
            SetFooter("Ready");
    }

    private void OnActivated(object sender, EventArgs e)
    {
        if (!_loaded || _repository == null)
            return;
        _focusRefresh.Stop();
        _focusRefresh.Start();
    }

    private void OnClosing(object? sender, CancelEventArgs e)
    {
        if (FinishStartupReadBeforeClosing(e))
            return;
        if (_writing)
        {
            e.Cancel = true;
            SetFooter("A Git operation is running. Close this window once it finishes.");
            return;
        }
        if (!_settingsSave.IsCompleted)
        {
            e.Cancel = true;
            _ = CloseAfterSettingsAsync(_settingsSave);
            return;
        }

        _closed = true;
        _focusRefresh.Stop();
        CommitFilterTimer.Stop();
        HistorySearchTimer.Stop();
        _syncHoldTimer.Stop();
        _progressDelay.Stop();
        Cancel(_openRead);
        Cancel(_refreshRead);
        Cancel(_inventoryRead);
        Cancel(_authorRead);
        Cancel(_revisionRead);
        ResetPendingCommit();
        ResetHistory();
        ResetPatch(ChangesPatchHost, "");
        ResetPatch(HistoryPatchHost, "");
    }

    private string? GitExecutablePath => string.IsNullOrWhiteSpace(_settings.GitPath)
        ? _tools.Git.FirstOrDefault() ?? _detectedGit : _settings.GitPath;

    private async Task UseStartupGitAsync()
    {
        var result = await _gitOnStartup;
        if (!_closed && _settings.GitPath == result.Preference)
        {
            _detectedGit = result.Detected;
            _git ??= result.Repository;
        }
    }

    private static GitRepository? CreateGit(string? executable) =>
        executable != null && Path.IsPathFullyQualified(executable) && File.Exists(executable) ? new GitRepository(executable) : null;

    private void SetGit() => _git = CreateGit(GitExecutablePath);

    private void OnOpenMenu(object sender, RoutedEventArgs e)
    {
        if (sender is Button { ContextMenu: { } menu } button)
        {
            menu.PlacementTarget = button;
            menu.IsOpen = true;
        }
    }

    private async void OnOpen(object sender, RoutedEventArgs e)
    {
        RegistryOpen = false;
        if (!await CheckGitAsync())
            return;
        var path = ClientDialogs.SelectFolder(this, "Open a repository or worktree", _repository?.WorktreePath);
        if (path != null)
            await OpenPathAsync(path, resetTab: true);
    }

    private async void OnInitialize(object sender, RoutedEventArgs e)
    {
        RegistryOpen = false;
        if (_writing || !await CheckGitAsync())
            return;
        var path = ClientDialogs.SelectFolder(this, "Choose a folder for the Git repository");
        if (path == null)
            return;

        if (Directory.Exists(Path.Combine(path, ".git")) || File.Exists(Path.Combine(path, ".git")))
        {
            await OpenPathAsync(path, resetTab: true);
            return;
        }

        await RunWriteAsync("Initializing repository", "Repository initialized",
            () => _git!.InitializeAsync(path), () => OpenPathAsync(path, resetTab: true));
    }

    private async void OnClone(object sender, RoutedEventArgs e)
    {
        RegistryOpen = false;
        if (_writing || !await CheckGitAsync())
            return;
        var authenticationFields = new RemoteAuthenticationFields(GitExecutablePath);
        var fields = ClientDialogs.PromptWithContent(this, "Clone repository", "",
            "Clone", authenticationFields, new FormField("Repository _URL"),
            new FormField("_Destination folder", Browse: BrowseFor.Folder));
        if (fields == null)
            return;
        if (fields.Any(string.IsNullOrWhiteSpace))
        {
            SetFooter("Enter the repository URL and destination folder.");
            return;
        }
        using var cancellation = new CancellationTokenSource();
        var git = _git!;
        var authentication = authenticationFields.Authentication;
        await RunWriteAsync("Cloning repository", "Repository cloned",
            async () =>
            {
                var location = await git.CloneAsync(fields[0], fields[1], cancellation.Token, authentication);
                if (authentication == null)
                    return;
                var remotes = await git.ListRemotesAsync(location);
                var remote = remotes.Contains("origin") ? "origin" : remotes.FirstOrDefault();
                if (remote != null)
                    SaveRemoteAuthentication(location.CommonDirectory, remote, authentication);
            }, () => OpenPathAsync(fields[1], resetTab: true), cancellation);
    }

    private async void OnWorktreeSelected(object sender, SelectionChangedEventArgs e)
    {
        if (_updating || WorktreePicker.SelectedItem is not Worktree worktree ||
            SamePath(worktree.Path, _repository?.CommandDirectory))
            return;
        await OpenPathAsync(worktree.Path);
    }

    private Task OpenPathAsync(string path, bool resetTab = false)
    {
        if (TakeStartupDiscovery() is { } startup)
            _ = StopStartupDiscoveryAsync(startup);
        return OpenWorkspaceAsync(path, resetTab);
    }

    private async Task OpenWorkspaceAsync(string path, bool resetTab, StartupDiscovery? startup = null)
    {
        if (_git == null || _closed)
        {
            if (startup != null)
                await StopStartupDiscoveryAsync(startup);
            return;
        }

        Cancel(_openRead);
        Cancel(_refreshRead);
        Cancel(_inventoryRead);
        var read = startup?.Cancellation ?? new CancellationTokenSource();
        _openRead = read;
        _openActivity = $"Opening {Path.GetFileName(Path.TrimEndingDirectorySeparator(path))}…";
        UpdateControls();
        DiscoveredCheckout? early = null;
        try
        {
            var git = _git;
            early = startup != null ? await startup.Read : null;
            if (read.IsCancellationRequested || startup != null && early == null)
                return;
            var useEarly = early != null && ReferenceEquals(early.Git, git);
            var target = useEarly
                ? early!.Location : await git.OpenAsync(early?.Path ?? path, read.Token);
            if (read.IsCancellationRequested)
                return;

            var previous = _repository;
            if (previous != null && !_updating)
                _drafts[previous.GitDirectory] = CaptureDraft();

            _repository = target;
            _historyReadCanceled = false;
            _openingPreview = target;
            ResetPendingCommit();
            UpdateAuthorCaption();
            if (!SamePath(previous?.CommonDirectory, target.CommonDirectory))
                _worktrees = [];
            _status = null;
            _hasStaged = false;
            _branches = [];
            _remotes = [];
            _updating = true;
            try
            {
                BindWorktrees();
                BindBranchPicker();
                UnstagedChangesList.ItemsSource = null;
                StagedChangesList.ItemsSource = null;
                ShowStagingPane(false);
                ResetPatch(ChangesPatchHost, "Select a changed file");
                var draft = _drafts.GetValueOrDefault(target.GitDirectory);
                _draftRevision = draft?.Revision ?? 0;
                CommitMessageBox.Text = draft?.Text ?? "";
                if (resetTab || target.WorktreePath == null && WorkspaceTabs.SelectedItem == ChangesTab)
                    WorkspaceTabs.SelectedItem = target.WorktreePath != null ? ChangesTab : HistoryTab;
            }
            finally { _updating = false; }

            UnstagedHeading.Text = "Unstaged";
            StagedHeading.Text = "Staged";
            ChangesTab.IsEnabled = target.WorktreePath != null;
            WorkspaceTabs.Visibility = Visibility.Visible;
            PreviewArea.Visibility = Visibility.Visible;
            WorkspaceDivider.Visibility = Visibility.Visible;
            Welcome.Visibility = Visibility.Collapsed;
            RepositoryCommands.Visibility = Visibility.Visible;
            WorktreeControls.Visibility = Visibility.Visible;
            var registered = _settings.Recent.FirstOrDefault(entry => SamePath(entry.CommonDirectory, target.CommonDirectory));
            var caption = registered?.Caption ?? Path.GetFileName(Path.TrimEndingDirectorySeparator(target.CommandDirectory));
            RepositoryCaption.Text = caption;
            RepositoryPicker.ToolTip = $"Open or manage repositories\n{registered?.MainPath ?? target.CommandDirectory}";
            Title = $"{Path.GetFileName(Path.TrimEndingDirectorySeparator(registered?.MainPath ?? target.CommandDirectory))} · Git Worktree Client";
            ResetHistory();
            if (registered != null || SamePath(target.CommonDirectory, target.GitDirectory))
                RememberRepository(target);
            if (ReferenceEquals(_openRead, read))
                _openRead = null;
            UpdateControls();
            await RefreshWorkspaceAsync(refreshWorktrees: true, deferInventory: true, refreshAuthor: true,
                firstStatus: useEarly ? early!.Status : null, startupRead: useEarly ? read : null);
        }
        catch (OperationCanceledException) { }
        catch (Exception ex) when (IsWorkflowError(ex))
        {
            if (!read.IsCancellationRequested)
            {
                BindRecent(_repository?.CommonDirectory);
                WithUpdate(BindWorktrees);
                ReportError(ex);
            }
        }
        finally
        {
            if (ReferenceEquals(_openRead, read))
                _openRead = null;
            if (early != null && !early.Status.IsCompletedSuccessfully)
            {
                try
                {
                    await read.CancelAsync();
                    await early.Status;
                }
                catch (Exception ex) when (ex is OperationCanceledException || IsWorkflowError(ex)) { }
            }
            read.Dispose();
            UpdateControls();
        }
    }

    private void RememberRepository(RepositoryLocation target)
    {
        var existing = _settings.Recent.FirstOrDefault(entry => SamePath(entry.CommonDirectory, target.CommonDirectory));
        var main = _worktrees.FirstOrDefault()?.Path ?? existing?.MainPath ?? target.CommandDirectory;
        var updated = new RecentRepository(target.CommonDirectory, main, target.CommandDirectory, existing?.Alias);
        if (_settings.Recent.Count > 0 && _settings.Recent[0] == updated)
            return;
        _settings.Recent.RemoveAll(entry => SamePath(entry.CommonDirectory, target.CommonDirectory));
        _settings.Recent.Insert(0, updated);
        if (_settings.Recent.Count > 20)
            _settings.Recent.RemoveAt(20);
        BindRecent(target.CommonDirectory);
        Title = $"{Path.GetFileName(Path.TrimEndingDirectorySeparator(main))} · Git Worktree Client";
        SaveSettings();
    }

    private void BindRecent(string? commonDirectory)
    {
        RepositoriesList.ItemsSource = _settings.Recent.ToArray();
        EmptyRepositories.Visibility = _settings.Recent.Count == 0 ? Visibility.Visible : Visibility.Collapsed;
        var current = _settings.Recent.FirstOrDefault(entry => SamePath(entry.CommonDirectory, commonDirectory));
        RepositoryCaption.Text = current?.Caption ?? "Open a repository";
        RepositoryPicker.ToolTip = current == null ? "Open or manage repositories"
            : $"Open or manage repositories\n{current.MainPath}";
    }

    private void BindWorktrees()
    {
        if (WorktreePicker.ItemsSource is not IReadOnlyList<Worktree> existing || !existing.SequenceEqual(_worktrees))
            WorktreePicker.ItemsSource = _worktrees;
        var active = WorktreePicker.Items.OfType<Worktree>()
            .FirstOrDefault(item => SamePath(item.Path, _repository?.CommandDirectory));
        WorktreePicker.SelectedItem = active;
        WorktreePicker.ToolTip = active == null ? "Choose or manage a worktree"
            : $"Choose or manage a worktree\n{active.Path}\n{active.Reference} · {active.State} worktree";
    }

    private Task RefreshAsync(bool refreshWorktrees = true) => RefreshWorkspaceAsync(refreshWorktrees);

    private async Task RefreshWorkspaceAsync(bool refreshWorktrees, bool deferInventory = false, bool refreshAuthor = false,
        Task<RepositoryStatus>? firstStatus = null, CancellationTokenSource? startupRead = null)
    {
        if (_repository is not { } target || _git is not { } git || _closed)
            return;

        Cancel(_refreshRead);
        Cancel(_inventoryRead);
        (ChangesPatchHost.Content as PatchView)?.InvalidatePreviews();
        (HistoryPatchHost.Content as PatchView)?.InvalidatePreviews();
        var read = startupRead ?? new CancellationTokenSource();
        _refreshRead = read;
        var getStatus = firstStatus ?? git.ReadWorkspaceStatusAsync(target, read.Token);
        var originalHead = _status?.Head;
        var originalDiff = WorkspaceTabs.SelectedItem == ChangesTab ? SelectedChangeDiff() : null;
        var compare = originalDiff != null && ChangesPatchHost.Content is PatchView ? new TaskCompletionSource<bool>(
            TaskCreationOptions.RunContinuationsAsynchronously) : null;
        var patch = compare != null && ChangesPatchHost.Content is PatchView view
            ? view.RefreshAlongsideStatusAsync(git, target, originalDiff!, compare.Task, read.Token) : null;
        var inventory = deferInventory ? null : ReadInventoryAsync(git, target, refreshWorktrees, read.Token);
        Task? preview = null;
        UpdateProgress();
        try
        {
            var status = await getStatus;
            if (firstStatus == null)
                await Dispatcher.Yield(DispatcherPriority.Background);
            if (read.IsCancellationRequested || !ReferenceEquals(_repository, target) || !ReferenceEquals(_git, git))
                return;
            _status = status;
            _hasStaged = status.Changes.Any(item => item.IsStaged);
            WithUpdate(() =>
            {
                BindBranchPicker();
                ApplyChanges(status.Changes);
            });
            if (_historyTip != null && _historyTip != _status.Head)
                ResetHistory();
            var openingHistory = OpenInitialComparison(target, status);
            UpdateControls();
            if (_status.Operation != null)
                SetFooter($"{_status.Operation}. Continue in Terminal.");
            else if (!_writing)
                SetFooter(target.CommandDirectory);

            var showChanges = WorkspaceTabs.SelectedItem == ChangesTab;
            var confirmedDiff = showChanges ? SelectedChangeDiff() : null;
            compare?.TrySetResult(showChanges && originalDiff == confirmedDiff &&
                (originalDiff?.Kind != DiffKind.Index || originalHead == status.Head));
            if (WorkspaceTabs.SelectedItem == HistoryTab && !openingHistory)
                _ = EnsureHistoryAsync();
            else if (showChanges)
            {
                var refreshed = patch != null && await patch;
                if (!refreshed && !read.IsCancellationRequested && ReferenceEquals(_repository, target) &&
                    WorkspaceTabs.SelectedItem == ChangesTab && confirmedDiff == SelectedChangeDiff())
                    preview = RefreshChangeDiffAsync();
            }
            if (!read.IsCancellationRequested && ReferenceEquals(_repository, target))
                _ = RefreshPendingCommitAsync(git, target, status, preview);
        }
        catch (OperationCanceledException) { }
        catch (Exception ex) when (IsWorkflowError(ex))
        {
            if (!read.IsCancellationRequested)
                ReportError(ex);
        }
        finally
        {
            compare?.TrySetResult(false);
            if (patch != null)
                await patch;
            if (inventory != null)
                await inventory;
            var readCatalog = deferInventory && !read.IsCancellationRequested &&
                ReferenceEquals(_refreshRead, read) && ReferenceEquals(_repository, target);
            if (ReferenceEquals(_refreshRead, read))
                _refreshRead = null;
            if (startupRead == null)
                read.Dispose();
            UpdateProgress();
            if (readCatalog)
                _ = ReadInventoryAsync(git, target, refreshWorktrees, refreshAuthor: refreshAuthor,
                    startupPreview: firstStatus != null ? preview : null);
        }
    }

    private async Task ReadInventoryAsync(GitRepository git, RepositoryLocation target, bool refreshWorktrees,
        CancellationToken token = default, bool refreshAuthor = false, Task? startupPreview = null)
    {
        Cancel(_inventoryRead);
        using var read = CancellationTokenSource.CreateLinkedTokenSource(token);
        _inventoryRead = read;
        try
        {
            if (startupPreview != null)
            {
                if (!startupPreview.IsCompleted)
                    await Task.WhenAny(startupPreview, Task.Delay(350, read.Token));
                await Dispatcher.Yield(DispatcherPriority.Background);
                read.Token.ThrowIfCancellationRequested();
            }

            var branches = git.ListBranchesAsync(target, read.Token);
            var worktrees = refreshWorktrees ? git.ListWorktreesAsync(target, read.Token) : Task.FromResult(_worktrees);
            var remotes = git.ListRemotesAsync(target, read.Token);
            await Task.WhenAll(branches, worktrees, remotes);
            await Dispatcher.Yield(DispatcherPriority.Background);
            if (read.IsCancellationRequested || !ReferenceEquals(_repository, target) || !ReferenceEquals(_git, git))
                return;

            _branches = branches.Result;
            _remotes = remotes.Result;
            WithUpdate(() =>
            {
                if (refreshWorktrees)
                {
                    _worktrees = worktrees.Result;
                    BindWorktrees();
                }
                BindBranchPicker();
            });
            if (refreshWorktrees && _worktrees.Count > 0)
                RememberRepository(target);
            if (refreshAuthor)
                _ = ReadAuthorAsync(target);
        }
        catch (OperationCanceledException) { }
        catch (Exception ex) when (IsWorkflowError(ex))
        {
            if (!read.IsCancellationRequested)
                ReportError(ex);
        }
        finally
        {
            if (ReferenceEquals(_inventoryRead, read))
                _inventoryRead = null;
            UpdateControls();
        }
    }

    private async Task RunWriteAsync(string working, string finished, Func<Task> command, Func<Task>? after = null,
        CancellationTokenSource? cancellation = null)
    {
        if (_writing)
            return;

        var startedFrom = _repository;
        _writing = true;
        _writeActivity = $"{working}…";
        _writeCancellation = cancellation;
        _writeDetached = false;
        Cancel(_refreshRead);
        Cancel(_inventoryRead);
        UpdateControls();
        SetFooter($"{working}…");
        try
        {
            await command();
            if (ReferenceEquals(startedFrom, _repository) && _openRead == null && after != null)
                await after();
            else if (_repository != null && _openRead == null &&
                (ReferenceEquals(startedFrom, _repository) || SamePath(startedFrom?.CommonDirectory, _repository.CommonDirectory)))
                await RefreshAsync();

            if (_error == null)
                SetFooter(finished);
        }
        catch (OperationCanceledException) when (cancellation?.IsCancellationRequested == true)
        {
            SetFooter("Cancelled");
        }
        catch (Exception ex) when (IsWorkflowError(ex))
        {
            if (ReferenceEquals(startedFrom, _repository) && _repository != null && _openRead == null)
                await RefreshAsync();
            ReportError(ex);
        }
        finally
        {
            _writing = false;
            _writeActivity = null;
            _writeCancellation = null;
            UpdateControls();
        }
    }

    private void UpdateControls()
    {
        var ready = !_writing && _openRead == null && !_closed;
        var active = _repository != null && _git != null;
        var working = active && _repository!.WorktreePath != null;
        var standard = _status?.Operation == null;
        WorktreePicker.IsEnabled = active && !_closed;
        RepositoryLocationActions.Visibility = active && !_closed ? Visibility.Visible : Visibility.Collapsed;
        RepositoryPicker.IsEnabled = _settingsReady && !_closed;
        Welcome.IsEnabled = _settingsReady && !_closed;
        SettingsButton.IsEnabled = _settingsReady && !_closed;
        BranchPicker.Visibility = working ? Visibility.Visible : Visibility.Collapsed;
        BranchPicker.IsEnabled = ready && working && standard;
        UpdateSyncControls(ready, working);
        CommitButton.IsEnabled = ready && working && standard && _hasStaged &&
            !string.IsNullOrWhiteSpace(CommitMessageBox.Text);
        UpdateRecentCommitAction();
        UpdateSelectionActions();
        UpdateWorktreeControls();
        UpdateHistoryControls();
        UpdateProgress();
    }

    private void OnCommitMessageChanged(object sender, TextChangedEventArgs e)
    {
        if (IsInitialized && !_updating)
        {
            _draftRevision = ++_nextDraftRevision;
            UpdateControls();
        }
    }

    private CommitDraft CaptureDraft() => new(CommitMessageBox.Text, _draftRevision);

    private CommitDraft NewDraft(string text) => new(text, ++_nextDraftRevision);

    private void ClearSubmittedDraft(RepositoryLocation target, CommitDraft submitted)
    {
        if (SamePath(target.GitDirectory, _repository?.GitDirectory) && CaptureDraft() == submitted)
            CommitMessageBox.Clear();
        if (_drafts.TryGetValue(target.GitDirectory, out var saved) && saved == submitted)
            _drafts.Remove(target.GitDirectory);
    }

    private async void OnRefresh(object sender, RoutedEventArgs e)
    {
        if (!_writing)
        {
            _historyReadCanceled = false;
            await RefreshWorkspaceAsync(refreshWorktrees: true, deferInventory: true, refreshAuthor: true);
        }
    }

    private async void OnStage(object sender, RoutedEventArgs e)
    {
        var files = UnstagedChangesList.SelectedItems.Cast<Change>().ToArray();
        if (_repository is { } target && _openRead == null && files.Length != 0)
            await RunWriteAsync("Staging selected files", "Selection staged", () => _git!.StageAsync(target, files));
    }

    private async void OnUnstage(object sender, RoutedEventArgs e)
    {
        var files = StagedChangesList.SelectedItems.Cast<Change>().Where(file => !file.IsUnmerged).ToArray();
        if (_repository is { } target && _openRead == null && files.Length != 0)
            await RunWriteAsync("Unstaging selected files", "Selection unstaged", () => _git!.UnstageAsync(target, files));
    }

    private async void OnCommit(object sender, RoutedEventArgs e)
    {
        if (_repository is not { } target || _git is not { } git)
            return;
        var submitted = CaptureDraft();
        var message = submitted.Text.Trim();
        await RunWriteAsync("Committing staged changes", "Commit created", async () =>
        {
            var author = await GetCommitOverrideAsync(git, target);
            await git.CommitAsync(target, message, author);
            ClearSubmittedDraft(target, submitted);
            var tip = await git.ResolveTipAsync(target);
            if (tip != null)
                _recentCommit = new RecentCommit(target.GitDirectory, tip);
        });
    }

    private async void OnFetch(object sender, RoutedEventArgs e)
    {
        if (_repository is { } target && _git is { } git)
        {
            using var cancel = new CancellationTokenSource();
            await RunWriteAsync("Fetching", "Fetch completed",
                () => git.FetchAsync(target, cancel.Token, TransportProfiles(target)), cancellation: cancel);
        }
    }

    private async void OnPull(object sender, RoutedEventArgs e)
    {
        if (_repository is { } target)
            await RunWriteAsync("Pulling updates", "Pull completed", () => _git!.PullAsync(target, TransportProfiles(target)));
    }

    private async void OnPush(object sender, RoutedEventArgs e)
    {
        if (_repository is not { } target || _status?.Branch is not { } branch)
            return;
        string? remote = null;
        try
        {
            if (_status.Upstream == null)
            {
                var remotes = await _git!.ListRemotesAsync(target);
                if (!ReferenceEquals(target, _repository) || _writing)
                    return;
                if (remotes.Count == 0)
                {
                    SetFooter("Add a Git remote in Terminal before publishing this branch.");
                    return;
                }

                var choices = ClientDialogs.Prompt(this, "Publish branch", $"Choose the remote for {branch}.",
                    "Publish", new FormField("_Remote", remotes.Contains("origin") ? "origin" : remotes[0], Choices: remotes));
                if (choices == null || !remotes.Contains(choices[0]))
                    return;
                remote = choices[0];
            }
            await RunWriteAsync("Pushing branch", "Push completed",
                () => _git!.PushAsync(target, branch, remote, TransportProfiles(target)));
        }
        catch (Exception ex) when (IsWorkflowError(ex)) { ReportError(ex); }
    }

    private async void OnBranchSelected(object sender, SelectionChangedEventArgs e)
    {
        if (_updating || _writing || _repository is not { } target)
            return;

        if (BranchPicker.SelectedItem is not BranchReference branch || branch.Name == CurrentBranchName())
            return;

        if (branch.WorktreePath is { } path && !SamePath(path, target.WorktreePath))
        {
            await OpenPathAsync(path);
            return;
        }

        await RunWriteAsync($"Switching to {branch.Name}", $"Switched to {branch.Name}",
            () => _git!.SwitchAsync(target, branch.Name));
    }

    private async void OnNewBranch(object sender, RoutedEventArgs e)
    {
        BranchPicker.IsDropDownOpen = false;
        if (_repository is not { } target)
            return;
        var value = ClientDialogs.Prompt(this, "Create branch", "The new branch starts at the selected checkout's HEAD.",
            "Create", new FormField("_Branch name"));
        if (value is { Count: > 0 } && value[0].Length > 0)
            await RunWriteAsync("Creating branch", $"Switched to {value[0]}", () => _git!.CreateBranchAsync(target, value[0]));
    }

    internal void OpenPatchLocation(DiffRequest request, bool commandPrompt)
    {
        if (request.Kind == DiffKind.Commit)
            return;
        RunExternal(() =>
        {
            var file = Path.GetFullPath(request.Path, request.Directory);
            var relative = Path.GetRelativePath(request.Directory, file);
            if (Path.IsPathRooted(relative) || relative == ".." ||
                relative.StartsWith($"..{Path.DirectorySeparatorChar}", StringComparison.Ordinal))
                throw new ArgumentException("Choose a file inside the current worktree.");

            var folder = Path.GetDirectoryName(file) ?? request.Directory;
            while (!SamePath(folder, request.Directory) && !Directory.Exists(folder))
                folder = Path.GetDirectoryName(folder) ?? request.Directory;

            if (commandPrompt)
                Process.Start(new ProcessStartInfo { FileName = "cmd.exe", WorkingDirectory = folder, UseShellExecute = true })?.Dispose();
            else if (File.Exists(file))
                Process.Start(new ProcessStartInfo { FileName = "explorer.exe", Arguments = $"/select,\"{file}\"", UseShellExecute = true })?.Dispose();
            else
                OpenWithShell(folder);
        });
    }

    private string? SelectedCommitWorktree()
    {
        if (CommitList.SelectedItem is not Commit commit)
            return null;
        return _worktrees.FirstOrDefault(worktree => !worktree.IsBare && !worktree.IsPrunable && worktree.Head == commit.Id)?.Path
            ?? _repository?.WorktreePath;
    }

    private void OnOpenCommitTerminal(object sender, RoutedEventArgs e)
    {
        if (CommitList.SelectedItems.Count != 1 || CommitList.SelectedItem is not Commit commit ||
            _repository is not { } target || GitExecutablePath is not { } executable ||
            commit.Id.Length is not (40 or 64) || !commit.Id.All(Uri.IsHexDigit))
            return;

        var directory = SelectedCommitWorktree() ?? target.CommandDirectory;
        var literalPath = executable.Replace("'", "''", StringComparison.Ordinal);
        var command = $"& '{literalPath}' --no-pager show --no-ext-diff --stat --format=fuller {commit.Id} --";
        var encoded = Convert.ToBase64String(Encoding.Unicode.GetBytes(command));
        OpenTerminal(directory, ["powershell.exe", "-NoProfile", "-NoExit", "-EncodedCommand", encoded]);
    }

    private void OnTerminal(object sender, RoutedEventArgs e)
    {
        if (_repository is { } target)
            OpenTerminal(target.CommandDirectory, []);
    }

    private void OnOpenRepositoryExplorer(object sender, RoutedEventArgs e)
    {
        if (_repository is { } target)
            RunExternal(() => OpenWithProgram("explorer.exe", target.CommandDirectory));
    }

    private void OpenTerminal(string directory, string[] shell)
    {
        RunExternal(() =>
        {
            try { OpenWithProgram("wt.exe", ["-d", directory, .. shell]); }
            catch (Win32Exception)
            {
                var info = new ProcessStartInfo
                {
                    FileName = shell.Length == 0 ? "cmd.exe" : shell[0], WorkingDirectory = directory, UseShellExecute = true
                };
                foreach (var argument in shell.Skip(1))
                    info.ArgumentList.Add(argument);
                Process.Start(info)?.Dispose();
            }
        });
    }

    private static void OpenWithProgram(string program, params string[] args)
    {
        var info = new ProcessStartInfo { FileName = program, UseShellExecute = true };
        foreach (var arg in args)
            info.ArgumentList.Add(arg);
        Process.Start(info)?.Dispose();
    }

    private static void OpenWithShell(string path) =>
        Process.Start(new ProcessStartInfo { FileName = path, UseShellExecute = true })?.Dispose();

    private async void RunExternal(Action run)
    {
        try { await Task.Run(run); }
        catch (Exception ex) when (IsWorkflowError(ex) || ex is Win32Exception)
        {
            if (!_closed)
                ReportError(ex);
        }
    }

    private void SaveSettings() => _settingsSave = SaveSettingsAsync();

    private async Task SaveSettingsAsync()
    {
        try { await _store.SaveAsync(_settings); }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            if (!_closed)
                ReportError(ex);
        }
    }

    private async Task CloseAfterSettingsAsync(Task pending)
    {
        await pending;
        if (!_closed)
            Close();
    }

    private void OnErrorDetails(object sender, RoutedEventArgs e)
    {
        if (_error != null)
            MessageBox.Show(this, _error, "Git operation details", MessageBoxButton.OK, MessageBoxImage.Warning);
    }

    private void ReportError(Exception error)
    {
        _error = error.Message;
        FooterText.Text = _error.Split('\n')[0].TrimEnd('\r');
        FooterText.ToolTip = _error;
        FooterText.SetResourceReference(TextBlock.ForegroundProperty, "TitleError");
        DetailsButton.Visibility = Visibility.Visible;
    }

    private void SetFooter(string text)
    {
        _error = null;
        FooterText.Text = text;
        FooterText.ToolTip = text;
        FooterText.SetResourceReference(TextBlock.ForegroundProperty, "TitleMuted");
        DetailsButton.Visibility = Visibility.Collapsed;
    }

    private void WithUpdate(Action action)
    {
        var value = _updating;
        _updating = true;
        try { action(); }
        finally { _updating = value; }
    }

    internal static bool IsWorkflowError(Exception ex) =>
        ex is GitException or IOException or UnauthorizedAccessException or ArgumentException or InvalidOperationException;

    private static string CleanPath(string path) =>
        Path.TrimEndingDirectorySeparator(path.Replace(Path.AltDirectorySeparatorChar, Path.DirectorySeparatorChar));

    internal static bool SamePath(string? first, string? second) => first != null && second != null &&
        string.Equals(CleanPath(first), CleanPath(second), StringComparison.OrdinalIgnoreCase);

    private static void Cancel(CancellationTokenSource? source)
    {
        if (source != null && !source.IsCancellationRequested)
            _ = source.CancelAsync();
    }
}
