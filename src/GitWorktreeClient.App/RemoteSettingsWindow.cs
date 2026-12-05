using System.Diagnostics;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using GitWorktreeClient.Core;

namespace GitWorktreeClient.App;

internal sealed class RemoteSettingsWindow : Window
{
    private sealed record IdentityItem(GitIdentity? Profile)
    {
        public string Caption => Profile == null ? MainWindow.AutomaticIdentity : MainWindow.IdentityCaption(Profile);
    }

    private readonly MainWindow _owner;
    private readonly GitRepository? _git;
    private readonly RecentRepository _entry;
    private readonly string _path;
    private readonly TextBox _alias = new() { MinHeight = 32 };
    private readonly ComboBox _identity = new() { MinHeight = 32, DisplayMemberPath = nameof(IdentityItem.Caption) };
    private readonly ComboBox _remote = new() { MinHeight = 32 };
    private readonly TextBox _url = new() { MinHeight = 32 };
    private readonly ComboBox _account = new() { IsEditable = true, MinHeight = 32 };
    private readonly StackPanel _accountFields = new();
    private readonly RemoteAuthenticationFields _authentication;
    private readonly Button _save = new() { Content = "_Save", MinHeight = 32, IsDefault = true };
    private readonly Button _accounts = new() { Content = "_GitHub accounts…", MinHeight = 32 };
    private readonly Button _check = new() { Content = "_Test saved remote", MinHeight = 32 };
    private readonly Button _website = new() { ToolTip = "Open repository website" };
    private readonly Button _cancel = new() { Content = "Cancel", MinHeight = 32 };
    private readonly ProgressBar _progress = new() { Height = 3, Visibility = Visibility.Hidden };
    private readonly ProgressBar _accountProgress = new() { Height = 3, Visibility = Visibility.Hidden };
    private readonly TextBlock _status = new() { TextWrapping = TextWrapping.Wrap, MinHeight = 19, Margin = new Thickness(0, 7, 0, 0) };
    private CancellationTokenSource? _operation;
    private CancellationTokenSource? _accountRead;
    private bool _accountsLoaded;
    private RepositoryLocation? _repository;
    private bool _canCancel;
    private bool _closed;
    private bool _populating;
    private bool _hasRemote;
    private GitRemote? _savedRemote;
    private GitAuthentication? _savedAuthentication;

    public event Action<RepositoryLocation>? Saved;

