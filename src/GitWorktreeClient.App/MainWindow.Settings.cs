using System.IO;
using System.Windows;
using System.Windows.Controls;
using GitWorktreeClient.Core;

namespace GitWorktreeClient.App;

public partial class MainWindow
{
    private ToolCatalog _tools = new([], []);
    private Task<ToolCatalog>? _toolDiscovery;
    private bool _readingSettings;
    internal const string AutomaticIdentity = "Automatic (Git)";

    private GitIdentity DefaultIdentity => new(_settings.DefaultAuthorName ?? "", _settings.DefaultAuthorEmail ?? "");

    private async Task DiscoverToolsAsync()
    {
        _tools = await (_toolDiscovery ??= Task.Run(ToolCatalog.Discover));
        if (!_closed)
            SettingsButton.ToolTip = _tools.Git.Count > 1 || _tools.Editors.Count > 1
                ? "Settings and available tools" : "Settings";
    }

    private async Task<bool> CheckGitAsync()
    {
        if (_git == null)
        {
            await UseStartupGitAsync();
            UpdateControls();
        }
        if (_git != null && !_closed)
            return true;
        if (!_closed)
            SetFooter("Choose Git for Windows in Settings.");
        return false;
    }

    private async void OnSettings(object sender, RoutedEventArgs e)
    {
        if (_readingSettings)
            return;
        _readingSettings = true;
        try
        {
            await DiscoverToolsAsync();
            var detectedIdentity = await ReadSettingsIdentityAsync();
            if (_closed)
                return;
            var toolHint = _tools.Git.Count > 1 || _tools.Editors.Count > 1
                ? "Choose your preferred Git or editor from the detected installations. " : "";
            var identities = AvailableAuthorProfiles(detectedIdentity);
            GitIdentity? Selected(string caption) => identities.FirstOrDefault(identity => IdentityCaption(identity) == caption);
            string[] Choices() => [AutomaticIdentity, .. identities.Select(IdentityCaption)];
            var result = ClientDialogs.Prompt(this, "Settings", toolHint +
                "Repositories inherit the default identity. Git worktree and repository settings can supply their own values.",
                "Save", new FormField("_Git executable", _settings.GitPath ?? _tools.Git.FirstOrDefault() ?? "",
                    BrowseFor.Executable, _tools.Git),
                new FormField("_Editor", _settings.EditorPath ?? (_tools.Editors.Count == 1 ? _tools.Editors[0] : ""),
                    BrowseFor.Executable, _tools.Editors),
                new FormField("Default commit _identity", DefaultIdentity.IsComplete ? IdentityCaption(DefaultIdentity) : AutomaticIdentity,
                    Choices: Choices(), FixedChoices: true, EditChoices: (owner, caption) =>
                    {
                        var selected = EditAuthorProfiles(owner, Selected(caption), detectedIdentity);
                        identities = AvailableAuthorProfiles(selected);
                        return (Choices(), selected == null ? AutomaticIdentity : IdentityCaption(selected));
                    }));
            if (result == null)
                return;
            if (result.Take(2).Any(path => path.Length != 0 && (!Path.IsPathFullyQualified(path) || !File.Exists(path))))
            {
                SetFooter("Choose existing Git and editor executables.");
                return;
            }
            if (result[0].Length != 0)
            {
                using var validation = new CancellationTokenSource(TimeSpan.FromSeconds(8));
                try { await new GitRepository(result[0]).ValidateExecutableAsync(validation.Token); }
                catch (OperationCanceledException) when (validation.IsCancellationRequested)
                {
                    SetFooter("The selected executable did not respond to git --version.");
                    return;
                }
            }
            if (_closed)
                return;
            _settings.GitPath = result[0];
            _settings.EditorPath = result[1];
            var identity = Selected(result[2]);
            _settings.DefaultAuthorName = identity?.Name;
            _settings.DefaultAuthorEmail = identity?.Email;
            SetGit();
            if (_repository is { } target)
                _ = ReadAuthorAsync(target);
            SaveSettings();
            SetFooter("Settings saved");
            UpdateControls();
        }
        catch (Exception ex) when (IsWorkflowError(ex)) { ReportError(ex); }
        finally { _readingSettings = false; }
    }

