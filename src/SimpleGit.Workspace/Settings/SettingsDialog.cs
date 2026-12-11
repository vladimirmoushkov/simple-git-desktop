using System.Collections.ObjectModel;
using SimpleGit.Core;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Platform;

namespace SimpleGit.Workspace.Settings;

/// <summary>An identity in a choice list: Automatic (null), the app default, a profile, or a detected identity.</summary>
public sealed record IdentityChoice(string Caption, RepositoryIdentityChoice Choice, string? Detail = null)
{
    public GitIdentity? Identity => Choice.Profile;
    public bool HasDetail => !string.IsNullOrEmpty(Detail);
    public override string ToString() => Caption;
}

/// <summary>
/// Settings (PARITY §10): Git executable, editor, default commit identity, theme, and "Edit identities…". It opens at
/// once with the saved values; tool discovery and the Git identity read fill in from the background (inconsistency 26).
/// The theme applies live and is reverted on Cancel. Identity edits made through "Edit identities…" are kept with this
/// dialog and written only by its Save (inconsistency 15). Save validates both paths and runs <c>git --version</c>
/// (8 s, cancellable), then stores, switches Git if it changed, and shows "Settings saved". The About group names the
/// version and edition, holds "Check for updates" (saved by Save; absent in the Microsoft Store edition) and Copy
/// diagnostics, which copies at once and says so under the button.
/// </summary>
public sealed class SettingsDialog : DialogViewModel
{
    private readonly SettingsFeature _feature;
    private readonly ThemePreference _originalTheme;
    private readonly string? _savedGit;
    private readonly GitIdentity? _initialDefault;
    private IdentityEditor? _identityEdits;
    private GitIdentity? _gitGlobal;
    private string _gitPath;
    private string _editorPath;
    private ThemePreference _theme;
    private IdentityChoice _defaultIdentity;
    private bool _isDiscovering = true;
    private string? _gitHint;
    private string? _editorHint;
    private string? _gitError;
    private string? _editorError;
    private bool _accepted;
    private bool _checkForUpdates;
    private string? _diagnosticsStatus;

    public SettingsDialog(SettingsFeature feature) : base("Settings")
    {
        _feature = feature;
        var settings = feature.Settings.Current;
        Subtitle = "Repositories inherit the default identity. Git worktree and repository settings can supply their own values.";
        PrimaryText = "Save";
        Width = 560;
        _savedGit = settings.GitPath;
        _initialDefault = CommitIdentities.Default(settings);
        _gitPath = settings.GitPath ?? "";
        _editorPath = settings.EditorPath ?? "";
        _originalTheme = feature.Theme.Preference;
        _theme = settings.Theme;
        _checkForUpdates = settings.CheckForUpdates;
        AboutText = $"Simple Git Desktop {ReleaseVersion.Running?.ToString() ?? "(version unknown)"}";
        EditionText = DiagnosticsReport.Edition(feature.Os, feature.Updates.Packaged, DiagnosticsReport.ProcessName());
        feature.DiagnosticsCopied += OnDiagnosticsCopied;
        GitHint = "Looking for Git installations…";
        EditorHint = "Looking for editors…";
        IdentityChoices = [];
        _defaultIdentity = RebuildIdentityChoices(CommitIdentities.Default(settings));
        _ = DiscoverAsync();
    }

    public ObservableCollection<string> GitCandidates { get; } = [];
    public ObservableCollection<string> EditorCandidates { get; } = [];
    public ObservableCollection<IdentityChoice> IdentityChoices { get; }

    /// <summary>Discovery or the Git identity read is still running (the lists may grow).</summary>
    public bool IsDiscovering { get => _isDiscovering; private set => Set(ref _isDiscovering, value); }

    /// <summary>Empty means automatic (the first Git found).</summary>
    public string GitPath
    {
        get => _gitPath;
        set { if (Set(ref _gitPath, value?.Trim() ?? "")) { GitError = null; Error = null; RaiseCanAccept(); } }
    }

    /// <summary>Empty means the OS default editor.</summary>
    public string EditorPath
    {
        get => _editorPath;
        set
        {
            if (!Set(ref _editorPath, value?.Trim() ?? ""))
                return;
            EditorError = null;
            Error = null;
            UpdateEditorHint();
            RaiseCanAccept();
        }
    }

