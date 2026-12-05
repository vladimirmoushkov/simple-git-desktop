using System.IO;
using System.Windows;
using System.Windows.Controls;
using GitWorktreeClient.Core;
using Microsoft.Win32;

namespace GitWorktreeClient.App;

internal sealed class RemoteAuthenticationFields : StackPanel
{
    private sealed record Mode(string Name, GitAuthenticationKind Kind);

    private static readonly Mode[] Choices =
    [
        new("Git defaults", GitAuthenticationKind.GitDefaults),
        new("HTTPS · Git Credential Manager", GitAuthenticationKind.HttpsGcm),
        new("OpenSSH · private key file", GitAuthenticationKind.OpenSshKey),
        new("OpenSSH · agent or security key", GitAuthenticationKind.OpenSshAgent),
        new("Plink · Pageant or YubiKey", GitAuthenticationKind.Pageant)
    ];

    private readonly ComboBox _mode = new() { ItemsSource = Choices, DisplayMemberPath = nameof(Mode.Name), MinHeight = 32 };
    private readonly TextBox _client = new() { MinHeight = 32 };
    private readonly TextBox _key = new() { MinHeight = 32 };
    private readonly StackPanel _clientFields = new();
    private readonly StackPanel _keyFields = new();
    private readonly string? _gitPath;
    private bool _restoring;
    private GitAuthenticationKind _previous;

    internal RemoteAuthenticationFields(string? gitPath)
    {
        _gitPath = gitPath;
        Children.Add(ClientDialogs.FieldLabel("_Authentication", _mode, new Thickness(0, 8, 0, 4)));
        Children.Add(_mode);
        AddFile(_clientFields, "_SSH client", _client, true);
        AddFile(_keyFields, "_Private key file", _key, false);
        Children.Add(_clientFields);
        Children.Add(_keyFields);
        _mode.SelectionChanged += async (_, _) => await ChangeModeAsync();
        SetAuthentication(null);
    }

    private GitAuthenticationKind Kind => (_mode.SelectedItem as Mode)?.Kind ?? GitAuthenticationKind.GitDefaults;

    internal bool UsesHttpsAccount => Kind is GitAuthenticationKind.GitDefaults or GitAuthenticationKind.HttpsGcm;
    internal event Action? ModeChanged;

    internal GitAuthentication? Authentication => Kind == GitAuthenticationKind.GitDefaults ? null :
        new GitAuthentication(Kind, _clientFields.Visibility == Visibility.Visible ? _client.Text.Trim() : null,
            Kind == GitAuthenticationKind.OpenSshKey ? _key.Text.Trim() : null);

    internal void SetAuthentication(GitAuthentication? authentication)
    {
        _restoring = true;
        _mode.SelectedItem = Choices.FirstOrDefault(option => option.Kind == authentication?.Kind) ?? Choices[0];
        _client.Text = authentication?.ClientPath ?? "";
        _key.Text = authentication?.KeyPath ?? "";
        _previous = Kind;
        _restoring = false;
        UpdateFields();
        ModeChanged?.Invoke();
    }

    private async Task ChangeModeAsync()
    {
        if (_restoring)
            return;
        var kind = Kind;
        if ((kind == GitAuthenticationKind.Pageant) != (_previous == GitAuthenticationKind.Pageant))
            _client.Clear();
        _previous = kind;
        UpdateFields();
        ModeChanged?.Invoke();
        if (_clientFields.Visibility == Visibility.Visible && _client.Text.Length == 0)
        {
            var found = await Task.Run(() => FindClient(_gitPath, kind == GitAuthenticationKind.Pageant));
            if (Kind == kind && _client.Text.Length == 0)
                _client.Text = found ?? "";
        }
    }

    private void UpdateFields()
    {
        _clientFields.Visibility = Kind is GitAuthenticationKind.OpenSshKey or GitAuthenticationKind.OpenSshAgent or GitAuthenticationKind.Pageant
            ? Visibility.Visible : Visibility.Collapsed;
        _keyFields.Visibility = Kind == GitAuthenticationKind.OpenSshKey ? Visibility.Visible : Visibility.Collapsed;
    }

    private void AddFile(Panel panel, string label, TextBox input, bool executable)
    {
        var row = new DockPanel();
        var browse = new Button { Content = "Browse…", MinHeight = 32, Margin = new Thickness(6, 0, 0, 0) };
        DockPanel.SetDock(browse, Dock.Right);
        row.Children.Add(browse);
        row.Children.Add(input);
        panel.Children.Add(ClientDialogs.FieldLabel(label, input, new Thickness(0, 8, 0, 4)));
        panel.Children.Add(row);
        browse.Click += (_, _) =>
        {
            var picker = new OpenFileDialog
            {
                Title = label.Replace("_", ""), CheckFileExists = true,
                Filter = executable ? "SSH client executable (*.exe)|*.exe" : "Key files (*.*)|*.*"
            };
            if (picker.ShowDialog(Window.GetWindow(this)) == true)
                input.Text = picker.FileName;
        };
    }

    private static string? FindClient(string? gitPath, bool pageant)
    {
        var local = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles);
        var builtIn = pageant
            ? new[] { Path.Combine(local, "PuTTY-CAC", "plink.exe"), Path.Combine(local, "PuTTY", "plink.exe") }
            : new[] { Path.Combine(Environment.SystemDirectory, "OpenSSH", "ssh.exe"),
                Path.Combine(Path.GetDirectoryName(Path.GetDirectoryName(gitPath)) ?? local, "usr", "bin", "ssh.exe") };
        var name = pageant ? "plink.exe" : "ssh.exe";
        return builtIn.Concat((Environment.GetEnvironmentVariable("PATH") ?? "").Split(Path.PathSeparator)
                .Select(path => path.Trim().Trim('"')).Where(Path.IsPathFullyQualified).Select(path => Path.Combine(path, name)))
            .FirstOrDefault(File.Exists);
    }
}
