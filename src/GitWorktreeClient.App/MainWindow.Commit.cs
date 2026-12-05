using System.Globalization;
using System.Windows;
using System.Windows.Controls;
using GitWorktreeClient.Core;

namespace GitWorktreeClient.App;

public partial class MainWindow
{
    private CancellationTokenSource? _authorRead;
    private ConfiguredGitAuthor? _configuredAuthor;
    private RepositoryLocation? _authorRepository;
    private GitRepository? _authorHintGit;
    private Task<GitIdentity>? _authorHintRead;
    private GitIdentity? _globalAuthorHint;
    private CommitEditor? _expandedEditor;
    private RepositoryLocation? _editingCheckout;
    private Func<string, Task>? _applyExpandedDraft;
    private bool _requiresDraftText;

    private GitIdentity? SelectedAuthor(RepositoryLocation target) =>
        RepositoryIdentity(target.CommonDirectory);

    internal GitIdentity? RepositoryIdentity(string commonDirectory) =>
        _settings.AuthorByRepository.GetValueOrDefault(CleanPath(commonDirectory));

    internal static string IdentityCaption(GitIdentity identity) => $"{identity.Name} <{identity.Email}>";

    internal IReadOnlyList<GitIdentity> AvailableAuthorProfiles(GitIdentity? suggestion = null) =>
        _settings.AuthorProfiles.Concat(_settings.AuthorByRepository.Values)
            .Concat(new GitIdentity?[] { DefaultIdentity, _globalAuthorHint, suggestion }.OfType<GitIdentity>())
            .Where(item => item.IsComplete).Distinct().ToArray();

    internal async Task LoadGlobalAuthorHintAsync()
    {
        var git = _git;
        if (git == null)
            return;
        if (!ReferenceEquals(git, _authorHintGit))
        {
            _authorHintGit = git;
            _authorHintRead = null;
            _globalAuthorHint = null;
        }

        if (_globalAuthorHint is { IsComplete: true })
            return;
        var read = _authorHintRead ??= ReadSettingsIdentityAsync(TimeSpan.FromSeconds(8));
        var identity = await read;
        if (!ReferenceEquals(git, _git) || !ReferenceEquals(read, _authorHintRead))
            return;
        if (identity.IsComplete)
            _globalAuthorHint = identity;
        else
            _authorHintRead = null;
    }

    internal GitIdentity? EditAuthorProfiles(Window owner, GitIdentity? selected, GitIdentity? suggestion = null)
    {
        var window = new AuthorIdentitiesWindow(owner, AvailableAuthorProfiles(suggestion));
        if (window.ShowDialog() != true)
            return selected;

        _settings.AuthorProfiles = window.Identities.ToList();
        var fallback = window.UpdatedIdentity(DefaultIdentity);
        _settings.DefaultAuthorName = fallback?.Name;
        _settings.DefaultAuthorEmail = fallback?.Email;
        foreach (var (directory, author) in _settings.AuthorByRepository.ToArray())
            SetRepositoryIdentity(directory, window.UpdatedIdentity(author));

        UpdateAuthorCaption();
        SaveSettings();
        return selected == null ? null : window.UpdatedIdentity(selected);
    }

    private async Task ReadAuthorAsync(RepositoryLocation target)
    {
        if (_git is not { } git)
            return;
        Cancel(_authorRead);
        using var read = new CancellationTokenSource();
        _authorRead = read;
        if (!ReferenceEquals(_authorRepository, target))
        {
            _authorRepository = target;
            _configuredAuthor = null;
            UpdateAuthorCaption();
        }
        try
        {
            var author = await git.GetConfiguredAuthorAsync(target, read.Token);
            if (!read.IsCancellationRequested && ReferenceEquals(_repository, target) && ReferenceEquals(_git, git))
            {
                _configuredAuthor = author;
                if (author is { NameScope: "global", EmailScope: "global", Identity.IsComplete: true })
                {
                    if (!ReferenceEquals(_authorHintGit, git))
                        _authorHintRead = null;
                    _authorHintGit = git;
                    _globalAuthorHint = author.Identity;
                }
                UpdateAuthorCaption();
            }
        }
        catch (OperationCanceledException) { }
        catch (Exception ex) when (IsWorkflowError(ex))
        {
            if (!read.IsCancellationRequested && ReferenceEquals(_repository, target))
                AuthorButton.ToolTip = ex.Message;
        }
        finally
        {
            if (ReferenceEquals(_authorRead, read))
                _authorRead = null;
        }
    }