    private async Task<GitIdentity> ReadSettingsIdentityAsync(TimeSpan? timeLimit = null)
    {
        if (_git is { } git)
        {
            using var timeout = new CancellationTokenSource(timeLimit ?? TimeSpan.FromSeconds(3));
            try { return await git.GetConfiguredIdentityAsync(token: timeout.Token); }
            catch (Exception ex) when (IsWorkflowError(ex) || ex is OperationCanceledException) { }
        }
        return new GitIdentity("", "");
    }

    private void OnCurrentRemoteSettings(object sender, RoutedEventArgs e)
    {
        if (_repository is { } target)
        {
            var entry = _settings.Recent.FirstOrDefault(item => SamePath(item.CommonDirectory, target.CommonDirectory)) ??
                new RecentRepository(target.CommonDirectory, target.CommandDirectory, target.CommandDirectory);
            ShowRepositorySettings(entry, target.CommandDirectory);
        }
    }

    private async void OnRegisteredRepositorySettings(object sender, RoutedEventArgs e)
    {
        if (sender is not Button { DataContext: RecentRepository entry })
            return;
        RegistryOpen = false;
        var path = _repository is { } current && SamePath(entry.CommonDirectory, current.CommonDirectory)
            ? current.CommandDirectory : await Task.Run(() => Directory.Exists(entry.CheckoutPath) ? entry.CheckoutPath : entry.MainPath);
        if (!_closed)
            ShowRepositorySettings(entry, path);
    }

    private void ShowRepositorySettings(RecentRepository entry, string path)
    {
        var dialog = new RemoteSettingsWindow(this, _git, entry, path, GitExecutablePath);
        dialog.Saved += async target =>
        {
            if (SamePath(target.CommonDirectory, _repository?.CommonDirectory) && _openRead == null && !_writing)
                await RefreshAsync();
        };
        dialog.Show();
    }

    internal (RepositoryLocation? Checkout, IReadOnlyList<string> Remotes) RemoteContext(RecentRepository entry, string path) =>
        _repository is { } current && SamePath(entry.CommonDirectory, current.CommonDirectory) && SamePath(path, current.CommandDirectory)
            ? (current, _remotes) : (null, []);

    internal void SaveRepositoryPreferences(RecentRepository entry, string alias, GitIdentity? identity)
    {
        var index = _settings.Recent.FindIndex(saved => SamePath(saved.CommonDirectory, entry.CommonDirectory));
        if (index >= 0)
            _settings.Recent[index] = _settings.Recent[index] with { Alias = alias.Length == 0 ? null : alias };
        SetRepositoryIdentity(entry.CommonDirectory, identity);
        BindRecent(_repository?.CommonDirectory);
        UpdateAuthorCaption();
        SaveSettings();
    }

    internal GitAuthentication? GetRemoteAuthentication(string commonDirectory, string remote) =>
        _settings.RemoteAuthentications.LastOrDefault(item => SamePath(item.CommonDirectory, commonDirectory) && item.Remote == remote)?.Authentication;

    private IReadOnlyDictionary<string, GitAuthentication> TransportProfiles(RepositoryLocation target) =>
        _settings.RemoteAuthentications.Where(item => SamePath(item.CommonDirectory, target.CommonDirectory))
            .GroupBy(item => item.Remote, StringComparer.Ordinal).ToDictionary(group => group.Key, group => group.Last().Authentication, StringComparer.Ordinal);

    internal void SetRemoteAuthentication(string commonDirectory, string remote, GitAuthentication? authentication)
    {
        _settings.RemoteAuthentications.RemoveAll(item => SamePath(item.CommonDirectory, commonDirectory) && item.Remote == remote);
        if (authentication is { Kind: not GitAuthenticationKind.GitDefaults })
            _settings.RemoteAuthentications.Add(new SavedRemoteAuthentication(commonDirectory, remote, authentication));
    }

    private void SaveRemoteAuthentication(string commonDirectory, string remote, GitAuthentication? authentication)
    {
        SetRemoteAuthentication(commonDirectory, remote, authentication);
        SaveSettings();
    }
}
