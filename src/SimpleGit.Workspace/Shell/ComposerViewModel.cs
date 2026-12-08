using System.ComponentModel;
using SimpleGit.Core;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Threading;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Workspace.Shell;

/// <summary>One entry of the identity picker.</summary>
public sealed record IdentityOption(string Label, string? Detail, RepositoryIdentityChoice? Choice, bool IsChecked, bool IsSeparator = false,
    string? CommandId = null)
{
    public bool IsCommand => CommandId != null;
}

/// <summary>
/// The commit composer: the message (a draft per checkout, kept across view and repository switches and restarts
/// until committed), the identity chip and its picker, the Commit button with its count and enable rule, the
/// summary-length hint, and the unpushed-commit strip with Undo. Writes run through <see cref="ChangesActions"/>. UI thread.
/// </summary>
public sealed class ComposerViewModel : ObservableObject
{
    public const int SummaryLimit = 72;

    private readonly ShellViewModel _shell;
    private readonly ChangesWorkflow _changes;
    private readonly LatestRequest _authorRead = new();
    private readonly LatestRequest _pendingRead = new();
    private string _message = "";
    private string? _draftKey;
    private int _draftRevision;
    private ConfiguredGitAuthor? _gitAuthor;
    private string? _gitAuthorError;
    private string? _authorFor;
    private long _authorReadAt;
    private ComposerIdentity _identity = ComposerIdentity.Reading;
    private RepositoryIdentityChoice _choice = RepositoryIdentityChoice.Automatic;
    private CommitItem? _pending;
    private bool _isCommitting;
    private (string Checkout, string Head, bool LocalOnly, string? Upstream, int Ahead)? _pendingKey;