    public string? GitHint { get => _gitHint; private set => Set(ref _gitHint, value); }
    public string? EditorHint { get => _editorHint; private set => Set(ref _editorHint, value); }
    public string? GitError { get => _gitError; private set { if (Set(ref _gitError, value)) Raise(nameof(HasGitError)); } }
    public string? EditorError { get => _editorError; private set { if (Set(ref _editorError, value)) Raise(nameof(HasEditorError)); } }
    public bool HasGitError => _gitError != null;
    public bool HasEditorError => _editorError != null;

    public string GitPlaceholder => _feature.Os == OsFamily.Windows ? "Automatic (git.exe from Git for Windows or PATH)" : "Automatic (git on PATH)";
    public string EditorPlaceholder => _feature.Os switch
    {
        OsFamily.Windows => "System default (Notepad)",
        OsFamily.MacOS => "System default text editor",
        _ => "System default (xdg-open)"
    };

    public IdentityChoice DefaultIdentity
    {
        get => _defaultIdentity;
        set { if (value != null) Set(ref _defaultIdentity, value); }
    }

    /// <summary>
    /// Selects a choice from the rebuilt list and always tells the view: rebuilding clears the list, which clears the
    /// combo box's selection, and the new choice is an equal record, so a plain setter would see no change and the box
    /// would stay blank (QA D10).
    /// </summary>
    private void SelectDefault(IdentityChoice choice)
    {
        _defaultIdentity = choice;
        Raise(nameof(DefaultIdentity));
    }

    /// <summary>System, Light or Dark; applied to the window at once.</summary>
    public ThemePreference Theme
    {
        get => _theme;
        set
        {
            if (!Set(ref _theme, value))
                return;
            _feature.Theme.Preference = value;
            Raise(nameof(IsSystemTheme));
            Raise(nameof(IsLightTheme));
            Raise(nameof(IsDarkTheme));
        }
    }

    public bool IsSystemTheme { get => _theme == ThemePreference.System; set { if (value) Theme = ThemePreference.System; } }
    public bool IsLightTheme { get => _theme == ThemePreference.Light; set { if (value) Theme = ThemePreference.Light; } }
    public bool IsDarkTheme { get => _theme == ThemePreference.Dark; set { if (value) Theme = ThemePreference.Dark; } }

    /// <summary>"Simple Git Desktop 0.34.0" in the About group.</summary>
    public string AboutText { get; }

    /// <summary>
    /// The legal notices in the About group (GPL-3.0 section 5(d)): the copyright, that the program is free software under
    /// the GPL version 3 or later without a warranty, and where to read the license and the notices of the included software.
    /// The Rust edition shows the same text (<c>SettingsDialog::LICENCE_TEXT</c>).
    /// </summary>
    public const string CopyrightText = "Copyright \u00a9 2026 Vladimir Moushkov";

    public const string LicenseText = "Free software under the GNU General Public License, version 3 or later. This program comes with no warranty.";

    public static readonly string LicenseWhereText =
        $"The license text and the notices of the included software are in the licenses folder of the installation, and at github.com/{UpdateCheck.ProjectSlug}.";

    /// <summary>The edition beside it: "Windows MSI or zip", "Microsoft Store package", "macOS", "Linux".</summary>
    public string EditionText { get; }

    /// <summary>"Check for updates" is shown: not in the Microsoft Store edition, which the Store updates.</summary>
    public bool ShowCheckForUpdates => _feature.Updates.IsOffered;

    public string CheckForUpdatesLabel => UpdateCheck.SettingLabel;
    public string CheckForUpdatesHint => UpdateCheck.SettingHint;

    /// <summary>Ask GitHub for a newer release once a day; saved with Save.</summary>
    public bool CheckForUpdates { get => _checkForUpdates; set => Set(ref _checkForUpdates, value); }

    /// <summary>The line under Copy diagnostics: what it copies, then that it was copied.</summary>
    public string DiagnosticsHint => _diagnosticsStatus ?? DiagnosticsAbout;

    public const string DiagnosticsAbout = "For a bug report: versions, system and Git, without names, emails or repository paths.";
    public const string DiagnosticsCopiedText = "Copied to the clipboard. Paste it into your bug report.";

    private void OnDiagnosticsCopied()
    {
        _diagnosticsStatus = DiagnosticsCopiedText;
        Raise(nameof(DiagnosticsHint));
    }

    /// <summary>Identity edits made in this dialog and not saved yet.</summary>
    public bool HasIdentityEdits => _identityEdits?.IsDirty == true;

    public override bool CanAccept => base.CanAccept && GitError == null && EditorError == null;

