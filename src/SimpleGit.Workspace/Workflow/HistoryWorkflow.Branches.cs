using SimpleGit.Core;
using SimpleGit.Workspace.Threading;

namespace SimpleGit.Workspace.Workflow;

/// <summary>
/// One entry of History's branch selector ("History of main"): a local or remote-tracking branch and its tip, or the
/// checked-out branch (<see cref="IsCurrent"/>, also a detached HEAD).
/// </summary>
public sealed record HistoryBranch(string Name, string? Reference, string Tip, bool IsRemote, bool IsCurrent)
{
    /// <summary>The muted words beside the name in the list.</summary>
    public string Caption => IsCurrent ? "checked out here" : IsRemote ? "remote" : "";

    public bool HasCaption => Caption.Length > 0;

    public string AccessibleName => HasCaption ? $"{Name}, {Caption}" : Name;

    public override string ToString() => AccessibleName;
}

// History of another branch: the selector, its tip, the marks for the commits the checked-out branch lacks, and
// cherry-pick eligibility. The checked-out branch is the default and every refresh re-reads the branch tips.
public sealed partial class HistoryWorkflow
{
    private readonly LatestRequest _branchesRead = new();
    private readonly LatestRequest _missingRead = new();
    private IReadOnlyList<HistoryBranch> _branches = [];
    private HistoryBranch? _shownBranch;
    private MissingCommits? _missing;
    private (string? Head, string Tip)? _missingRequested;
    private Eligibility _cherryPick = Eligibility.No("Open a repository first");
    private CherryPickPlan? _cherryPickPlan;
    private HashSet<string>? _pendingSelection;
    // The session and the references the branch list was read for: a tab switch keeps the session, and a refresh that
    // moved no reference and not HEAD starts no Git process for it.
    private WorkspaceSession? _branchesSession;
    private (long Head, long References)? _branchesStamp;

    /// <summary>The selector's entries: the checked-out branch first, then local and remote-tracking branches.</summary>
    public IReadOnlyList<HistoryBranch> Branches { get => _branches; private set => Set(ref _branches, value); }

    /// <summary>
    /// The branch whose history is shown: the checked-out one unless the selector chose another. Setting it reads that
    /// branch's history from its tip (a search and the page start again).
    /// </summary>
    public HistoryBranch? ShownBranch
    {
        get => _shownBranch ?? _branches.FirstOrDefault(branch => branch.IsCurrent);
        set
        {
            // A list replaced under the selector sets null for a moment: not a choice.
            if (value != null)
                SelectBranch(value);
        }
    }

    /// <summary>History shows a branch that is not checked out here (its commits can be cherry-picked).</summary>
    public bool IsOtherBranch => _shownBranch != null;

    /// <summary>"not checked out here" beside the selector, or "remote-tracking branch".</summary>
    public string OtherBranchNote => _shownBranch is not { } shown ? "" : shown.IsRemote ? "remote-tracking branch" : "not checked out here";

    /// <summary>The line under the search while another branch is shown: "marks commits that feature/x does not have".</summary>
    public string MarksNote => _shownBranch != null && _owner.Session is { } session
        ? $"marks commits that {CherryPickRules.TargetOf(session.Status)} does not have"
        : "";

    public Eligibility CherryPick
    {
        get => _cherryPick;
        private set
        {
            if (!Set(ref _cherryPick, value))
                return;
            Raise(nameof(CherryPickLabel));
            Raise(nameof(CherryPickShortLabel));
        }
    }
    public CherryPickPlan? CherryPickPlan => _cherryPickPlan;

    /// <summary>"Cherry-pick 2 commits to feature/x…": the commits it applies, or the selection while none qualify.</summary>
    public string CherryPickLabel => _owner.Session is not { } session ? "Cherry-pick…"
        : _cherryPickPlan is { } plan ? CherryPickRules.Label(plan.OldestFirst.Count, plan.Target)
        : _selectedCommits.Count > 0 && IsOtherBranch ? CherryPickRules.Label(_selectedCommits.Count, CherryPickRules.TargetOf(session.Status))
        : $"Cherry-pick to {CherryPickRules.TargetOf(session.Status)}…";

    /// <summary>The selection bar's shorter text: "Cherry-pick 2 commits…" (its tooltip names the branch).</summary>
    public string CherryPickShortLabel => $"Cherry-pick {CherryPickRules.Commits(_cherryPickPlan?.OldestFirst.Count ?? _selectedCommits.Count)}…";

