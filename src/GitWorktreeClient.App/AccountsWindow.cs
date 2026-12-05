using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using GitWorktreeClient.Core;

namespace GitWorktreeClient.App;

internal sealed class AccountsWindow : Window
{
    private readonly GitRepository _git;
    private readonly ListBox _accounts = new() { MinHeight = 95 };
    private readonly Button _signIn = new() { Content = "Sign in in browser", MinHeight = 32, Margin = new Thickness(0, 0, 6, 0) };
    private readonly Button _forget = new() { Content = "Forget selected…", MinHeight = 32, Margin = new Thickness(0, 0, 6, 0) };
    private readonly TextBlock _status = new() { TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 7, 0, 0) };
    private readonly CancellationTokenSource _lifetime = new();
    private bool _busy;
    private bool _available;

    public AccountsWindow(GitRepository git)
    {
        _git = git;
        Title = "GitHub accounts";
        Width = 480;
        SizeToContent = SizeToContent.Height;
        ResizeMode = ResizeMode.NoResize;
        WindowStartupLocation = WindowStartupLocation.CenterOwner;
        ShowInTaskbar = false;
        SetResourceReference(BackgroundProperty, "AppPanel");
        SetResourceReference(ForegroundProperty, "AppText");

        var panel = new StackPanel { Margin = new Thickness(18) };
        Content = panel;
        panel.Children.Add(new TextBlock
        {
            Text = "github.com", FontWeight = FontWeights.SemiBold, FontSize = 17, Margin = new Thickness(0, 0, 0, 5)
        });
        panel.Children.Add(new TextBlock
        {
            Text = "Git Credential Manager remembers HTTPS sign-ins in your configured credential store. The standard Windows store is Windows Credential Manager.",
            TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 0, 0, 10)
        });
        AutomationProperties.SetName(_accounts, "Saved GitHub accounts");
        panel.Children.Add(_accounts);

        var actions = new WrapPanel { Margin = new Thickness(0, 9, 0, 0) };
        actions.Children.Add(_signIn);
        actions.Children.Add(_forget);
        var close = new Button { Content = "Close", IsCancel = true, MinHeight = 32 };
        actions.Children.Add(close);
        panel.Children.Add(actions);
        panel.Children.Add(_status);
        _accounts.SelectionChanged += (_, _) => UpdateButtons();
        _signIn.Click += async (_, _) => await RunAsync(SignInAsync);
        _forget.Click += async (_, _) => await ForgetAsync();
        Loaded += async (_, _) => await RunAsync(LoadAsync);
        Closed += (_, _) => _ = _lifetime.CancelAsync();
        UpdateButtons();
    }

    private async Task LoadAsync()
    {
        await _git.CredentialManagerVersionAsync(_lifetime.Token);
        _available = true;
        await RefreshAsync();
    }

    private async Task SignInAsync()
    {
        _status.Text = "Waiting for the browser sign-in…";
        await _git.SignInToGitHubAsync(_lifetime.Token);
        await RefreshAsync();
    }

    private async Task ForgetAsync()
    {
        if (_accounts.SelectedItem is not string account)
            return;
        if (MessageBox.Show(this, $"Forget the saved github.com credential for {account}?\n\nOther Git tools using this saved account may need to sign in again.",
                "Forget GitHub account", MessageBoxButton.YesNo, MessageBoxImage.Question, MessageBoxResult.No) != MessageBoxResult.Yes)
            return;

        await RunAsync(async () =>
        {
            await _git.ForgetGitHubAccountAsync(account);
            await RefreshAsync();
        });
    }

    private async Task RefreshAsync()
    {
        var accounts = await _git.ListGitHubAccountsAsync(_lifetime.Token);
        _accounts.ItemsSource = accounts;
        _status.Text = accounts.Count == 0 ? "No GitHub accounts saved" : $"{accounts.Count:N0} saved GitHub account(s)";
    }

    private async Task RunAsync(Func<Task> action)
    {
        if (_busy)
            return;
        _busy = true;
        UpdateButtons();
        try { await action(); }
        catch (OperationCanceledException) { }
        catch (Exception ex) when (MainWindow.IsWorkflowError(ex))
        {
            _status.Text = ex.Message;
            _status.SetResourceReference(TextBlock.ForegroundProperty, "AppError");
        }
        finally
        {
            _busy = false;
            UpdateButtons();
        }
    }

    private void UpdateButtons()
    {
        _signIn.IsEnabled = _available && !_busy;
        _forget.IsEnabled = _available && !_busy && _accounts.SelectedItem is string;
    }
}