    public ComposerViewModel(ShellViewModel shell)
    {
        _shell = shell;
        _changes = shell.Workspace.Changes;
        var commands = shell.Commands;
        Commit = commands[ChangesCommands.Commit];
        Expand = commands[ChangesCommands.ExpandEditor];
        ChooseIdentity = commands[ChangesCommands.ChooseIdentity];
        UndoLastCommit = commands[ChangesCommands.UndoLastCommit];
        Drafts = new DraftStore(shell.Settings.Location.File is { Length: > 0 } file ? DraftStore.PathBeside(file) : null, shell.Time);
        _ = Drafts.LoadAsync().ContinueWith(_ => shell.Ui.Post(OnDraftsLoaded), TaskScheduler.Default);
        Actions = new ChangesActions(shell, this);

        _changes.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName is nameof(ChangesWorkflow.Staged) or nameof(ChangesWorkflow.HasConflicts))
                RaiseCommitState();
        };
        shell.Workspace.PropertyChanged += OnWorkspaceChanged;
        // After the first comparison of a newly opened checkout (R32 defers these reads behind the preview too).
        shell.Workspace.Opened += () => AfterFirstComparison(() => { ReadAuthor(force: true); UpdatePending(); });
        shell.Workspace.Refreshed += () => { ReadAuthor(force: false); UpdatePending(); };
        shell.Settings.Changed += () =>
        {
            UpdateIdentity();
            Raise(nameof(IdentityOptions));
        };
        shell.Operations.StateChanged += () => Raise(nameof(CanUndo));
        shell.CherryPick.Changed += RaiseCommitState;
    }

    public AppCommand Commit { get; }
    public AppCommand Expand { get; }
    public AppCommand ChooseIdentity { get; }
    public AppCommand UndoLastCommit { get; }

    /// <summary>Stage, unstage, commit and undo (History's undo can call <see cref="ChangesActions.UndoAsync"/>).</summary>
    public ChangesActions Actions { get; }
    public DraftStore Drafts { get; }

    // ------------------------------------------------------------------ message and draft

    /// <summary>The commit message of the open checkout (its draft).</summary>
    public string Message
    {
        get => _message;
        set
        {
            if (!Set(ref _message, value ?? ""))
                return;
            _draftRevision++;
            if (_draftKey != null)
                Drafts.Set(_draftKey, _message);
            RaiseMessageState();
        }
    }

    /// <summary>Bumped by every edit; a commit clears the draft only if it is unchanged since submission.</summary>
    public int DraftRevision => _draftRevision;

    /// <summary>The draft key of the open checkout (its Git directory), or null.</summary>
    public string? DraftKey => _draftKey;

    /// <summary>Raised when the composer wants keyboard focus in the message field (after Undo, after the editor).</summary>
    public event Action? FocusMessageRequested;

    internal void RequestMessageFocus() => FocusMessageRequested?.Invoke();

    internal void Post(Action action) => _shell.Ui.Post(action);

    /// <summary>The first line of the message, trimmed.</summary>
    public string Summary => (_message.Split('\n', 2)[0]).Trim();

    public int SummaryLength => System.Globalization.StringInfo.ParseCombiningCharacters(Summary).Length;

    public bool IsSummaryLong => SummaryLength > SummaryLimit;

    /// <summary>"Summary 46 / 72"; shown under the field only when the summary is too long, always in the editor.</summary>
    public string SummaryHint => $"Summary {SummaryLength} / {SummaryLimit}";

    public string StagedHint => _changes.Staged.Count switch
    {
        0 => "Nothing staged",
        1 => "1 file staged",
        var count => $"{count:N0} files staged"
    };

    /// <summary>Stores <paramref name="text"/> as the draft of another checkout (the checkout changed meanwhile).</summary>
    /// <summary>A draft is waiting for the checkout <paramref name="key"/> (the box, or the stored draft of another checkout).</summary>
    internal bool HasDraft(string key) => _draftKey != null && PathKeys.Same(key, _draftKey)
        ? !string.IsNullOrWhiteSpace(_message)
        : !string.IsNullOrWhiteSpace(Drafts.Get(key));

    internal void StoreDraft(string key, string text, bool onlyIfEmpty)
    {
        if (_draftKey != null && PathKeys.Same(key, _draftKey))
        {
            if (!onlyIfEmpty || string.IsNullOrWhiteSpace(_message))
                Message = text;
            return;
        }
        if (!onlyIfEmpty || string.IsNullOrWhiteSpace(Drafts.Get(key)))
            Drafts.Set(key, text);
    }

    /// <summary>After a commit: clears the submitted draft unless it was edited meanwhile (R32's revision rule).</summary>
    internal void ClearSubmittedDraft(string key, string submitted, int revision)
    {
        if (_draftKey != null && PathKeys.Same(key, _draftKey))
        {
            if (_draftRevision == revision && _message == submitted)
                Message = "";
            return;
        }
        if (Drafts.Get(key) == submitted)
            Drafts.Remove(key);
    }

    /// <summary>
    /// A repository was removed from the list: its unsent messages are forgotten (every checkout of it). The open
    /// checkout's message is cleared too if it belongs to that repository.
    /// </summary>
    public void ForgetRepository(string commonDirectory)
    {
        Drafts.RemoveRepository(commonDirectory);
        if (_shell.Workspace.Session is { } session && PathKeys.Same(session.Location.CommonDirectory, commonDirectory))
            SetMessageFromDraft("");
    }

    private void OnDraftsLoaded()
    {
        // The checkout opened before the drafts file was read: show its draft unless the user has typed already.
        if (_draftKey != null && _message.Length == 0 && Drafts.Get(_draftKey) is { Length: > 0 } saved)
            SetMessageFromDraft(saved);
    }

    private void SetMessageFromDraft(string text)
    {
        if (!Set(ref _message, text, nameof(Message)))
            return;
        _draftRevision++;
        RaiseMessageState();
    }

    // ------------------------------------------------------------------ commit enablement

    /// <summary>
    /// The branch a commit goes to, as the Commit button names it: the status's branch (an unborn branch has its name
    /// too), or null on a detached HEAD, in a bare repository and with nothing open.
    /// </summary>
    public string? CommitBranch => _shell.Workspace.Session is { Location.WorktreePath: not null, Status.Branch: { } branch } ? branch : null;

    /// <summary>A commit would be made on a detached HEAD.</summary>
    public bool IsCommitDetached => _shell.Workspace.Session is { Location.WorktreePath: not null, Status.Branch: null };

    /// <summary>A commit from the composer is being written.</summary>
    public bool IsCommitting
    {
        get => _isCommitting;
        internal set
        {
            if (Set(ref _isCommitting, value))
                RaiseCommitState();
        }
    }

    /// <summary>
    /// The Commit button's text: "Commit to feature/x", "Commit (detached HEAD)", "Committing…" while the commit is
    /// written, and "Commit" with nothing open. The view shows it as <see cref="CommitAccessPrefix"/> followed by the
    /// branch, which trims in the middle.
    /// </summary>
    public string CommitText => _isCommitting ? "Committing…"
        : CommitBranch is { } branch ? $"Commit to {branch}"
        : IsCommitDetached ? "Commit (detached HEAD)"
        : "Commit";

    /// <summary>The text before the branch, with the access key (Alt+M): "Co_mmit to", "Co_mmit (detached HEAD)", "Co_mmitting…".</summary>
    public string CommitAccessPrefix => _isCommitting ? "Co_mmitting…"
        : CommitBranch != null ? "Co_mmit to"
        : IsCommitDetached ? "Co_mmit (detached HEAD)"
        : "Co_mmit";

    /// <summary>The branch part of the button (empty while committing, on a detached HEAD and with nothing open).</summary>
    public string CommitBranchText => _isCommitting ? "" : CommitBranch ?? "";

    public bool HasCommitBranchText => CommitBranchText.Length > 0;

    /// <summary>The button's accessible name: "Commit 4 files to feature/x", "Commit 1 file (detached HEAD)", "Committing…".</summary>
    public string CommitAccessibleName => _isCommitting ? "Committing…" : CommitFilesText +
        (CommitBranch is { } branch ? $" to {branch}" : IsCommitDetached ? " (detached HEAD)" : "");

    /// <summary>
    /// The Commit command's description (its tooltip adds the shortcut): "Commit 4 staged files to feature/x",
    /// "Commit 1 staged file (detached HEAD)". Shown while Commit is enabled; otherwise the tooltip says why it is not.
    /// </summary>
    public string CommitDescription => (_changes.Staged.Count switch
        {
            0 => "Commit the staged files",
            1 => "Commit 1 staged file",
            var count => $"Commit {count:N0} staged files"
        }) + (CommitBranch is { } target ? $" to {target}" : IsCommitDetached ? " (detached HEAD)" : "");

    /// <summary>"Commit 3 files": the expanded editor's primary button, which has no room to trim a branch name.</summary>
    public string CommitFilesText => _changes.Staged.Count switch
    {
        0 => "Commit",
        1 => "Commit 1 file",
        var count => $"Commit {count:N0} files"
    };

    /// <summary>Why Commit is disabled right now (its tooltip), or null when it can commit.</summary>
    public string? CommitBlockedReason
    {
        get
        {
            if (_shell.Workspace.Session is not { } session)
                return "Open a repository first";
            if (session.Location.WorktreePath == null)
                return "A bare repository has no working tree to commit from";
            if (_shell.CherryPick.OwnsCommit)
                return "Continue the cherry-pick instead: it commits with the original message";
            if (_changes.HasConflicts)
                return "Resolve the conflicts before committing";
            if (_changes.Staged.Count == 0)
                return "Stage the files to commit";
            if (string.IsNullOrWhiteSpace(_message))
                return "Write a commit message";
            if (!_identity.IsUsable)
                return _gitAuthor == null && _gitAuthorError == null ? "Reading the commit identity…" : "Choose a commit identity";
            return null;
        }
    }

    public bool CanCommit => CommitBlockedReason == null;

    private void RaiseMessageState()
    {
        Raise(nameof(Summary));
        Raise(nameof(SummaryLength));
        Raise(nameof(IsSummaryLong));
        Raise(nameof(SummaryHint));
        RaiseCommitState();
    }

    private void RaiseCommitState()
    {
        Commit.Description = CommitDescription;
        foreach (var name in new[] { nameof(CommitBranch), nameof(IsCommitDetached), nameof(CommitText), nameof(CommitAccessPrefix),
                     nameof(CommitBranchText), nameof(HasCommitBranchText), nameof(CommitAccessibleName), nameof(CommitDescription),
                     nameof(CommitFilesText) })
            Raise(name);
        Raise(nameof(StagedHint));
        Raise(nameof(CommitBlockedReason));
        Raise(nameof(CanCommit));
        Raise(nameof(UndoTooltip));
        Commit.Refresh();
        CommitStateChanged?.Invoke();
    }

    /// <summary>Raised when <see cref="CanCommit"/> or <see cref="CommitText"/> may have changed (the editor follows it).</summary>
    public event Action? CommitStateChanged;

    // ------------------------------------------------------------------ identity

    public ComposerIdentity Identity => _identity;
    public RepositoryIdentityChoice Choice => _choice;
    public bool HasIdentity => _identity.IsUsable;
    public string IdentityName => _identity.IsUsable ? _identity.Identity!.Name : "No commit identity";
    public string IdentityEmail => _identity.Identity?.Email ?? "";
    public string IdentityInitials => CommitIdentity.Initials(_identity.IsUsable ? _identity.Identity!.Name : null);

    /// <summary>Kept for the shell's original binding: the identity shown on the chip.</summary>
    public string IdentityText => IdentityName;

    /// <summary>"Name &lt;email&gt;" and where it comes from (R32's tooltip), or the read error.</summary>
    public string IdentityTooltip => _gitAuthorError is { } error
        ? $"{_identity.Display}\n{_identity.Source}\nGit configuration could not be read: {error}"
        : $"{_identity.Display}\n{_identity.Source}";

    /// <summary>Accessible name of the chip.</summary>
    public string IdentityAccessibleName => $"Commit identity: {_identity.Display}";

    /// <summary>
    /// The picker: Automatic (with what it resolves to), App default (when set; it follows later changes), the saved
    /// profiles, then Edit identities… (the settings feature's command). Rules and storage: <see cref="CommitIdentities"/>.
    /// </summary>
    public IReadOnlyList<IdentityOption> IdentityOptions
    {
        get
        {
            var settings = _shell.Settings.Current;
            var appDefault = CommitIdentities.Default(settings);
            var common = _shell.Workspace.Session?.Location.CommonDirectory;
            var automatic = common != null
                ? ComposerIdentity.Preview(settings, common, _gitAuthor ?? Empty, RepositoryIdentityChoice.Automatic)
                : ComposerIdentity.Reading;
            var options = new List<IdentityOption>
            {
                new("Automatic", automatic.IsUsable ? $"{automatic.Display} · {automatic.Source}" : automatic.Source,
                    RepositoryIdentityChoice.Automatic, _choice.Mode == RepositoryIdentityMode.Automatic)
            };
            if (appDefault != null)
                options.Add(new IdentityOption("App default", CommitIdentities.Caption(appDefault), RepositoryIdentityChoice.AppDefault,
                    _choice.Mode == RepositoryIdentityMode.AppDefault));
            var profiles = CommitIdentity.Profiles(settings).ToList();
            if (_choice is { Mode: RepositoryIdentityMode.Profile, Profile: { } chosen } && !profiles.Contains(chosen))
                profiles.Insert(0, chosen);
            if (profiles.Count > 0)
                options.Add(new IdentityOption("", null, null, false, IsSeparator: true));
            foreach (var profile in profiles)
                options.Add(new IdentityOption(profile.Name, profile.Email, RepositoryIdentityChoice.For(profile),
                    _choice.Mode == RepositoryIdentityMode.Profile && _choice.Profile == profile));
            options.Add(new IdentityOption("", null, null, false, IsSeparator: true));
            options.Add(new IdentityOption("Edit identities…", null, null, false, CommandId: SettingsCommands.EditIdentities));
            return options;
        }
    }

    private static readonly ConfiguredGitAuthor Empty = new(new GitIdentity("", ""), null);

    /// <summary>Raised when the chip asks for the picker (the view opens it at the chip).</summary>
    public event Action? IdentityPickerRequested;

    internal void RequestIdentityPicker()
    {
        Raise(nameof(IdentityOptions));
        IdentityPickerRequested?.Invoke();
    }

    /// <summary>Stores the choice for this repository (persists across restarts) and re-resolves.</summary>
    public void Choose(RepositoryIdentityChoice choice)
    {
        if (_shell.Workspace.Session is not { } session)
            return;
        var common = session.Location.CommonDirectory;
        _shell.Settings.Update(settings => CommitIdentities.SetChoice(settings, common, choice));
        UpdateIdentity();
        Raise(nameof(IdentityOptions));
    }

    /// <summary>Re-reads Git's configured author (on open; on refresh at most every 10 s).</summary>
    private void ReadAuthor(bool force)
    {
        if (_shell.Workspace.Session is not { } session)
            return;
        var checkout = session.Location;
        var now = _shell.Time.GetTimestamp();
        if (!force && _authorFor == checkout.GitDirectory && _shell.Time.GetElapsedTime(_authorReadAt, now) < TimeSpan.FromSeconds(10))
            return;
        if (force || _authorFor != checkout.GitDirectory)
        {
            _gitAuthor = null;
            _gitAuthorError = null;
            UpdateIdentity();
        }
        _authorFor = checkout.GitDirectory;
        _authorReadAt = now;
        var ticket = _authorRead.Begin();
        var git = session.Git;
        _ = Task.Run(async () =>
        {
            try
            {
                var author = await git.GetConfiguredAuthorAsync(checkout, ticket.Token).ConfigureAwait(false);
                _shell.Ui.Post(() =>
                {
                    if (!ticket.IsCurrent || _shell.Workspace.Session?.Location.GitDirectory != checkout.GitDirectory)
                        return;
                    _gitAuthor = author;
                    _gitAuthorError = null;
                    UpdateIdentity();
                });
            }
            catch (OperationCanceledException) { }
            catch (Exception ex) when (Operations.OperationTracker.IsReportable(ex))
            {
                _shell.Ui.Post(() =>
                {
                    if (!ticket.IsCurrent)
                        return;
                    _gitAuthor = new ConfiguredGitAuthor(new GitIdentity("", ""), null);
                    _gitAuthorError = Operations.OperationError.From(ex).Summary;
                    UpdateIdentity();
                });
            }
        }, ticket.Token);
    }

    private void UpdateIdentity()
    {
        var settings = _shell.Settings.Current;
        var session = _shell.Workspace.Session;
        _choice = session != null ? CommitIdentities.ChoiceFor(settings, session.Location.CommonDirectory) : RepositoryIdentityChoice.Automatic;
        // While Git's author is unknown only a saved profile or a set app default is certain.
        _identity = session == null ? ComposerIdentity.Reading
            : _gitAuthor == null && _gitAuthorError == null && !(_choice.Mode == RepositoryIdentityMode.Profile ||
                _choice.Mode == RepositoryIdentityMode.AppDefault && CommitIdentities.Default(settings) != null)
                ? ComposerIdentity.Reading
                : ComposerIdentity.Resolve(settings, session.Location.CommonDirectory, _gitAuthor ?? Empty);
        Raise(nameof(Identity));
        Raise(nameof(Choice));
        Raise(nameof(HasIdentity));
        Raise(nameof(IdentityName));
        Raise(nameof(IdentityText));
        Raise(nameof(IdentityEmail));
        Raise(nameof(IdentityInitials));
        Raise(nameof(IdentityTooltip));
        Raise(nameof(IdentityAccessibleName));
        RaiseCommitState();
    }

    // ------------------------------------------------------------------ unpushed-commit strip

    /// <summary>The newest unpushed commit, shown in a strip with Undo (null hides the strip).</summary>
    public CommitItem? PendingCommit
    {
        get => _pending;
        private set
        {
            if (!Set(ref _pending, value))
                return;
            Raise(nameof(HasPendingCommit));
            Raise(nameof(PendingCaption));
            Raise(nameof(PendingTooltip));
            Raise(nameof(UndoTooltip));
            Raise(nameof(CanUndo));
            UndoLastCommit.Refresh();
        }
    }

    public bool HasPendingCommit => _pending != null;

    public string PendingCaption => _pending == null ? ""
        : _shell.Workspace.Session?.Status.Upstream == null ? $"Not published · {_pending.RelativeDate}" : $"Not pushed · {_pending.RelativeDate}";

    public string PendingTooltip => _pending == null ? "" : $"{_pending.ShortId} · {_pending.Subject}\n{_pending.Author} · {_pending.AbsoluteDate}";

    /// <summary>Undo is possible: the strip shows HEAD of a branch, nothing is being written, no merge or rebase is in progress.</summary>
    public bool CanUndo => _pending != null && !_shell.Operations.IsWriting && _shell.Workspace.Session is { IsDetached: false } session
                           && session.Status.Operation == null && session.Status.Head == _pending.Commit.Id;

    /// <summary>What Undo will actually do (inconsistency 5: it depends on the index).</summary>
    public string UndoTooltip => _pending == null ? "Undo the latest local commit"
        : _changes.Staged.Count > 0
            ? $"Undo “{_pending.Subject}”. Its changes are staged together with the files already staged."
            : $"Undo “{_pending.Subject}”. Its changes return to Unstaged; the files are not touched.";

    /// <summary>The commit this session made (it shows in the strip even when the branch tracks a remote).</summary>
    internal string? RecentCommit { get; set; }

    /// <summary>
    /// R32's eligibility: a branch with a HEAD and either no upstream, commits ahead of it, or this session's own commit
    /// at HEAD. With an upstream the strip shows only while HEAD is in Core's exact unpushed set (the set History marks
    /// with), so it leaves once the commit is on the upstream, after a push and a refresh (QA Linux D1). Identical
    /// requests are not read again.
    /// </summary>
    internal void UpdatePending()
    {
        if (_shell.Workspace.Session is not { } session || session.Status is not { Head: { } head, Branch: not null } status ||
            !(status.Upstream == null || status.Ahead > 0 || head == RecentCommit))
        {
            _pendingRead.Cancel();
            _pendingKey = null;
            PendingCommit = null;
            return;
        }
        var localOnly = status.Upstream == null && head != RecentCommit;
        var tracked = status.Upstream != null;
        var key = (session.Location.GitDirectory, head, localOnly, status.Upstream, status.Ahead);
        if (_pendingKey == key)
            return;
        _pendingKey = key;
        if (_pending?.Commit.Id != head)
            PendingCommit = null;
        var ticket = _pendingRead.Begin();
        var git = session.Git;
        var checkout = session.Location;
        var now = _shell.Time.GetUtcNow();
        _ = Task.Run(async () =>
        {
            try
            {
                if (tracked)
                {
                    var unpushed = await git.ListUnpushedCommitsAsync(checkout, token: ticket.Token).ConfigureAwait(false);
                    if (!unpushed.Ids.Contains(head, StringComparer.OrdinalIgnoreCase))
                    {
                        _shell.Ui.Post(() =>
                        {
                            if (ticket.IsCurrent && _shell.Workspace.Session?.Location.GitDirectory == checkout.GitDirectory)
                                PendingCommit = null;
                        });
                        return;
                    }
                }
                var commit = await git.ReadPendingTipAsync(checkout, head, localOnly, ticket.Token).ConfigureAwait(false);
                var item = commit != null && commit.Id == head ? new CommitItem(commit, now) : null;
                _shell.Ui.Post(() =>
                {
                    if (ticket.IsCurrent && _shell.Workspace.Session?.Location.GitDirectory == checkout.GitDirectory)
                        PendingCommit = item;
                });
            }
            catch (OperationCanceledException) { }
            catch (Exception ex) when (Operations.OperationTracker.IsReportable(ex))
            {
                _shell.Ui.Post(() =>
                {
                    if (ticket.IsCurrent)
                    {
                        _pendingKey = null;
                        PendingCommit = null;
                    }
                });
            }
        }, ticket.Token);
    }

    /// <summary>Runs <paramref name="action"/> once the Changes comparison has loaded (at most 1 s later), so the
    /// identity and pending-commit reads do not compete with the first diff.</summary>
    private void AfterFirstComparison(Action action)
    {
        var comparison = _changes.Comparison;
        if (!comparison.IsLoading)
        {
            action();
            return;
        }
        var done = false;
        ITimer? timer = null;
        void Run()
        {
            if (done)
                return;
            done = true;
            comparison.DocumentCompleted -= OnCompleted;
            timer?.Dispose();
            action();
        }
        void OnCompleted(Comparison.ComparisonDocument _) => Run();
        comparison.DocumentCompleted += OnCompleted;
        timer = _shell.Time.CreateTimer(_ => _shell.Ui.Post(Run), null, TimeSpan.FromSeconds(1), Timeout.InfiniteTimeSpan);
    }

    // ------------------------------------------------------------------ checkout changes

    private void OnWorkspaceChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (e.PropertyName != nameof(WorkspaceController.Session))
            return;
        var key = _shell.Workspace.Session?.Location.GitDirectory;
        if (key != null && _draftKey != null && PathKeys.Same(key, _draftKey))
        {
            RaiseCommitState();
            return;
        }
        // Another checkout: its own draft, identity and strip.
        _draftKey = key;
        Raise(nameof(DraftKey));
        SetMessageFromDraft(key != null ? Drafts.Get(key) : "");
        _pendingRead.Cancel();
        _pendingKey = null;
        PendingCommit = null;
        RecentCommit = null;
        _gitAuthor = null;
        _gitAuthorError = null;
        _authorFor = null;
        UpdateIdentity();
        Raise(nameof(IdentityOptions));
    }
}