    /// <summary>Raised on the UI thread when the missing marks of the shown branch were applied to the rows.</summary>
    public event Action? MissingApplied;

    /// <summary>Raised on the UI thread when the branch list was read.</summary>
    public event Action? BranchesApplied;

    private string? TipOf(WorkspaceSession session) => _shownBranch?.Tip ?? session.Status.Head;

    private string? ShownBranchName(WorkspaceSession session) => _shownBranch?.Name ?? session.Status.Branch;

    /// <summary>Shows the history of <paramref name="branch"/> (the checked-out entry returns to this checkout's history).</summary>
    public void SelectBranch(HistoryBranch branch)
    {
        if (_owner.Session is not { } session)
            return;
        var next = branch.IsCurrent ? null : branch;
        if (next?.Reference == _shownBranch?.Reference && next?.Tip == _shownBranch?.Tip)
            return;
        ShowBranch(session, next);
    }

    private void ShowBranch(WorkspaceSession session, HistoryBranch? next)
    {
        _shownBranch = next;
        _missing = null;
        _missingRequested = null;
        _missingRead.Cancel();
        RaiseBranch();
        // A search, the page and the paging belong to the branch that was shown.
        if (_searchText.Length > 0)
        {
            _searchText = "";
            Raise(nameof(SearchText));
            Raise(nameof(HasSearchText));
        }
        ActiveQuery = null;
        _searchCancelled = false;
        _pageNumber = 0;
        if (TipOf(session) is { } tip)
            Read(session, tip, null, 0, selectFirst: true);
        RefreshEligibility();
    }

    private void RaiseBranch()
    {
        Raise(nameof(ShownBranch));
        Raise(nameof(IsOtherBranch));
        Raise(nameof(OtherBranchNote));
        Raise(nameof(MarksNote));
        Raise(nameof(CherryPickLabel));
    }

    private void ResetBranch()
    {
        _branchesRead.Cancel();
        _missingRead.Cancel();
        _branchesSession = null;
        _branchesStamp = null;
        _branches = [];
        Raise(nameof(Branches));
        _shownBranch = null;
        _missing = null;
        _missingRequested = null;
        _pendingSelection = null;
        RaiseBranch();
    }