    private async Task<GitIdentity?> GetCommitOverrideAsync(GitRepository git, RepositoryLocation target)
    {
        if (SelectedAuthor(target) is { IsComplete: true } explicitAuthor)
            return explicitAuthor;
        var fallback = DefaultIdentity;
        if (!fallback.IsComplete)
            return null;
        var configured = await git.GetConfiguredAuthorAsync(target);
        var inherited = InheritAuthor(configured, fallback);
        return inherited == configured.Identity ? null : inherited;
    }

    private GitIdentity? CurrentAuthor()
    {
        if (_repository is { } target && SelectedAuthor(target) is { IsComplete: true } selected)
            return selected;
        var configured = ReferenceEquals(_repository, _authorRepository) ? _configuredAuthor : null;
        var inherited = InheritAuthor(configured, DefaultIdentity);
        return inherited.IsComplete ? inherited : null;
    }

    private static GitIdentity InheritAuthor(ConfiguredGitAuthor? configured, GitIdentity fallback)
    {
        if (!fallback.IsComplete)
            return configured?.Identity ?? fallback;
        if (configured == null)
            return fallback;

        return new GitIdentity(
            InheritedFromGitRepository(configured.NameScope, configured.Identity.Name) ? configured.Identity.Name : fallback.Name,
            InheritedFromGitRepository(configured.EmailScope, configured.Identity.Email) ? configured.Identity.Email : fallback.Email);
    }

    private static bool InheritedFromGitRepository(string? scope, string value) =>
        scope is "local" or "worktree" or "command" && !string.IsNullOrWhiteSpace(value);

