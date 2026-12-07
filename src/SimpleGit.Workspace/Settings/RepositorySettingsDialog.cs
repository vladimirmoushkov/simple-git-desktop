using System.Collections.ObjectModel;
using System.Text.RegularExpressions;
using SimpleGit.Core;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Threading;

namespace SimpleGit.Workspace.Settings;

/// <summary>A remote in the list, or the "new remote" row.</summary>
public sealed record RemoteChoice(string Name, bool IsNew)
{
    public override string ToString() => IsNew ? "New remote…" : Name;
}

/// <summary>
/// Repository settings (PARITY §10, R32's <c>RemoteSettingsWindow</c>), one dialog at a time with Esc closing it
/// (inconsistency 17): alias, the repository's commit identity (Automatic, App default that keeps following the default
/// — inconsistency 16 —, or a profile), and the remotes: add one, edit its URL, its authentication mode and HTTPS
/// account, check the saved connection (a tracked, cancellable operation that shows "Waiting for sign-in…"), open its
/// website, and manage GitHub accounts. Git work runs on workers; the dialog stays usable meanwhile and a remote read
/// for a remote the user has left is dropped.
/// </summary>
public sealed partial class RepositorySettingsDialog : DialogViewModel
{
    private readonly SettingsFeature _feature;
    private readonly RecentRepository _entry;
    private string? _path;
    private readonly LatestRequest _remoteRead = new();
    private readonly LatestRequest _accountRead = new();
    private readonly CancellationTokenSource _lifetime = new();
    private GitRepository? _git;
    private RepositoryLocation? _repository;
    private IdentityEditor? _identityEdits;
    private string _alias;
    private IdentityChoice _identity;
    private RemoteChoice? _selectedRemote;
    private string _newRemoteName = "origin";
    private string _url = "";
    private string _account = "";
    private bool _accountsLoaded;
    private bool _isLoadingAccounts;
    private GitRemote? _savedRemote;
    private GitAuthentication? _savedAuthentication;
    private bool _isReady;
    private string? _status;
    private bool _statusIsError;
    private bool _isWorking;
    private bool _canCancelWork;
    private CancellationTokenSource? _work;
    private Operation? _workOperation;