    public RemoteSettingsWindow(MainWindow owner, GitRepository? git, RecentRepository entry, string path, string? gitPath)
    {
        _owner = owner;
        Owner = owner;
        _git = git;
        _entry = entry;
        _path = path;
        _authentication = new RemoteAuthenticationFields(gitPath);
        _alias.Text = entry.Alias ?? "";
        Title = $"Repository settings · {entry.Caption}";
        Width = 565;
        MaxHeight = SystemParameters.WorkArea.Height * 0.94;
        SizeToContent = SizeToContent.Height;
        ResizeMode = ResizeMode.NoResize;
        WindowStartupLocation = WindowStartupLocation.CenterOwner;
        ShowInTaskbar = false;
        SetResourceReference(BackgroundProperty, "AppPanel");
        SetResourceReference(ForegroundProperty, "AppText");

        var panel = new StackPanel { Margin = new Thickness(18) };
        Content = new ScrollViewer { Content = panel, VerticalScrollBarVisibility = ScrollBarVisibility.Auto };
        panel.Children.Add(new TextBlock { Text = path, TextTrimming = TextTrimming.CharacterEllipsis, ToolTip = path });
        AddField(panel, "_Alias", _alias);
        var identityRow = new DockPanel();
        var editIdentities = new Button { Content = "Edit identities…", MinHeight = 32, Margin = new Thickness(6, 0, 0, 0) };
        DockPanel.SetDock(editIdentities, Dock.Right);
        identityRow.Children.Add(editIdentities);
        identityRow.Children.Add(_identity);
        panel.Children.Add(ClientDialogs.FieldLabel("Commit _identity", _identity, new Thickness(0, 9, 0, 3)));
        panel.Children.Add(identityRow);
        BindIdentity(_owner.RepositoryIdentity(entry.CommonDirectory));
        editIdentities.Click += (_, _) => BindIdentity(_owner.EditAuthorProfiles(this, (_identity.SelectedItem as IdentityItem)?.Profile));

        panel.Children.Add(new Separator { Margin = new Thickness(0, 12, 0, 0) });
        _progress.SetResourceReference(StyleProperty, "ReadProgress");
        _accountProgress.SetResourceReference(StyleProperty, "ReadProgress");
        panel.Children.Add(_progress);
        panel.Children.Add(_status);
        AddField(panel, "_Remote", _remote);
        AddField(panel, "Repository _URL", _url);
        panel.Children.Add(_authentication);
        AddField(_accountFields, "HTTPS _account", _account);
        _accountFields.Children.Add(_accountProgress);
        panel.Children.Add(_accountFields);
        var actions = new WrapPanel { Margin = new Thickness(0, 12, 0, 9) };
        _save.SetResourceReference(StyleProperty, "CommitActionButton");
        _website.SetResourceReference(StyleProperty, "IconButton");
        _website.SetResourceReference(ContentControl.ContentProperty, "ExportGlyph");
        AutomationProperties.SetName(_website, "Open repository website");
        foreach (var button in new[] { _save, _accounts, _check, _website, _cancel })
        {
            button.Margin = new Thickness(0, 0, 6, 0);
            actions.Children.Add(button);
        }
        panel.Children.Add(actions);
        AutomationProperties.SetLiveSetting(_status, AutomationLiveSetting.Polite);

        Loaded += async (_, _) =>
        {
            _ = LoadGlobalIdentityAsync();
            if (_git != null)
                await RunAsync("Loading the saved remote URL and authentication…", true, InitializeAsync);
            else
                _status.Text = "Choose Git in Settings to edit the remote.";
        };
        Closed += (_, _) =>
        {
            _closed = true;
            if (_canCancel && _operation != null)
                _ = _operation.CancelAsync();
            CancelAccountRead();
        };
        _remote.SelectionChanged += async (_, _) =>
        {
            if (!_populating && _remote.SelectedItem is string name)
                await RunAsync("Loading the saved remote URL and authentication…", true, token => ReadRemoteAsync(name, token));
        };
        _url.TextChanged += (_, _) => AuthenticationChanged();
        _authentication.ModeChanged += AuthenticationChanged;
        _account.DropDownOpened += async (_, _) => await LoadAccountsAsync();
        _save.Click += async (_, _) =>
        {
            if (_canCancel && _operation != null)
                SavePreferences();
            else
                await RunAsync("Saving repository settings…", false, SaveAsync);
        };
        _check.Click += async (_, _) => await RunAsync("Checking the remote connection…", true, CheckAsync);
        _website.Click += async (_, _) => await RunAsync("Opening repository website…", true, OpenWebsiteAsync);
        _accounts.Click += (_, _) => OpenAccounts();
        _cancel.Click += (_, _) =>
        {
            if (_canCancel && _operation != null)
                _ = _operation.CancelAsync();
            else if (_operation == null)
                Close();
        };
        UpdateControls();
    }

    private async Task LoadGlobalIdentityAsync()
    {
        await _owner.LoadGlobalAuthorHintAsync();
        if (!_closed)
            BindIdentity((_identity.SelectedItem as IdentityItem)?.Profile);
    }

    private void BindIdentity(GitIdentity? selected)
    {
        var identities = new[] { new IdentityItem(null) }
            .Concat(_owner.AvailableAuthorProfiles().Select(identity => new IdentityItem(identity))).ToArray();
        _identity.ItemsSource = identities;
        _identity.SelectedItem = identities.FirstOrDefault(item => item.Profile == selected) ?? identities[0];
    }