    public async Task BrowseGitAsync()
    {
        if (_feature.Files is not { } files)
            return;
        var filters = _feature.Os == OsFamily.Windows ? new[] { new FileFilter("Git (git.exe)", ["git.exe", "*.exe"]) } : null;
        var start = _gitPath.Length > 0 ? Path.GetDirectoryName(_gitPath) : null;
        if (await files.PickFileAsync("Choose the Git executable", start, filters).ConfigureAwait(true) is { } picked)
        {
            if (!GitCandidates.Contains(picked))
                GitCandidates.Add(picked);
            GitPath = picked;
        }
    }

    public async Task BrowseEditorAsync()
    {
        if (_feature.Files is not { } files)
            return;
        var filters = _feature.Os == OsFamily.Windows ? new[] { new FileFilter("Programs (*.exe)", ["*.exe"]) } : null;
        var start = _editorPath.Length > 0 ? Path.GetDirectoryName(_editorPath)
            : _feature.Os == OsFamily.MacOS ? "/Applications" : null;
        if (await files.PickFileAsync("Choose an editor", start, filters).ConfigureAwait(true) is { } picked)
        {
            if (!EditorCandidates.Contains(picked))
                EditorCandidates.Add(picked);
            EditorPath = picked;
        }
    }

    /// <summary>Opens the identities manager over this dialog; its changes stay with this dialog until Save.</summary>
    public async Task EditIdentitiesAsync()
    {
        var editor = _identityEdits?.Clone(Detected()) ?? new IdentityEditor(_feature.Settings.Current.AuthorProfiles, Detected());
        var dialog = new IdentitiesDialog(_feature, editor, deferred: true);
        if (!await _feature.Dialogs.ShowOverAsync(dialog).ConfigureAwait(true))
            return;
        var selected = _defaultIdentity.Identity;
        _identityEdits = editor;
        Raise(nameof(HasIdentityEdits));
        SelectDefault(RebuildIdentityChoices(selected == null ? null : editor.Updated(selected) ?? (IsProfile(selected) ? null : selected)));
    }

    protected override async Task<bool> OnAcceptingAsync(CancellationToken token)
    {
        var git = _gitPath;
        var editor = _editorPath;
        var os = _feature.Os;
        BusyText = "Checking the executables…";
        var (gitProblem, editorProblem) = await Task.Run(() => (
            git.Length == 0 ? null : ExecutableProblem(git, os, "Git"),
            editor.Length == 0 ? null : ExecutableProblem(editor, os, "editor")), token).ConfigureAwait(true);
        GitError = gitProblem;
        EditorError = editorProblem;
        if (gitProblem != null || editorProblem != null)
        {
            Error = "Choose existing Git and editor executables.";
            return false;
        }
        if (git.Length > 0)
        {
            BusyText = "Checking Git…";
            using var limit = CancellationTokenSource.CreateLinkedTokenSource(token);
            limit.CancelAfter(TimeSpan.FromSeconds(8));
            try
            {
                await Task.Run(() => new GitRepository(git).ValidateExecutableAsync(limit.Token), limit.Token).ConfigureAwait(true);
            }
            catch (OperationCanceledException) when (!token.IsCancellationRequested)
            {
                GitError = "The selected executable did not respond to git --version.";
                return false;
            }
            catch (GitException ex)
            {
                GitError = ex.Message;
                return false;
            }
        }
        token.ThrowIfCancellationRequested();

        var identity = _defaultIdentity.Identity;
        var edits = _identityEdits;
        var theme = _theme;
        var checkForUpdates = _checkForUpdates;
        var offered = ShowCheckForUpdates;
        _feature.Settings.Update(settings =>
        {
            settings.GitPath = git.Length == 0 ? null : git;
            settings.EditorPath = editor.Length == 0 ? null : editor;
            settings.Theme = theme;
            if (offered)
                settings.CheckForUpdates = checkForUpdates;
            if (edits != null)
                edits.ApplyTo(settings);
            // A detected identity chosen as the default becomes a profile: the user picked it (not a silent copy).
            if (identity != null && identity != _initialDefault && !settings.AuthorProfiles.Contains(identity))
                settings.AuthorProfiles.Add(identity);
            CommitIdentities.SetDefault(settings, identity);
        });
        _accepted = true;
        if (!string.Equals(git, _savedGit ?? "", StringComparison.Ordinal))
            _feature.UseGit(git.Length == 0 ? null : git);
        _feature.Operations.ShowNotice("Settings saved");
        return true;
    }