    /// <param name="path">The checkout to read the remotes in; null for a repository that is not open, whose checkout (or
    /// main checkout when that is gone) is found behind the open dialog.</param>
    public RepositorySettingsDialog(SettingsFeature feature, RecentRepository entry, string? path) : base($"Repository settings · {entry.Caption}")
    {
        _feature = feature;
        _entry = entry;
        _path = path;
        Width = 580;
        PrimaryText = "Save";
        Subtitle = path ?? entry.CheckoutPath;
        _alias = entry.Alias ?? "";
        Authentication = new AuthenticationFieldsViewModel(feature.Ui, feature.Discovery, () => feature.GitPath) { Files = feature.Files };
        Authentication.Changed += OnAuthenticationChanged;
        Authentication.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(AuthenticationFieldsViewModel.ValidationError))
            {
                RaiseCanAccept();
                Raise(nameof(RemoteError));
            }
            if (e.PropertyName == nameof(AuthenticationFieldsViewModel.UsesHttpsAccount))
                RaiseRemoteState();
        };
        IdentityChoices = [];
        _identity = RebuildIdentityChoices(CommitIdentities.ChoiceFor(feature.Settings.Current, entry.CommonDirectory));
        _ = LoadAsync();
    }

    public RecentRepository Entry => _entry;
    public string CommonDirectory => _entry.CommonDirectory;

    public AuthenticationFieldsViewModel Authentication { get; }
    public ObservableCollection<IdentityChoice> IdentityChoices { get; }
    public ObservableCollection<RemoteChoice> Remotes { get; } = [];
    public ObservableCollection<string> AccountChoices { get; } = [];

    public string AliasPlaceholder => Path.GetFileName(Path.TrimEndingDirectorySeparator(_entry.MainPath)) is { Length: > 0 } name ? name : _entry.MainPath;

    public string Alias { get => _alias; set => Set(ref _alias, value ?? ""); }

    public IdentityChoice Identity { get => _identity; set { if (value != null) Set(ref _identity, value); } }

    /// <summary>As Settings' default identity: after a rebuild the view is always told, even for an equal choice.</summary>
    private void SelectIdentity(IdentityChoice choice)
    {
        _identity = choice;
        Raise(nameof(Identity));
    }

    public RemoteChoice? SelectedRemote
    {
        get => _selectedRemote;
        set
        {
            if (value == null || !Set(ref _selectedRemote, value))
                return;
            RaiseRemoteState();
            if (value.IsNew)
                StartNewRemote();
            else if (_repository != null)
                _ = ReadRemoteAsync(value.Name);
        }
    }

    public bool IsNewRemote => _selectedRemote?.IsNew == true;

    public string NewRemoteName
    {
        get => _newRemoteName;
        set { if (Set(ref _newRemoteName, value?.Trim() ?? "")) { Raise(nameof(RemoteNameError)); RaiseCanAccept(); } }
    }

    public string? RemoteNameError => IsNewRemote && _url.Trim().Length > 0 ? CheckRemoteName(_newRemoteName) : null;

    public string Url
    {
        get => _url;
        set
        {
            if (!Set(ref _url, value ?? ""))
                return;
            Authentication.Url = _url;
            ResetAccounts();
            RaiseRemoteState();
            RaiseCanAccept();
        }
    }

    /// <summary>The HTTPS account (user name in the URL, the account hint for Git Credential Manager).</summary>
    public string Account { get => _account; set => Set(ref _account, value?.Trim() ?? ""); }

    public bool IsLoadingAccounts { get => _isLoadingAccounts; private set => Set(ref _isLoadingAccounts, value); }

    /// <summary>The repository was opened and the selected remote read: the remote fields can be edited.</summary>
    public bool IsReady { get => _isReady; private set { if (Set(ref _isReady, value)) RaiseRemoteState(); } }

    public bool HasRemote => _selectedRemote is { IsNew: false };
    public bool ShowAccount => Authentication.UsesHttpsAccount;
    public bool ShowGitHubAccounts => Authentication.UsesHttpsAccount && RemoteUrls.IsGitHubHttps(_url);
    public bool CanEditRemote => _isReady && !_isWorking;
    public bool CanCheck => _isReady && !_isWorking && HasRemote;
    public bool HasUnsavedRemoteChanges => _savedRemote != null &&
        (_savedRemote.Url != _url.Trim() || _savedRemote.Account != EffectiveAccount() || Authentication.Value != Normalized(_savedAuthentication));

    /// <summary>Why the remote cannot be saved as entered (mode and URL do not fit, a path is missing), shown once.</summary>
    public string? RemoteError => _isReady && !_isWorking && RemoteProblem() is { } problem &&
        problem != Authentication.ClientError && problem != Authentication.KeyError && problem != RemoteNameError ? problem : null;

    public string? Status { get => _status; private set { if (Set(ref _status, value)) Raise(nameof(HasStatus)); } }
    public bool HasStatus => !string.IsNullOrEmpty(_status);
    public bool StatusIsError { get => _statusIsError; private set => Set(ref _statusIsError, value); }

    /// <summary>A remote read or a connection check is running (progress bar and Cancel in the remote section).</summary>
    public bool IsWorking
    {
        get => _isWorking;
        private set
        {
            if (!Set(ref _isWorking, value))
                return;
            // R32: while a cancellable remote operation runs, Save stores only alias and identity.
            PrimaryText = value ? "Save alias and identity" : "Save";
            Authentication.IsEnabled = !value;
            RaiseRemoteState();
        }
    }

    public bool CanCancelWork { get => _canCancelWork; private set => Set(ref _canCancelWork, value); }

    public override bool CanAccept => base.CanAccept && (_isWorking || !_isReady || RemoteProblem() == null);

    // ------------------------------------------------------------------ actions

    public async Task EditIdentitiesAsync()
    {
        var detected = CommitIdentities.Detected(_feature.Settings.Current, Profiles, null);
        var editor = _identityEdits?.Clone(detected) ?? new IdentityEditor(_feature.Settings.Current.AuthorProfiles, detected);
        var shown = _feature.Dialogs.ShowOverAsync(new IdentitiesDialog(_feature, editor, deferred: true));
        _ = _feature.OfferGlobalIdentityAsync(editor);
        if (!await shown.ConfigureAwait(true))
            return;
        var choice = _identity.Choice;
        _identityEdits = editor;
        SelectIdentity(RebuildIdentityChoices(choice.Mode == RepositoryIdentityMode.Profile
            ? editor.Updated(choice.Profile) is { } updated ? RepositoryIdentityChoice.For(updated) : RepositoryIdentityChoice.Automatic
            : choice));
    }

    /// <summary>Runs <c>git ls-remote</c> with the saved URL and authentication (R32's "Test saved remote").</summary>
    public Task CheckConnectionAsync()
    {
        if (_selectedRemote is not { IsNew: false } remote || _repository is not { } repository || _git is not { } git)
            return Task.CompletedTask;
        var authentication = _savedAuthentication;
        var unsaved = HasUnsavedRemoteChanges;
        return RunWorkAsync($"Checking {remote.Name}…", async (operation, token) =>
        {
            using var watch = SignInWatch.Start(operation, _feature.Time, AuthenticationRules.MayPrompt(authentication, _savedRemote?.Url));
            var route = await Task.Run(() => TransportRoute.For(git, _feature.GitPath, authentication, _feature.Os), token).ConfigureAwait(true);
            await route.Git.CheckRemoteAsync(repository, remote.Name, token, route.Authentication).ConfigureAwait(true);
            SetStatus(unsaved ? "Connection succeeded with the saved settings. Save to use your changes." : "Connection succeeded");
            return "Connection succeeded";
        });
    }

    public void CancelWork()
    {
        try { _work?.Cancel(); }
        catch (ObjectDisposedException) { }
    }

    public Task OpenWebsiteAsync()
    {
        if (_selectedRemote is not { IsNew: false } remote || _repository is not { } repository || _git is not { } git)
            return Task.CompletedTask;
        return RunWorkAsync($"Opening the website of {remote.Name}…", async (_, token) =>
        {
            var page = await git.GetRemotePageForAsync(repository, remote.Name, token).ConfigureAwait(true);
            if (page == null)
            {
                SetStatus("This remote has no website.");
                return null;
            }
            await _feature.Shell.OpenUriAsync(page).ConfigureAwait(true);
            return null;
        }, tracked: false);
    }

    public async Task ShowGitHubAccountsAsync()
    {
        if (!ShowGitHubAccounts)
            return;
        await _feature.Dialogs.ShowOverAsync(new GitHubAccountsDialog(_feature)).ConfigureAwait(true);
        // R32: the account list reloads after the accounts window closes.
        ResetAccounts();
        if (!IsClosed)
            await LoadAccountsAsync().ConfigureAwait(true);
    }

    /// <summary>The account drop-down opened: read GCM's github.com accounts once (github.com HTTPS remotes only).</summary>
    public async Task LoadAccountsAsync()
    {
        if (!ShowGitHubAccounts || _accountsLoaded || _isLoadingAccounts)
            return;
        var ticket = _accountRead.Begin();
        IsLoadingAccounts = true;
        try
        {
            var git = await _feature.GitAsync().ConfigureAwait(true);
            if (git == null)
                return;
            var accounts = await git.ListGitHubAccountsAsync(ticket.Token).ConfigureAwait(true);
            if (!ticket.IsCurrent || IsClosed)
                return;
            var typed = _account;
            AccountChoices.Clear();
            foreach (var account in accounts)
                AccountChoices.Add(account);
            Account = typed;
            _accountsLoaded = true;
        }
        catch (Exception ex) when (ex is OperationCanceledException || OperationTracker.IsReportable(ex)) { }
        finally
        {
            if (ticket.IsCurrent)
                IsLoadingAccounts = false;
        }
    }

    // ------------------------------------------------------------------ save

    protected override async Task<bool> OnAcceptingAsync(CancellationToken token)
    {
        var aliasOnly = _isWorking || !_isReady || _repository == null || _git == null;
        if (!aliasOnly && _selectedRemote is { } remote)
        {
            var url = _url.Trim();
            var name = remote.IsNew ? _newRemoteName : remote.Name;
            var account = EffectiveAccount();
            var authentication = Authentication.Value;
            var changed = remote.IsNew ? url.Length > 0
                : _savedRemote == null || _savedRemote.Url != url || _savedRemote.Account != account ||
                  authentication != Normalized(_savedAuthentication);
            if (changed)
            {
                if (url.Length == 0)
                {
                    Error = "Enter a repository URL.";
                    return false;
                }
                if (remote.IsNew && CheckRemoteName(name) is { } nameProblem)
                {
                    Error = nameProblem;
                    return false;
                }
                BusyText = "Saving the remote…";
                if (await Authentication.CheckAsync(token).ConfigureAwait(true) is { } problem)
                {
                    Error = problem;
                    return false;
                }
                var updated = new GitRemote(name, url, account);
                if (remote.IsNew || updated != _savedRemote)
                    await _git!.SaveRemoteAsync(_repository!, updated, add: remote.IsNew).ConfigureAwait(true);
                var repository = _repository!.CommonDirectory;
                _feature.Settings.Update(settings => RemoteAuthenticationStore.Set(settings, repository, name, authentication));
                _savedRemote = updated;
                _savedAuthentication = authentication;
            }
        }
        SavePreferences();
        _feature.Operations.ShowNotice("Repository settings saved");
        _feature.RepositorySaved(_entry.CommonDirectory);
        return true;
    }

    protected override void OnClosed(bool accepted)
    {
        try { _lifetime.Cancel(); }
        catch (ObjectDisposedException) { }
        CancelWork();
        _remoteRead.Cancel();
        _accountRead.Cancel();
    }

    private void SavePreferences()
    {
        var alias = _alias;
        var choice = _identity.Choice;
        var edits = _identityEdits;
        var common = _entry.CommonDirectory;
        _feature.Settings.Update(settings =>
        {
            edits?.ApplyTo(settings);
            RepositoryPreferences.SetAlias(settings, common, alias);
            CommitIdentities.SetChoice(settings, common, choice);
        });
    }

    // ------------------------------------------------------------------ loading

    private async Task LoadAsync()
    {
        await RunWorkAsync("Loading the saved remote URL and authentication…", async (_, token) =>
        {
            var git = await _feature.GitAsync().ConfigureAwait(true)
                      ?? throw new InvalidOperationException("Choose Git in Settings to edit the remote.");
            var session = _feature.Workspace.Session;
            var reuse = session != null && PathKeys.Same(session.Location.CommonDirectory, _entry.CommonDirectory);
            if (!reuse && _path == null)
            {
                // A repository that is not open: its checkout if it still exists, else the main checkout (on a worker,
                // so a slow or missing drive never holds the dialog back).
                var checkout = _entry.CheckoutPath;
                _path = await Task.Run(() => Directory.Exists(checkout) ? checkout : _entry.MainPath, token).ConfigureAwait(true);
                Subtitle = _path;
            }
            var location = reuse ? session!.Location : await git.OpenAsync(_path!, token).ConfigureAwait(true);
            if (!PathKeys.Same(location.CommonDirectory, _entry.CommonDirectory))
                throw new GitException("This path belongs to a different repository. Add that checkout to the registry to edit its remote.", 1);
            var names = await git.ListRemotesAsync(location, token).ConfigureAwait(true);
            _git = git;
            _repository = location;
            Remotes.Clear();
            foreach (var name in names)
                Remotes.Add(new RemoteChoice(name, false));
            Remotes.Add(new RemoteChoice("", true));
            var preferred = names.FirstOrDefault(name => name == "origin") ?? names.FirstOrDefault();
            _selectedRemote = preferred == null ? Remotes[^1] : Remotes.First(item => item.Name == preferred);
            Raise(nameof(SelectedRemote));
            RaiseRemoteState();
            if (preferred == null)
            {
                // R32: with no remotes, it offers "origin" for an add.
                NewRemoteName = names.Contains("origin") ? "" : "origin";
                StartNewRemote();
                return null;
            }
            await ReadRemoteCoreAsync(git, location, preferred, token).ConfigureAwait(true);
            return null;
        }, tracked: false).ConfigureAwait(true);
    }

    private Task ReadRemoteAsync(string name)
    {
        if (_git is not { } git || _repository is not { } repository)
            return Task.CompletedTask;
        return RunWorkAsync("Loading the saved remote URL and authentication…", async (_, token) =>
        {
            await ReadRemoteCoreAsync(git, repository, name, token).ConfigureAwait(true);
            return null;
        }, tracked: false, replace: true);
    }

    private async Task ReadRemoteCoreAsync(GitRepository git, RepositoryLocation repository, string name, CancellationToken token)
    {
        var ticket = _remoteRead.Begin();
        using var linked = CancellationTokenSource.CreateLinkedTokenSource(token, ticket.Token);
        IsReady = false;
        _savedRemote = null;
        _savedAuthentication = RemoteAuthenticationStore.Get(_feature.Settings.Current, repository.CommonDirectory, name);
        Authentication.SetValue(_savedAuthentication);
        var remote = await git.GetRemoteAsync(repository, name, linked.Token).ConfigureAwait(true);
        if (!ticket.IsCurrent || _selectedRemote?.Name != name)
            return;
        _savedRemote = remote;
        _url = remote.Url;
        Authentication.Url = _url;
        Raise(nameof(Url));
        Account = remote.Account;
        ResetAccounts();
        IsReady = true;
        RaiseCanAccept();
    }

    private void StartNewRemote()
    {
        _remoteRead.Cancel();
        _savedRemote = null;
        _savedAuthentication = null;
        Authentication.SetValue(null);
        Url = "";
        Account = "";
        IsReady = _repository != null;
        Raise(nameof(RemoteNameError));
        RaiseCanAccept();
    }

    // ------------------------------------------------------------------ work (remote read, check, website)

    /// <summary>
    /// Runs remote work with the dialog's progress and Cancel. <paramref name="tracked"/> work also appears in the
    /// status row (a connection check can wait for a sign-in). <paramref name="replace"/> cancels running work first
    /// (switching remotes); otherwise a second request while one runs is ignored.
    /// </summary>
    private async Task RunWorkAsync(string caption, Func<Operation?, CancellationToken, Task<string?>> action, bool tracked = true,
        bool replace = false)
    {
        if (IsClosed)
            return;
        if (_work != null)
        {
            if (!replace)
                return;
            CancelWork();
        }
        using var work = CancellationTokenSource.CreateLinkedTokenSource(_lifetime.Token);
        _work = work;
        var operation = tracked ? _feature.Operations.Start(caption, OperationOptions.Read, work.Token) : null;
        _workOperation = operation;
        IsWorking = true;
        CanCancelWork = true;
        // A read behind the dialog (untracked) shows its spinner and caption only once it has taken 150 ms, so a quick
        // load never flashes; a check the user started shows at once.
        using var reveal = tracked ? null : _feature.Time.CreateTimer(_ => _feature.Ui.Post(() =>
        {
            if (ReferenceEquals(_work, work) && !IsClosed)
                SetStatus(caption);
        }), null, OperationTracker.ProgressDelay, Timeout.InfiniteTimeSpan);
        SetStatus(tracked ? caption : null);
        var token = operation?.Token ?? work.Token;
        // The dialog's status follows the tracked operation ("Waiting for sign-in…" after 2 s).
        System.ComponentModel.PropertyChangedEventHandler follow = (_, e) =>
        {
            if (e.PropertyName == nameof(Operation.Text) && operation is { State: OperationState.Running } && ReferenceEquals(_work, work))
                SetStatus(operation.Text);
        };
        if (operation != null)
            operation.PropertyChanged += follow;
        try
        {
            var notice = await action(operation, token).ConfigureAwait(true);
            operation?.Complete(notice);
            if (Status == caption || Status == SignInWatch.Text)
                SetStatus(null);
        }
        catch (OperationCanceledException)
        {
            operation?.Cancelled();
            if (!IsClosed && ReferenceEquals(_work, work))
                SetStatus("Cancelled");
        }
        catch (Exception ex) when (OperationTracker.IsReportable(ex))
        {
            operation?.Fail(ex);
            if (!IsClosed)
                SetStatus(OperationError.From(ex).Summary, error: true);
        }
        finally
        {
            if (operation != null)
                operation.PropertyChanged -= follow;
            if (ReferenceEquals(_work, work))
            {
                _work = null;
                _workOperation = null;
                IsWorking = false;
                CanCancelWork = false;
            }
        }
    }

    private void SetStatus(string? text, bool error = false)
    {
        Status = text;
        StatusIsError = error;
    }

    // ------------------------------------------------------------------ helpers

    private void OnAuthenticationChanged()
    {
        if (!ShowGitHubAccounts)
            ResetAccounts();
        RaiseRemoteState();
        RaiseCanAccept();
    }

    private void ResetAccounts()
    {
        _accountRead.Cancel();
        _accountsLoaded = false;
        IsLoadingAccounts = false;
    }

    private string EffectiveAccount() => Authentication.UsesHttpsAccount && RemoteUrls.IsHttps(_url) ? _account.Trim() : "";

    private static GitAuthentication? Normalized(GitAuthentication? authentication) =>
        authentication is null or { Kind: GitAuthenticationKind.GitDefaults } ? null : RemoteAuthenticationStore.Normalize(authentication);

    private string? RemoteProblem()
    {
        if (_selectedRemote == null)
            return null;
        if (_selectedRemote.IsNew && _url.Trim().Length > 0 && CheckRemoteName(_newRemoteName) is { } name)
            return name;
        if (!_selectedRemote.IsNew && _savedRemote != null && _url.Trim().Length == 0)
            return "Enter a repository URL.";
        return Authentication.ValidationError;
    }

    private string? CheckRemoteName(string name)
    {
        if (name.Length == 0)
            return "Enter a remote name.";
        if (!RemoteName().IsMatch(name) || name.Contains("..", StringComparison.Ordinal) || name.EndsWith(".lock", StringComparison.Ordinal))
            return "Use letters, digits, '.', '_', '-' or '/' for the remote name.";
        if (Remotes.Any(item => !item.IsNew && item.Name == name))
            return $"A remote named {name} already exists.";
        return null;
    }

    [GeneratedRegex("^[A-Za-z0-9_][A-Za-z0-9._/-]*$")]
    private static partial Regex RemoteName();

    private IReadOnlyList<GitIdentity> Profiles => _identityEdits?.Profiles ?? _feature.Settings.Current.AuthorProfiles;

    /// <summary>Automatic, App default (named with the current default), then the profiles.</summary>
    private IdentityChoice RebuildIdentityChoices(RepositoryIdentityChoice selected)
    {
        var settings = _feature.Settings.Current;
        var fallback = CommitIdentities.Default(settings);
        if (_identityEdits != null && fallback != null)
            fallback = _identityEdits.Updated(fallback);
        var choices = new List<IdentityChoice>
        {
            new(CommitIdentities.AutomaticCaption, RepositoryIdentityChoice.Automatic, "Git's worktree and repository configuration, then the app default"),
            new(fallback == null ? "App default (none set)" : $"App default · {CommitIdentities.Caption(fallback)}",
                RepositoryIdentityChoice.AppDefault, "Follows the default identity in Settings")
        };
        foreach (var profile in Profiles.Where(profile => profile.IsComplete).Distinct())
            choices.Add(new IdentityChoice(CommitIdentities.Caption(profile), RepositoryIdentityChoice.For(profile)));
        if (selected is { Mode: RepositoryIdentityMode.Profile, Profile: { } kept } && choices.All(choice => choice.Choice != selected))
            choices.Add(new IdentityChoice(CommitIdentities.Caption(kept), selected, "Saved for this repository"));
        IdentityChoices.Clear();
        foreach (var choice in choices)
            IdentityChoices.Add(choice);
        return choices.FirstOrDefault(choice => choice.Choice == selected) ?? choices[0];
    }

    private void RaiseRemoteState()
    {
        Raise(nameof(IsNewRemote));
        Raise(nameof(HasRemote));
        Raise(nameof(ShowAccount));
        Raise(nameof(ShowGitHubAccounts));
        Raise(nameof(CanEditRemote));
        Raise(nameof(CanCheck));
        Raise(nameof(RemoteNameError));
        Raise(nameof(RemoteError));
    }
}
