using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Platform;
using GitWorktreeClient.Workspace.Threading;

namespace GitWorktreeClient.Workspace.Settings;

/// <summary>
/// The authentication fields of a remote (R32's <c>RemoteAuthenticationFields</c>), reusable in Repository settings and
/// the clone dialog: mode, SSH client, private key file, and what was detected for the mode (Git Credential Manager,
/// the OpenSSH agent, Pageant). The host sets <see cref="Url"/> as the URL changes and reads <see cref="Value"/> and
/// <see cref="ValidationError"/>. Discovery and file checks run on workers; results apply on the UI thread, latest wins.
/// <para>
/// Embedding (clone dialog): <c>var auth = new AuthenticationFieldsViewModel(ui, ToolDiscovery.Current, () =&gt; gitPath);</c>
/// put <c>&lt;dialogs:AuthenticationFieldsView DataContext="{Binding Auth}"/&gt;</c> in the view, set
/// <c>auth.Url = urlText</c> on every change, include <c>auth.ValidationError</c> in the dialog's validation, call
/// <c>await auth.CheckAsync()</c> in OnAcceptingAsync, and after the clone
/// <c>RemoteAuthenticationStore.Save(settings, location.CommonDirectory, "origin", auth.Value)</c>.
/// </para>
/// </summary>
public sealed class AuthenticationFieldsViewModel : ObservableObject
{
    private readonly IUiDispatcher _ui;
    private readonly ToolDiscovery _discovery;
    private readonly Func<string?> _gitPath;
    private readonly LatestRequest _detection = new();
    private readonly LatestRequest _pathCheck = new();
    private AuthenticationMode _mode = AuthenticationMode.GitDefaults;
    private GitAuthenticationKind _previous = GitAuthenticationKind.GitDefaults;
    private string _clientPath = "";
    private string _keyPath = "";
    private string _url = "";
    private string? _detectionText;
    private bool _detectionOk;
    private bool _isDetecting;
    private string? _pathProblem;
    private bool _isEnabled = true;
    private bool _restoring;

    public AuthenticationFieldsViewModel(IUiDispatcher ui, ToolDiscovery discovery, Func<string?> gitPath)
    {
        _ui = ui;
        _discovery = discovery;
        _gitPath = gitPath;
        Modes = AuthenticationMode.For(discovery.Probe.Os);
    }

    public IReadOnlyList<AuthenticationMode> Modes { get; }

    public IFilePicker? Files { get; set; }

    /// <summary>Raised when the mode or a path changes (the host re-validates).</summary>
    public event Action? Changed;

    public AuthenticationMode Mode
    {
        get => _mode;
        set
        {
            if (value == null || !Set(ref _mode, value))
                return;
            OnModeChanged();
        }
    }

    public string ClientPath
    {
        get => _clientPath;
        set { if (Set(ref _clientPath, value ?? "")) OnPathChanged(); }
    }

    public string KeyPath
    {
        get => _keyPath;
        set { if (Set(ref _keyPath, value ?? "")) OnPathChanged(); }
    }

    /// <summary>The remote URL the mode must fit (set by the host).</summary>
    public string Url
    {
        get => _url;
        set
        {
            if (!Set(ref _url, value ?? ""))
                return;
            Raise(nameof(UsesHttpsAccount));
            RaiseValidation();
        }
    }

    public bool IsEnabled { get => _isEnabled; set => Set(ref _isEnabled, value); }

    public bool ShowClient => _mode.Kind is GitAuthenticationKind.OpenSshKey or GitAuthenticationKind.OpenSshAgent or GitAuthenticationKind.Pageant;
    public bool ShowKey => _mode.Kind == GitAuthenticationKind.OpenSshKey;
    public string ClientLabel => _mode.Kind == GitAuthenticationKind.Pageant ? "Plink client" : "SSH client";
    public string ModeDescription => _mode.Description;

    /// <summary>The HTTPS account field applies (Git defaults or GCM with an HTTPS URL).</summary>
    public bool UsesHttpsAccount => _mode.Kind is GitAuthenticationKind.GitDefaults or GitAuthenticationKind.HttpsGcm && RemoteUrls.IsHttps(_url);

    /// <summary>What was found for this mode ("The Windows OpenSSH Authentication Agent service is running.").</summary>
    public string? DetectionText { get => _detectionText; private set { if (Set(ref _detectionText, value)) Raise(nameof(HasDetection)); } }
    public bool HasDetection => !string.IsNullOrEmpty(_detectionText);
    public bool DetectionOk { get => _detectionOk; private set => Set(ref _detectionOk, value); }
    public bool IsDetecting { get => _isDetecting; private set => Set(ref _isDetecting, value); }