    protected override void OnClosed(bool accepted)
    {
        _feature.DiagnosticsCopied -= OnDiagnosticsCopied;
        if (!_accepted)
            _feature.Theme.Preference = _originalTheme;
    }

    private static string? ExecutableProblem(string path, OsFamily os, string what)
    {
        if (!OsPaths.IsAbsolute(os, path))
            return $"Enter the full path of the {what} executable.";
        if (os == OsFamily.MacOS && path.TrimEnd('/').EndsWith(".app", StringComparison.OrdinalIgnoreCase))
            return Directory.Exists(path) ? null : $"{path} does not exist.";
        return File.Exists(path) ? null : $"{path} does not exist.";
    }

    private async Task DiscoverAsync()
    {
        var tools = _feature.Tools;
        var identity = _feature.GlobalIdentityAsync();
        try
        {
            var catalog = await tools.ConfigureAwait(true);
            if (IsClosed)
                return;
            foreach (var path in catalog.Git)
                if (!GitCandidates.Contains(path))
                    GitCandidates.Add(path);
            if (_gitPath.Length > 0 && !GitCandidates.Contains(_gitPath))
                GitCandidates.Add(_gitPath);
            foreach (var editor in catalog.Editors)
                if (!EditorCandidates.Contains(editor.Path))
                    EditorCandidates.Add(editor.Path);
            if (_editorPath.Length > 0 && !EditorCandidates.Contains(_editorPath))
                EditorCandidates.Add(_editorPath);
            GitHint = catalog.Git.Count switch
            {
                0 => "No Git installation was found. Install Git or choose its executable.",
                1 => $"Found {catalog.Git[0]}.",
                _ => $"{catalog.Git.Count} Git installations found. Empty uses {catalog.Git[0]}."
            };
            UpdateEditorHint();
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            GitHint = "Git installations could not be listed.";
        }
        _gitGlobal = await identity.ConfigureAwait(true);
        if (IsClosed)
            return;
        SelectDefault(RebuildIdentityChoices(_defaultIdentity.Identity));
        IsDiscovering = false;
    }

    private void UpdateEditorHint()
    {
        var catalog = _feature.Tools.IsCompletedSuccessfully ? _feature.Tools.Result : null;
        if (_editorPath.Length > 0)
        {
            var known = catalog?.Editors.FirstOrDefault(editor => string.Equals(editor.Path, _editorPath, StringComparison.OrdinalIgnoreCase));
            EditorHint = $"Opens files with {known?.Name ?? ToolDiscovery.EditorName(_feature.Os, _editorPath)}. Used by Open in editor and Export patch.";
        }
        else if (catalog != null)
            EditorHint = catalog.Editors.Count == 0
                ? "No editor was found; files open in the system default editor."
                : $"{catalog.Editors.Count} {(catalog.Editors.Count == 1 ? "editor" : "editors")} found. Empty uses the system default editor.";
    }

    private IReadOnlyList<GitIdentity> Profiles => _identityEdits?.Profiles ?? _feature.Settings.Current.AuthorProfiles;

    private bool IsProfile(GitIdentity identity) => _feature.Settings.Current.AuthorProfiles.Contains(identity);

    private IReadOnlyList<DetectedIdentity> Detected() =>
        CommitIdentities.Detected(_feature.Settings.Current, Profiles, _gitGlobal);

    /// <summary>Automatic, the profiles, then detected identities (choosing one saves it as a profile on Save).</summary>
    private IdentityChoice RebuildIdentityChoices(GitIdentity? selected)
    {
        var choices = new List<IdentityChoice> { new(CommitIdentities.AutomaticCaption, RepositoryIdentityChoice.Automatic,
            "Git's own configuration decides") };
        foreach (var profile in Profiles.Where(profile => profile.IsComplete).Distinct())
            choices.Add(new IdentityChoice(CommitIdentities.Caption(profile), RepositoryIdentityChoice.For(profile)));
        foreach (var detected in CommitIdentities.Detected(_feature.Settings.Current, Profiles, _gitGlobal))
            choices.Add(new IdentityChoice(detected.Caption, RepositoryIdentityChoice.For(detected.Identity), $"Detected · {detected.Source}"));
        if (selected != null && choices.All(choice => choice.Identity != selected))
            choices.Add(new IdentityChoice(CommitIdentities.Caption(selected), RepositoryIdentityChoice.For(selected), "Current default"));
        IdentityChoices.Clear();
        foreach (var choice in choices)
            IdentityChoices.Add(choice);
        return choices.FirstOrDefault(choice => choice.Identity == selected) ?? choices[0];
    }
}