    /// <summary>
    /// Reads the branch tips behind the page (one <c>for-each-ref</c>), once per session (a refresh makes a new one) and
    /// only when HEAD or a reference changed since the last read (file stamps, read on a worker). A shown branch that
    /// moved is read again.
    /// </summary>
    private void ReadBranches(WorkspaceSession session)
    {
        if (ReferenceEquals(_branchesSession, session))
            return;
        _branchesSession = session;
        var known = _branches.Count > 0 ? _branchesStamp : null;
        var ticket = _branchesRead.Begin();
        _ = Task.Run(async () =>
        {
            try
            {
                var read = session.Git.ReadRepositoryStamp(session.Location);
                var stamp = (read.Head, read.References);
                if (stamp == known)
                    return;
                var tips = await session.Git.ListBranchTipsAsync(session.Location, OffUiCancellation.From(ticket.Token)).ConfigureAwait(false);
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent || !ReferenceEquals(_owner.Session, session))
                        return;
                    _branchesStamp = stamp;
                    ApplyBranches(session, tips);
                });
            }
            catch (Exception ex) when (ex is OperationCanceledException or GitException or IOException or InvalidOperationException
                                           or ObjectDisposedException or UnauthorizedAccessException)
            {
                // The selector keeps the entries it has; the next refresh reads again.
                _ui.Post(() =>
                {
                    if (ReferenceEquals(_branchesSession, session))
                        _branchesSession = null;
                });
            }
        }, ticket.Token);
    }

    private void ApplyBranches(WorkspaceSession session, IReadOnlyList<BranchTip> tips)
    {
        var current = session.Status.Branch;
        var items = new List<HistoryBranch>(tips.Count + 1);
        if (current == null && session.Status.Head is { } detached)
            items.Add(new HistoryBranch("Detached HEAD", null, detached, false, true));
        foreach (var tip in tips)
            items.Add(new HistoryBranch(tip.Name, tip.Reference, tip.Tip, tip.IsRemote, !tip.IsRemote && tip.Name == current));
        var ordered = items.Where(item => item.IsCurrent).Concat(items.Where(item => !item.IsCurrent)).ToArray();
        if (!ordered.SequenceEqual(_branches))
            Branches = ordered;
        if (_shownBranch is { } shown)
        {
            var match = ordered.FirstOrDefault(item => item.Reference == shown.Reference);
            // Gone, or now the checked-out branch: back to this checkout's history. Moved: read it from its new tip.
            if (match == null || match.IsCurrent)
                ShowBranch(session, null);
            else if (match.Tip != shown.Tip)
                ShowBranch(session, match);
            else
                _shownBranch = match;
        }
        Raise(nameof(ShownBranch));
        BranchesApplied?.Invoke();
    }

    private MissingCommits? KnownMissing(WorkspaceSession session) =>
        _shownBranch != null && _missing is { } missing && missing.Head == (session.Status.Head ?? "") && missing.Tip == TipOf(session)
            ? missing : null;

    /// <summary>● on the commits the checked-out branch lacks; a muted row for those it has. No marks while unknown.</summary>
    private void ApplyMissingMarks(WorkspaceSession session)
    {
        var known = KnownMissing(session);
        foreach (var item in _commits)
        {
            item.IsMissing = known?.Missing.Contains(item.Commit.Id) == true;
            item.IsPresent = known is { Complete: true } && !item.IsMissing;
        }
    }

    private void RequestMissing(WorkspaceSession session)
    {
        if (_shownBranch == null || TipOf(session) is not { } tip)
        {
            _missingRead.Cancel();
            _missingRequested = null;
            return;
        }
        var head = session.Status.Head;
        if (KnownMissing(session) != null || _missingRequested == (head, tip))
            return;
        _missingRequested = (head, tip);
        var ticket = _missingRead.Begin();
        _ = Task.Run(async () =>
        {
            try
            {
                var result = await session.Git.ListMissingCommitsAsync(session.Location, head, tip, OffUiCancellation.From(ticket.Token))
                    .ConfigureAwait(false);
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent)
                        return;
                    _missingRequested = null;
                    _missing = result;
                    if (_owner.Session is { } current)
                    {
                        ApplyMissingMarks(current);
                        RefreshEligibility();
                    }
                    MissingApplied?.Invoke();
                });
            }
            catch (Exception ex) when (ex is OperationCanceledException or GitException or IOException or InvalidOperationException
                                           or ObjectDisposedException or ArgumentException)
            {
                _ui.Post(() =>
                {
                    if (ticket.IsCurrent)
                        _missingRequested = null;
                });
            }
        }, ticket.Token);
    }

    private void RefreshCherryPick(WorkspaceSession session, bool bare, bool writing)
    {
        var selected = SelectedInListOrder.Select(item => item.Commit).ToArray();
        (var eligibility, _cherryPickPlan) = CherryPickRules.CanCherryPick(selected, session.Status, bare, writing,
            _shownBranch?.Name, KnownMissing(session));
        CherryPick = eligibility;
        Raise(nameof(CherryPickPlan));
        Raise(nameof(CherryPickLabel));
        Raise(nameof(CherryPickShortLabel));
    }

    /// <summary>
    /// Shows this checkout's history and selects <paramref name="ids"/> once their rows are read (the commits a
    /// cherry-pick made).
    /// </summary>
    public void ShowCommits(IReadOnlyCollection<string> ids)
    {
        if (_owner.Session is not { } session || ids.Count == 0)
            return;
        _pendingSelection = ids.ToHashSet(StringComparer.OrdinalIgnoreCase);
        if (_shownBranch != null)
            ShowBranch(session, null);
        else if (_activeQuery != null || _searchText.Length > 0)
            ClearSearch();
        if (_owner.View != WorkspaceView.History)
            _owner.SetView(WorkspaceView.History);
        else
            Enter();
        if (!_isLoadingCommits && TakePendingSelection(_commits) is { Count: > 0 } rows)
            SetSelection(rows, rows[0]);
    }

    private IReadOnlyList<CommitItem> TakePendingSelection(IReadOnlyList<CommitItem> rows)
    {
        if (_pendingSelection is not { } pending)
            return [];
        var found = rows.Where(row => pending.Contains(row.Commit.Id)).ToArray();
        if (found.Length > 0)
            _pendingSelection = null;
        return found;
    }
}