    /// <summary>Null for Git defaults; otherwise the mode with only the paths it uses.</summary>
    public GitAuthentication? Value => _mode.Kind switch
    {
        GitAuthenticationKind.GitDefaults => null,
        GitAuthenticationKind.HttpsGcm => new GitAuthentication(GitAuthenticationKind.HttpsGcm),
        GitAuthenticationKind.OpenSshKey => new GitAuthentication(_mode.Kind, _clientPath.Trim(), _keyPath.Trim()),
        _ => new GitAuthentication(_mode.Kind, _clientPath.Trim())
    };

    /// <summary>The mode does not fit the URL, or a path is missing or does not exist (checked on a worker).</summary>
    public string? ValidationError
    {
        get
        {
            var url = _url.Trim();
            if (_mode.Kind == GitAuthenticationKind.HttpsGcm && url.Length > 0 && !RemoteUrls.IsHttps(url))
                return "Choose an HTTPS URL for Git Credential Manager.";
            if (ShowClient && url.Length > 0 && !RemoteUrls.IsSsh(url))
                return "Choose an SSH URL for this authentication method.";
            if (ShowClient && _clientPath.Trim().Length == 0)
                return $"Choose the {ClientLabel.ToLowerInvariant()}.";
            if (ShowKey && _keyPath.Trim().Length == 0)
                return "Choose the private key file.";
            return _pathProblem;
        }
    }

    public string? ClientError => ShowClient && _pathProblem is { } problem && problem.Contains("client", StringComparison.Ordinal) ? problem : null;
    public string? KeyError => ShowKey && _pathProblem is { } problem && problem.Contains("key", StringComparison.Ordinal) ? problem : null;

    /// <summary>Shows a saved mode without auto-filling or clearing anything.</summary>
    public void SetValue(GitAuthentication? authentication)
    {
        _restoring = true;
        Mode = Modes.FirstOrDefault(mode => mode.Kind == (authentication?.Kind ?? GitAuthenticationKind.GitDefaults))
               ?? AuthenticationMode.GitDefaults;
        ClientPath = authentication?.ClientPath ?? "";
        KeyPath = authentication?.KeyPath ?? "";
        _previous = _mode.Kind;
        _restoring = false;
        RaiseFields();
        Detect(autofill: false);
        CheckPaths();
    }

    /// <summary>Re-checks the paths on a worker and returns the first problem (call before saving).</summary>
    public async Task<string?> CheckAsync(CancellationToken token = default)
    {
        var value = Value;
        var url = _url.Trim();
        var probe = _discovery.Probe;
        var (paths, full) = await Task.Run(() => (value == null ? null : PathProblem(value, probe),
            url.Length == 0 ? null : AuthenticationRules.Problem(value, url, probe)), token).ConfigureAwait(true);
        _pathCheck.Cancel();
        SetPathProblem(paths);
        return ValidationError ?? full;
    }

    public async Task BrowseClientAsync()
    {
        if (Files == null)
            return;
        var os = _discovery.Probe.Os;
        var filters = os == OsFamily.Windows
            ? new[] { new FileFilter(_mode.Kind == GitAuthenticationKind.Pageant ? "Plink (plink.exe)" : "SSH client (*.exe)", ["*.exe"]) }
            : null;
        var start = _clientPath.Length > 0 ? Path.GetDirectoryName(_clientPath) : null;
        if (await Files.PickFileAsync($"Choose the {ClientLabel.ToLowerInvariant()}", start, filters).ConfigureAwait(true) is { } picked)
            ClientPath = picked;
    }

    public async Task BrowseKeyAsync()
    {
        if (Files == null)
            return;
        var start = _keyPath.Length > 0 ? Path.GetDirectoryName(_keyPath) : DefaultKeyFolder();
        if (await Files.PickFileAsync("Choose the private key file", start, [new FileFilter("Key files", ["*"])]).ConfigureAwait(true) is { } picked)
            KeyPath = picked;
    }

    private string? DefaultKeyFolder() => _discovery.Probe.Folder(KnownFolder.Home) is { Length: > 0 } home
        ? OsPaths.Join(_discovery.Probe.Os, home, ".ssh") : null;

    private void OnModeChanged()
    {
        if (_restoring)
            return;
        var kind = _mode.Kind;
        // R32: switching to or from Pageant clears the client path (Plink and OpenSSH clients are not interchangeable).
        if ((kind == GitAuthenticationKind.Pageant) != (_previous == GitAuthenticationKind.Pageant) && _clientPath.Length > 0)
        {
            _clientPath = "";
            Raise(nameof(ClientPath));
        }
        _previous = kind;
        _pathProblem = null;
        RaiseFields();
        Detect(autofill: true);
        CheckPaths();
        Changed?.Invoke();
    }

