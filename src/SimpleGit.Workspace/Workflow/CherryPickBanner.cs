using SimpleGit.Core;
using SimpleGit.Workspace.Threading;

namespace SimpleGit.Workspace.Workflow;

public enum CherryPickStepKind { Applied, Stopped, Remaining }

/// <summary>One part of the banner's second line: "✓ Log the sensor · applied as e41c07b2", "✗ Retry reads (7f3a9b21)".</summary>
public sealed record CherryPickStep(CherryPickStepKind Kind, string Text)
{
    public bool IsApplied => Kind == CherryPickStepKind.Applied;
    public bool IsStopped => Kind == CherryPickStepKind.Stopped;
    public bool IsRemaining => Kind == CherryPickStepKind.Remaining;

    /// <summary>As read aloud: the mark's meaning before the text.</summary>
    public string AccessibleName => Kind switch
    {
        CherryPickStepKind.Applied => $"Applied: {Text}",
        CherryPickStepKind.Stopped => $"Stopped: {Text}",
        _ => Text
    };

    public override string ToString() => AccessibleName;
}

/// <summary>
/// The amber banner under the header while a cherry-pick is stopped in this checkout: where it stopped and why, what was
/// applied, and Continue, Skip this commit and Abort…. It reads Git's state files, so it also appears after a restart and
/// for a cherry-pick started in a terminal. Conflicts and "nothing left to commit" come from the checkout's status, so
/// staging a resolution enables Continue at the next refresh. UI thread.
/// </summary>
public sealed class CherryPickBanner : ObservableObject
{
    private readonly WorkspaceController _workspace;
    private readonly LatestRequest _read = new();
    private CherryPickState? _state;
    private WorkspaceSession? _session;