    private void UpdateAuthorCaption()
    {
        var identity = CurrentAuthor();
        AuthorCaption.Text = identity?.Name ?? "Commit identity";
        AuthorEmail.Text = identity?.Email ?? "";
        AuthorEmail.Visibility = identity is null ? Visibility.Collapsed : Visibility.Visible;
        var configured = ReferenceEquals(_repository, _authorRepository) ? _configuredAuthor : null;
        var source = _repository is { } target && SelectedAuthor(target) is { IsComplete: true }
            ? "Saved for this repository"
            : DefaultIdentity.IsComplete && (configured == null || !InheritedFromGitRepository(configured.EmailScope, configured.Identity.Email))
                ? "Inherited app default" : GitEmailSource(configured?.EmailScope);
        AuthorButton.ToolTip = identity == null ? "Choose a commit identity" : $"{identity.Name} <{identity.Email}>\n{source}";
        var parts = identity?.Name.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries) ?? [];
        AuthorAvatar.Text = parts.Length switch
        {
            0 => "·",
            1 => StringInfo.GetNextTextElement(parts[0]).ToUpperInvariant(),
            _ => (StringInfo.GetNextTextElement(parts[0]) + StringInfo.GetNextTextElement(parts[^1])).ToUpperInvariant()
        };
        _expandedEditor?.SetAuthorDisplay(AuthorCaption.Text, AuthorAvatar.Text, AuthorButton.ToolTip as string);
    }

    private static string GitEmailSource(string? scope) => scope switch
    {
        "worktree" => "Git worktree configuration",
        "local" => "Git repository configuration",
        "global" => "Git global configuration",
        "system" => "Git system configuration",
        _ => "Git configuration"
    };

    private void OnAuthorOptions(object sender, RoutedEventArgs e) => ShowAuthorMenu(AuthorButton);

    private void ShowAuthorMenu(Button anchor)
    {
        if (_repository is not { } target)
            return;
        var selected = SelectedAuthor(target);
        var menu = new ContextMenu { PlacementTarget = anchor, Placement = System.Windows.Controls.Primitives.PlacementMode.Bottom };
        menu.SetResourceReference(StyleProperty, "WorkspaceMenu");
        var configured = ReferenceEquals(target, _authorRepository) ? _configuredAuthor : null;
        var inherited = InheritAuthor(configured, DefaultIdentity);
        var automatic = inherited.IsComplete ? $"Automatic · {IdentityCaption(inherited)}" : "Automatic";
        AddAuthorOption(menu, automatic, null, selected, target);

        if (DefaultIdentity is { IsComplete: true } fallback)
            AddAuthorOption(menu, $"App default · {fallback.Name} <{fallback.Email}>", fallback, selected, target);
        foreach (var identity in AvailableAuthorProfiles().Where(identity => identity != DefaultIdentity))
            AddAuthorOption(menu, IdentityCaption(identity), identity, selected, target);

        var divider = new Separator();
        divider.SetResourceReference(StyleProperty, "WorkspaceMenuSeparator");
        menu.Items.Add(divider);
        var add = new MenuItem { Header = "Edit identities…" };
        add.SetResourceReference(StyleProperty, "WorkspaceMenuItem");
        add.Click += (_, _) => EditAuthorProfiles(this, selected);
        menu.Items.Add(add);
        anchor.ContextMenu = menu;
        menu.IsOpen = true;
    }

    private void AddAuthorOption(ContextMenu menu, string label, GitIdentity? identity, GitIdentity? selected,
        RepositoryLocation target)
    {
        var item = new MenuItem { Header = label, IsCheckable = true, IsChecked = identity == selected };
        item.SetResourceReference(StyleProperty, "WorkspaceMenuItem");
        item.Click += (_, _) => SetAuthor(target, identity);
        menu.Items.Add(item);
    }

    private void SetAuthor(RepositoryLocation target, GitIdentity? identity)
    {
        SetRepositoryIdentity(target.CommonDirectory, identity);
        UpdateAuthorCaption();
        SaveSettings();
    }

    private void SetRepositoryIdentity(string commonDirectory, GitIdentity? identity)
    {
        var key = CleanPath(commonDirectory);
        if (identity == null)
            _settings.AuthorByRepository.Remove(key);
        else
            _settings.AuthorByRepository[key] = identity;
    }

    private void OnExpandCommit(object sender, RoutedEventArgs e)
    {
        if (_repository is not { } target)
            return;
        OpenExpandedEditor(target, CommitMessageBox.Text, "Commit message", "Apply message", text =>
        {
            if (ReferenceEquals(target, _repository))
                CommitMessageBox.Text = text;
            else
                _drafts[target.GitDirectory] = NewDraft(text);
            return Task.CompletedTask;
        });
    }

    private void OpenExpandedEditor(RepositoryLocation target, string text, string title, string action,
        Func<string, Task> apply, bool requiresText = false)
    {
        var editor = _expandedEditor;
        if (editor == null)
        {
            editor = new CommitEditor();
            editor.Applied += async updated =>
            {
                if (_requiresDraftText && string.IsNullOrWhiteSpace(updated))
                {
                    SetFooter("Enter a commit message before applying the squash.");
                    return;
                }
                var accepted = _applyExpandedDraft;
                CloseExpandedEditor();
                if (accepted != null)
                    await accepted(updated);
            };
            editor.Cancelled += CloseExpandedEditor;
            editor.ChooseAuthor += anchor =>
            {
                if (ReferenceEquals(_editingCheckout, _repository))
                    ShowAuthorMenu(anchor);
            };
            ExpandedCommitHost.Content = _expandedEditor = editor;
        }

        _editingCheckout = target;
        _applyExpandedDraft = apply;
        _requiresDraftText = requiresText;
        UpdateAuthorCaption();
        CommitEditorOverlay.Visibility = Visibility.Visible;
        ResizeExpandedEditor();
        editor.Open(text, title, action);
    }

    private void OnCommitEditorOverlaySizeChanged(object sender, SizeChangedEventArgs e) => ResizeExpandedEditor();

    private void ResizeExpandedEditor()
    {
        ExpandedCommitHost.Width = CommitEditorOverlay.ActualWidth * 0.9;
        ExpandedCommitHost.Height = CommitEditorOverlay.ActualHeight * 0.9;
    }

    private void CloseExpandedEditor()
    {
        if (CommitEditorOverlay.Visibility != Visibility.Visible)
            return;
        CommitEditorOverlay.Visibility = Visibility.Collapsed;
        _editingCheckout = null;
        _applyExpandedDraft = null;
        _expandedEditor?.Dismiss();
        if (!_closed)
            CommitMessageBox.Focus();
    }

    private void ShowStagingPane(bool show) =>
        SetSplit(StagedPane, StagingSplitter, StagingDividerRow, StagingRows, show, 1, 72);

    private void ShowHistoryFiles(bool show) =>
        SetSplit(HistoryFilesPane, HistoryFilesSplitter, HistoryDividerRow, HistoryFilesRow, show, 2, 110);

    private static void SetSplit(FrameworkElement pane, FrameworkElement divider, RowDefinition dividerRow,
        RowDefinition contentRow, bool show, double weight, double minimum)
    {
        var visibility = show ? Visibility.Visible : Visibility.Collapsed;
        if (pane.Visibility == visibility)
            return;
        dividerRow.Height = new GridLength(show ? 4 : 0);
        contentRow.MinHeight = show ? minimum : 0;
        contentRow.Height = show ? new GridLength(weight, GridUnitType.Star) : new GridLength(0);
        divider.Visibility = visibility;
        pane.Visibility = visibility;
    }
}