    private void OnPathChanged()
    {
        if (_restoring)
            return;
        CheckPaths();
        RaiseValidation();
        Changed?.Invoke();
    }

    /// <summary>Finds the client (auto-filling an empty field) and describes the agent, Pageant or GCM, on a worker.</summary>
    private void Detect(bool autofill)
    {
        var ticket = _detection.Begin();
        var kind = _mode.Kind;
        var gitPath = _gitPath();
        if (kind == GitAuthenticationKind.GitDefaults)
        {
            DetectionText = null;
            IsDetecting = false;
            return;
        }
        IsDetecting = true;
        _ = Task.Run(() =>
        {
            string? client = null;
            AgentStatus status;
            switch (kind)
            {
                case GitAuthenticationKind.HttpsGcm:
                    var manager = _discovery.CredentialManager(gitPath);
                    status = new AgentStatus(manager.Available, manager.Description);
                    break;
                case GitAuthenticationKind.Pageant:
                    client = _discovery.SshClients(SshClientKind.Plink, gitPath).FirstOrDefault();
                    status = _discovery.Pageant();
                    break;
                case GitAuthenticationKind.OpenSshAgent:
                    client = _discovery.SshClients(SshClientKind.OpenSsh, gitPath).FirstOrDefault();
                    status = _discovery.OpenSshAgent();
                    break;
                default:
                    client = _discovery.SshClients(SshClientKind.OpenSsh, gitPath).FirstOrDefault();
                    status = new AgentStatus(true, client == null ? "No OpenSSH client was found." : "");
                    break;
            }
            if (client == null && kind is not GitAuthenticationKind.HttpsGcm)
                status = status with
                {
                    Available = false,
                    Description = (kind == GitAuthenticationKind.Pageant
                        ? "Plink was not found. Install PuTTY (or PuTTY-CAC for a YubiKey) or choose plink.exe."
                        : "No OpenSSH client was found. Choose the ssh program.") +
                        (status.Description.Length > 0 && kind != GitAuthenticationKind.OpenSshKey ? " " + status.Description : "")
                };
            _ui.Post(() =>
            {
                if (!ticket.IsCurrent || _mode.Kind != kind)
                    return;
                IsDetecting = false;
                DetectionText = status.Description.Length > 0 ? status.Description : null;
                DetectionOk = status.Available;
                if (autofill && client != null && _clientPath.Length == 0 && ShowClient)
                    ClientPath = client;
            });
        }, ticket.Token);
    }

    private void CheckPaths()
    {
        var ticket = _pathCheck.Begin();
        var value = Value;
        var probe = _discovery.Probe;
        if (value == null || value.Kind == GitAuthenticationKind.HttpsGcm)
        {
            SetPathProblem(null);
            return;
        }
        _ = Task.Run(() =>
        {
            var problem = PathProblem(value, probe);
            _ui.Post(() =>
            {
                if (ticket.IsCurrent)
                    SetPathProblem(problem);
            });
        }, ticket.Token);
    }

    private static string? PathProblem(GitAuthentication value, ISystemProbe probe)
    {
        if (value.Kind == GitAuthenticationKind.HttpsGcm || value.Kind == GitAuthenticationKind.GitDefaults)
            return null;
        if (!string.IsNullOrWhiteSpace(value.ClientPath) && !AuthenticationRules.IsClient(value.ClientPath, probe))
            return "Choose an installed SSH client executable.";
        if (value.Kind == GitAuthenticationKind.OpenSshKey && !string.IsNullOrWhiteSpace(value.KeyPath) &&
            !(OsPaths.IsAbsolute(probe.Os, value.KeyPath) && probe.FileExists(value.KeyPath)))
            return "Choose an existing private key file.";
        return null;
    }

    private void SetPathProblem(string? problem)
    {
        if (_pathProblem == problem)
            return;
        _pathProblem = problem;
        RaiseValidation();
    }

    private void RaiseFields()
    {
        Raise(nameof(ShowClient));
        Raise(nameof(ShowKey));
        Raise(nameof(ClientLabel));
        Raise(nameof(ModeDescription));
        Raise(nameof(UsesHttpsAccount));
        RaiseValidation();
    }

    private void RaiseValidation()
    {
        Raise(nameof(ValidationError));
        Raise(nameof(ClientError));
        Raise(nameof(KeyError));
    }
}
