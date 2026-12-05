using System.Collections.ObjectModel;
using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Dialogs;
using GitWorktreeClient.Workspace.Operations;
using GitWorktreeClient.Workspace.Platform;

namespace GitWorktreeClient.Workspace.Settings;

/// <summary>What the accounts dialog needs from Git Credential Manager (a fake in tests and screenshots).</summary>
public interface IGitHubAccounts
{
    /// <summary>GCM's version; throws when GCM is missing or Git cannot run it.</summary>
    Task<string> VersionAsync(CancellationToken token);
    Task<IReadOnlyList<string>> ListAsync(CancellationToken token);
    Task SignInAsync(CancellationToken token);
    Task ForgetAsync(string account);
}

/// <summary>GCM through Git (<c>git credential-manager github …</c>, Core).</summary>
public sealed class GitCredentialManagerAccounts(GitRepository git) : IGitHubAccounts
{
    public Task<string> VersionAsync(CancellationToken token) => git.CredentialManagerVersionAsync(token);
    public Task<IReadOnlyList<string>> ListAsync(CancellationToken token) => git.ListGitHubAccountsAsync(token);
    public Task SignInAsync(CancellationToken token) => git.SignInToGitHubAsync(token);
    public Task ForgetAsync(string account) => git.ForgetGitHubAccountAsync(account);
}

/// <summary>
/// GitHub accounts through Git Credential Manager (R32's <c>AccountsWindow</c>): it first checks for GCM (and says so
/// when it is missing), lists the saved github.com accounts, signs in through the browser and forgets an account after
/// a confirmation that names the account and says the sign-in is shared with every Git tool that uses GCM.
/// Signing in runs as a tracked operation ("Waiting for sign-in…") with Cancel, in the dialog and in the status row;
/// the window stays usable. Closing the dialog cancels whatever it started.
/// </summary>
public sealed class GitHubAccountsDialog : DialogViewModel
{
    private readonly SettingsFeature _feature;
    private readonly CancellationTokenSource _lifetime = new();
    private CancellationTokenSource? _signInCancel;
    private string? _selected;
    private bool _isAvailable;
    private bool _isWorking;
    private bool _isSigningIn;
    private string _status = "Checking for Git Credential Manager…";
    private bool _statusIsError;
    private string? _managerPath;
    private readonly IGitHubAccounts? _backend;
    private IGitHubAccounts? _accounts;

    /// <param name="backend">GCM access; by default Git's <c>credential-manager</c> command through Core.</param>
    public GitHubAccountsDialog(SettingsFeature feature, IGitHubAccounts? backend = null) : base("GitHub accounts")
    {
        _feature = feature;
        _backend = backend;
        Width = 480;
        PrimaryText = "Close";
        CancelText = null;
        Subtitle = "github.com";
        _ = RunAsync(LoadAsync);
    }

    public ObservableCollection<string> Accounts { get; } = [];

    public string? SelectedAccount
    {
        get => _selected;
        set { if (Set(ref _selected, value)) RaiseButtons(); }
    }

    /// <summary>Where Git Credential Manager keeps credentials on this OS (the explanation under the title).</summary>
    public string StoreText => _feature.Os switch
    {
        OsFamily.Windows => "Git Credential Manager remembers HTTPS sign-ins in your configured credential store. The standard store on Windows is Windows Credential Manager.",
        OsFamily.MacOS => "Git Credential Manager remembers HTTPS sign-ins in your configured credential store. The standard store on macOS is the login keychain.",
        _ => "Git Credential Manager remembers HTTPS sign-ins in the credential store configured in credential.credentialStore (for example the Secret Service)."
    };

    public bool IsAvailable { get => _isAvailable; private set { if (Set(ref _isAvailable, value)) RaiseButtons(); } }
    public bool IsWorking { get => _isWorking; private set { if (Set(ref _isWorking, value)) RaiseButtons(); } }
    public bool IsSigningIn { get => _isSigningIn; private set { if (Set(ref _isSigningIn, value)) RaiseButtons(); } }
    public string Status { get => _status; private set => Set(ref _status, value); }
    public bool StatusIsError { get => _statusIsError; private set => Set(ref _statusIsError, value); }
    public string? ManagerPath { get => _managerPath; private set => Set(ref _managerPath, value); }

    public bool CanSignIn => _isAvailable && !_isWorking;
    public bool CanForget => _isAvailable && !_isWorking && _selected != null;
    public bool IsEmpty => _isAvailable && Accounts.Count == 0;