    public CherryPickBanner(WorkspaceController workspace)
    {
        _workspace = workspace;
        workspace.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(WorkspaceController.Session))
                Update();
        };
        Update();
    }

    /// <summary>Raised on the UI thread whenever what the banner shows may have changed.</summary>
    public event Action? Changed;

    /// <summary>The state last read from Git's files for the open checkout; null when no cherry-pick is stopped there.</summary>
    public CherryPickState? State => _state;

    public bool IsVisible => _state != null && _session != null;

    /// <summary>The checked-out branch the commits go to ("detached HEAD" without one).</summary>
    public string Target => _session == null ? "" : CherryPickRules.TargetOf(_session.Status);

    /// <summary>Conflicted paths in the checkout now (from the status).</summary>
    public IReadOnlyList<string> Conflicts => _session?.Status.Changes.Where(change => change.IsUnmerged).Select(change => change.Path).ToArray() ?? [];

    private bool HasStaged => _session?.Status.Changes.Any(change => change.IsStaged) == true;

    /// <summary>Stopped on a commit whose change the branch already has: nothing is left to commit, Skip is the way on.</summary>
    public bool IsEmpty => _state is { PickHead: not null, NoCommit: false } && Conflicts.Count == 0 && !HasStaged;

    /// <summary>Git stopped before it could start the current commit (no <c>CHERRY_PICK_HEAD</c>).</summary>
    public bool IsPaused => _state is { PickHead: null };

    public bool CanContinue => IsVisible && Conflicts.Count == 0 && !IsEmpty && !(IsPaused && HasStaged);

    /// <summary>Why Continue is disabled (its tooltip): "Resolve and stage SensorClient.cs first".</summary>
    public string ContinueReason => !IsVisible ? "No cherry-pick is in progress"
        : Conflicts is [var only] ? $"Resolve and stage {Path.GetFileName(only)} first"
        : Conflicts.Count > 1 ? $"Resolve and stage the {Conflicts.Count:N0} files with conflicts first"
        : IsEmpty ? $"Nothing to commit: {Target} already has this change. Skip this commit instead"
        : IsPaused && HasStaged ? "Commit or unstage the staged changes first"
        : "";

    /// <summary>Skip is the default action (an empty commit, or a commit Git could not start).</summary>
    public bool SkipIsDefault => IsEmpty || IsPaused;

    public bool ContinueIsDefault => CanContinue && !SkipIsDefault;

    /// <summary>"Cherry-picking 2 of 2 stopped: 1 file has conflicts".</summary>
    public string Headline
    {
        get
        {
            if (_state is not { } state)
                return "";
            var prefix = state.Total > 1 ? $"Cherry-picking {state.Position:N0} of {state.Total:N0} stopped" : "Cherry-pick stopped";
            if (IsPaused)
                return $"{prefix} before “{CurrentSubject}”";
            return Conflicts.Count switch
            {
                1 => $"{prefix}: 1 file has conflicts",
                > 1 => $"{prefix}: {Conflicts.Count:N0} files have conflicts",
                _ when IsEmpty => $"{prefix}: {Target} already has this change",
                _ => $"{prefix}: conflicts resolved"
            };
        }
    }

    /// <summary>The second line: the commits applied (up to two by name), the one it stopped on, and how many follow.</summary>
    public IReadOnlyList<CherryPickStep> Steps
    {
        get
        {
            if (_state is not { } state)
                return [];
            var steps = new List<CherryPickStep>();
            if (state.Applied.Count > 2)
                steps.Add(new CherryPickStep(CherryPickStepKind.Applied, $"{state.Applied.Count:N0} commits applied"));
            else
                steps.AddRange(state.Applied.Select(commit =>
                    new CherryPickStep(CherryPickStepKind.Applied, $"{Subject(commit.Subject)} · applied as {commit.ShortId}")));
            if (state.Current is { } current)
                steps.Add(new CherryPickStep(CherryPickStepKind.Stopped, $"{Subject(current.Subject)} ({current.ShortId})"));
            if (state.Remaining.Count > 0)
                steps.Add(new CherryPickStep(CherryPickStepKind.Remaining,
                    state.Remaining.Count == 1 ? "1 more after it" : $"{state.Remaining.Count:N0} more after it"));
            return steps;
        }
    }

    /// <summary>One line for the stops that need it: an empty commit, or a commit Git could not start.</summary>
    public string? Explanation => IsEmpty
        ? $"Nothing is left to commit: {Target} already has this change, so the copy would be empty. Skip it to go on."
        : IsPaused
            ? "Git could not start this commit (a merge commit needs a parent, or local changes were in the way). Skip it, or abort."
            : null;

    public bool HasExplanation => Explanation != null;

    /// <summary>The note under the Changes lists: what Continue commits.</summary>
    public string? MessageNote => _state is { PickHead: not null, NoCommit: false, Current: { } current } && !IsEmpty
        ? _state.RecordOrigin
            ? $"Commit message: the original's, ending with “(cherry picked from commit {current.ShortId}…)”. Continue commits it."
            : "Commit message: the original's. Continue commits it."
        : null;

    public bool HasMessageNote => MessageNote != null;

    /// <summary>
    /// Git stopped on a commit that Continue commits with the original message: the composer steps aside, because a commit
    /// from it would replace that message and drop the "(cherry picked from commit …)" line. Not for a run with
    /// <c>--no-commit</c> or a sequence paused before a commit, where committing is the user's.
    /// </summary>
    public bool OwnsCommit => _state is { PickHead: not null, NoCommit: false } && _session != null;

    /// <summary>"Use feature/heat-wave's version" (this checkout's side of a conflict).</summary>
    public string OursLabel => $"Use {Target}'s version";

    /// <summary>"Use 7f3a9b21's version" (the picked commit's side).</summary>
    public string TheirsLabel => _state?.Current is { } current ? $"Use {current.ShortId}'s version" : "Use the other side's version";

    /// <summary>The conflict tool's text: <see cref="OursLabel"/> during a cherry-pick, else "Use this checkout's version".</summary>
    public string UseOursText => IsVisible ? OursLabel : "Use this checkout's version";

    /// <summary>The conflict tool's text: <see cref="TheirsLabel"/> during a cherry-pick, else "Use the other side's version".</summary>
    public string UseTheirsText => IsVisible ? TheirsLabel : "Use the other side's version";

    /// <summary>What the Abort confirmation says the branch returns to.</summary>
    public string AbortMessage => _state is { Applied.Count: > 0 } state
        ? $"This returns {Target} to where it was before the cherry-pick: the {CherryPickRules.Commits(state.Applied.Count)} it applied " +
          "and any conflict resolution are removed."
        : $"This returns {Target} to where it was before the cherry-pick, and removes any conflict resolution.";

    private string CurrentSubject => Subject(_state?.Current?.Subject ?? "the next commit");

    private static string Subject(string subject) => subject.Length > 0 ? subject : "(no message)";

    /// <summary>Re-reads the state for the open checkout (a new status, a refresh). Latest request wins.</summary>
    public void Update()
    {
        var session = _workspace.Session;
        if (session?.Status.Operation != GitRepository.CherryPickInProgress || session.Location.IsBare)
        {
            _read.Cancel();
            Apply(session, null);
            return;
        }
        // The status may already change what the banner says (a conflict staged); the state follows from Git's files.
        if (_state != null && _session != null && Settings.PathKeys.Same(_session.CheckoutPath, session.CheckoutPath))
            Apply(session, _state);
        var ticket = _read.Begin();
        _ = Task.Run(async () =>
        {
            try
            {
                var state = await session.Git.ReadCherryPickStateAsync(session.Location, OffUiCancellation.From(ticket.Token)).ConfigureAwait(false);
                _workspace.Ui.Post(() =>
                {
                    if (ticket.IsCurrent && ReferenceEquals(_workspace.Session, session))
                        Apply(session, state);
                });
            }
            catch (Exception ex) when (ex is OperationCanceledException or GitException or IOException or InvalidOperationException
                                           or ObjectDisposedException)
            {
                // The banner keeps what it shows; the next refresh reads again.
            }
        }, ticket.Token);
    }

    private void Apply(WorkspaceSession? session, CherryPickState? state)
    {
        _session = state == null ? null : session;
        _state = state;
        foreach (var name in new[]
                 {
                     nameof(State), nameof(IsVisible), nameof(Target), nameof(Conflicts), nameof(IsEmpty), nameof(IsPaused), nameof(CanContinue),
                     nameof(ContinueReason), nameof(SkipIsDefault), nameof(ContinueIsDefault), nameof(Headline), nameof(Steps),
                     nameof(Explanation), nameof(HasExplanation), nameof(MessageNote), nameof(HasMessageNote), nameof(OursLabel),
                     nameof(TheirsLabel), nameof(UseOursText), nameof(UseTheirsText), nameof(AbortMessage), nameof(OwnsCommit)
                 })
            Raise(name);
        Changed?.Invoke();
    }
}