    private static void AddField(Panel panel, string label, Control field)
    {
        panel.Children.Add(ClientDialogs.FieldLabel(label, field, new Thickness(0, 9, 0, 3)));
        field.Margin = new Thickness(0, 0, 0, 4);
        AutomationProperties.SetName(field, label.Replace("_", ""));
        panel.Children.Add(field);
    }

    private async Task InitializeAsync(CancellationToken token)
    {
        var (existing, rememberedRemotes) = _owner.RemoteContext(_entry, _path);
        var checkout = existing ?? await _git!.OpenAsync(_path, token);
        if (!MainWindow.SamePath(checkout.CommonDirectory, _entry.CommonDirectory))
            throw new GitException("This path belongs to a different repository. Add that checkout to the registry to edit its remote.", 1);
        _repository = checkout;
        var names = rememberedRemotes.Count > 0 ? rememberedRemotes : await _git!.ListRemotesAsync(checkout, token);
        token.ThrowIfCancellationRequested();
        _hasRemote = names.Count > 0;
        _populating = true;
        _remote.ItemsSource = _hasRemote ? names : ["origin"];
        _remote.SelectedItem = names.Contains("origin") || !_hasRemote ? "origin" : names[0];
        _populating = false;
        if (_hasRemote)
            await ReadRemoteAsync((string)_remote.SelectedItem, token);
    }

    private async Task ReadRemoteAsync(string name, CancellationToken token)
    {
        _savedRemote = null;
        _savedAuthentication = _owner.GetRemoteAuthentication(_repository!.CommonDirectory, name);
        _authentication.SetAuthentication(_savedAuthentication);
        _url.Clear();
        _account.ItemsSource = null;
        _account.Text = "";
        var remote = await _git!.GetRemoteAsync(_repository!, name, token);
        token.ThrowIfCancellationRequested();
        _savedRemote = remote;
        _url.Text = remote.Url;
        _account.Text = remote.Account;
    }

    private async Task LoadAccountsAsync()
    {
        if (!IsGitHub() || _git == null || _accountsLoaded || _accountRead != null)
            return;
        using var read = new CancellationTokenSource();
        _accountRead = read;
        _accountProgress.Visibility = Visibility.Visible;
        try
        {
            var choices = await _git.ListGitHubAccountsAsync(read.Token);
            if (_closed || read.IsCancellationRequested)
                return;
            var account = _account.Text;
            _account.ItemsSource = choices;
            _account.Text = account;
            _accountsLoaded = true;
        }
        catch (Exception ex) when (ex is OperationCanceledException || MainWindow.IsWorkflowError(ex)) { }
        finally
        {
            _accountRead = null;
            _accountProgress.Visibility = Visibility.Hidden;
        }
    }

    private void AuthenticationChanged()
    {
        if (!IsGitHub())
            CancelAccountRead();
        UpdateControls();
    }

    private void CancelAccountRead()
    {
        if (_accountRead != null)
            _ = _accountRead.CancelAsync();
        _accountsLoaded = false;
        _accountProgress.Visibility = Visibility.Hidden;
    }

    private bool IsGitHub() => _authentication.UsesHttpsAccount &&
        GitRemote.TryGetHttpsUrl(_url.Text.Trim(), out var url) && url!.Host == "github.com";

    private void OpenAccounts()
    {
        if (!IsGitHub() || _git == null)
            return;
        var window = new AccountsWindow(_git) { Owner = this };
        window.Closed += async (_, _) =>
        {
            _accountsLoaded = false;
            if (!_closed)
                await LoadAccountsAsync();
        };
        window.Show();
    }