    public Task SignInAsync() => RunAsync(async token =>
    {
        var git = _accounts ?? throw new InvalidOperationException("Git Credential Manager is not available.");
        using var cancel = CancellationTokenSource.CreateLinkedTokenSource(token);
        _signInCancel = cancel;
        var operation = _feature.Operations.Start("Waiting for sign-in…", OperationOptions.Read, cancel.Token);
        IsSigningIn = true;
        Status = "Waiting for the browser sign-in…";
        try
        {
            await git.SignInAsync(operation.Token).ConfigureAwait(true);
            operation.Complete("Signed in to GitHub");
        }
        catch (OperationCanceledException)
        {
            operation.Cancelled();
            throw;
        }
        catch (Exception ex) when (OperationTracker.IsReportable(ex))
        {
            operation.Fail(ex);
            throw;
        }
        finally
        {
            _signInCancel = null;
            IsSigningIn = false;
        }
        await RefreshAsync(git, token).ConfigureAwait(true);
    });

    /// <summary>Stops a sign-in that is waiting for the browser (GCM's process is stopped).</summary>
    public void CancelSignIn()
    {
        try { _signInCancel?.Cancel(); }
        catch (ObjectDisposedException) { }
    }

    public async Task ForgetAsync()
    {
        if (_selected is not { } account)
            return;
        var confirmed = await _feature.Dialogs.ConfirmOverAsync("Forget GitHub account?",
            "Git Credential Manager removes the saved github.com sign-in for this account. The credential store is shared: every Git tool on this computer that uses Git Credential Manager will ask this account to sign in again.",
            $"{account} · github.com", "Forget account", destructive: true).ConfigureAwait(true);
        if (!confirmed)
            return;
        await RunAsync(async token =>
        {
            var git = _accounts ?? throw new InvalidOperationException("Git Credential Manager is not available.");
            await git.ForgetAsync(account).ConfigureAwait(true);
            _feature.Operations.ShowNotice($"Forgot {account} on github.com");
            await RefreshAsync(git, token).ConfigureAwait(true);
        }).ConfigureAwait(true);
    }

    protected override void OnClosed(bool accepted)
    {
        try { _lifetime.Cancel(); }
        catch (ObjectDisposedException) { }
    }

    private async Task LoadAsync(CancellationToken token)
    {
        var manager = await Task.Run(() => _feature.Discovery.CredentialManager(_feature.GitPath), token).ConfigureAwait(true);
        var git = _backend ?? (await _feature.GitAsync().ConfigureAwait(true) is { } repository
            ? new GitCredentialManagerAccounts(repository) : throw new InvalidOperationException("Choose Git in Settings."));
        string version;
        try
        {
            version = await git.VersionAsync(token).ConfigureAwait(true);
        }
        catch (GitException)
        {
            // Git could not run it: either it is not installed, or it is installed where Git does not look.
            throw new InvalidOperationException(manager.Available
                ? $"Git Credential Manager is installed at {manager.Path}, but Git cannot run it. Add its folder to PATH and try again."
                : manager.Description);
        }
        ManagerPath = manager.Path is { } path ? $"Git Credential Manager {version.Split(' ', 2)[0]} · {path}" : $"Git Credential Manager {version}";
        _accounts = git;
        IsAvailable = true;
        await RefreshAsync(git, token).ConfigureAwait(true);
    }

    private async Task RefreshAsync(IGitHubAccounts git, CancellationToken token)
    {
        var accounts = await git.ListAsync(token).ConfigureAwait(true);
        var selected = _selected;
        Accounts.Clear();
        foreach (var account in accounts)
            Accounts.Add(account);
        SelectedAccount = accounts.Contains(selected) ? selected : accounts.FirstOrDefault();
        Status = accounts.Count == 0 ? "No GitHub accounts saved" : $"{accounts.Count:N0} saved GitHub account{(accounts.Count == 1 ? "" : "s")}";
        StatusIsError = false;
        Raise(nameof(IsEmpty));
    }

    private async Task RunAsync(Func<CancellationToken, Task> action)
    {
        if (_isWorking || _lifetime.IsCancellationRequested)
            return;
        IsWorking = true;
        StatusIsError = false;
        try
        {
            await action(_lifetime.Token).ConfigureAwait(true);
        }
        catch (OperationCanceledException)
        {
            if (!IsClosed)
                Status = "Cancelled";
        }
        catch (Exception ex) when (OperationTracker.IsReportable(ex))
        {
            if (!IsClosed)
            {
                Status = ex.Message;
                StatusIsError = true;
            }
        }
        finally
        {
            IsWorking = false;
        }
    }

    private void RaiseButtons()
    {
        Raise(nameof(CanSignIn));
        Raise(nameof(CanForget));
        Raise(nameof(IsEmpty));
    }
}