    private async Task SaveAsync(CancellationToken token)
    {
        if (_git is { } git && _repository is { } target && _remote.SelectedItem is string name &&
            (!_hasRemote || _savedRemote?.Name == name))
        {
            var url = _url.Text.Trim();
            var account = _authentication.UsesHttpsAccount && GitRemote.TryGetHttpsUrl(url, out _) ? _account.Text.Trim() : "";
            var remote = new GitRemote(name, url, account);
            var authentication = _authentication.Authentication;
            if ((_hasRemote || url.Length != 0) && (remote != _savedRemote || authentication != _savedAuthentication))
            {
                if (url.Length == 0)
                    throw new ArgumentException("Enter a repository URL.");
                if (authentication != null)
                    await Task.Run(() => authentication.Validate(url));
                if (remote != _savedRemote)
                    await git.SaveRemoteAsync(target, remote, add: !_hasRemote);
                _owner.SetRemoteAuthentication(target.CommonDirectory, name, authentication);
                _savedRemote = remote;
                _savedAuthentication = authentication;
                _hasRemote = true;
                Saved?.Invoke(target);
            }
        }
        SavePreferences();
        _status.Text = "Repository settings saved";
    }

    private void SavePreferences() =>
        _owner.SaveRepositoryPreferences(_entry, _alias.Text.Trim(), (_identity.SelectedItem as IdentityItem)?.Profile);

    private async Task CheckAsync(CancellationToken token)
    {
        if (_repository is not { } target || _remote.SelectedItem is not string name)
            return;
        await _git!.CheckRemoteAsync(target, name, token, _savedAuthentication);
        _status.Text = "Connection succeeded";
    }

    private async Task OpenWebsiteAsync(CancellationToken token)
    {
        if (_repository is not { } target || _remote.SelectedItem is not string name)
            return;
        var page = await _git!.GetRemotePageForAsync(target, name, token);
        if (page == null)
        {
            _status.Text = "This remote has no website.";
            return;
        }
        await Task.Run(() => Process.Start(new ProcessStartInfo { FileName = page.AbsoluteUri, UseShellExecute = true })?.Dispose(), token);
    }

    private async Task RunAsync(string caption, bool canCancel, Func<CancellationToken, Task> action)
    {
        if (_operation != null || _closed)
            return;
        using var operation = new CancellationTokenSource();
        _operation = operation;
        _canCancel = canCancel;
        _status.SetResourceReference(TextBlock.ForegroundProperty, "AppMuted");
        _status.Text = caption;
        UpdateControls();
        try
        {
            await action(operation.Token);
            if (_status.Text == caption)
                _status.Text = "";
        }
        catch (OperationCanceledException) { _status.Text = "Cancelled"; }
        catch (Exception ex) when (MainWindow.IsWorkflowError(ex) || ex is System.ComponentModel.Win32Exception)
        {
            _status.SetResourceReference(TextBlock.ForegroundProperty, "AppError");
            _status.Text = ex.Message;
        }
        finally
        {
            _operation = null;
            UpdateControls();
        }
    }

    private void UpdateControls()
    {
        var idle = _operation == null;
        var ready = idle && _repository != null && (!_hasRemote || _savedRemote?.Name == (_remote.SelectedItem as string));
        _remote.IsEnabled = idle && _repository != null;
        _url.IsEnabled = ready;
        _authentication.IsEnabled = ready;
        var https = _authentication.UsesHttpsAccount && GitRemote.TryGetHttpsUrl(_url.Text.Trim(), out _);
        _accountFields.Visibility = https ? Visibility.Visible : Visibility.Collapsed;
        _account.IsEnabled = ready && https;
        _alias.IsEnabled = _identity.IsEnabled = _save.IsEnabled = idle || _canCancel;
        _save.Content = idle ? "_Save" : "_Save alias and identity";
        _accounts.Visibility = IsGitHub() ? Visibility.Visible : Visibility.Collapsed;
        _accounts.IsEnabled = ready;
        _check.IsEnabled = ready && _hasRemote;
        _website.IsEnabled = ready && _hasRemote;
        _cancel.IsEnabled = idle || _canCancel;
        _cancel.Content = idle ? "Close" : "Cancel";
        _progress.Visibility = idle ? Visibility.Hidden : Visibility.Visible;
    }
}
