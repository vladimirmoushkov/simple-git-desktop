using SimpleGit.Core;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Header;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Shell;

namespace SimpleGit.Workspace.Workflow;

/// <summary>
/// Cherry-pick: the History command (dialog, then the write), the banner's Continue, Skip and Abort, and the conflict
/// tools under the Changes lists. Every write goes through the operation tracker and re-reads the checkout after it.
/// Attached once by the shell. Owner: cherry-pick feature.
/// </summary>
public static class CherryPickActions
{
    /// <summary>The message of the stash "Stash and cherry-pick" makes.</summary>
    public static string StashMessage(CherryPickPlan plan) => $"Before cherry-picking {plan.CountText} from {plan.Source}";

    public static void Attach(ShellViewModel shell)
    {
        var history = shell.History;
        var commands = shell.Commands;
        var banner = shell.CherryPick;

        void RefreshStart()
        {
            var start = commands[CherryPickCommands.Start];
            start.Label = history.CherryPickLabel;
            // The menu offers it on another branch's history; the shortcut works everywhere and says why it can't.
            start.IsVisible = history.IsOtherBranch;
            start.Description = history.CherryPick.Allowed ? history.CherryPick.Reason : CherryPickRules.Description;
            start.Refresh();
        }
        history.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName is nameof(HistoryWorkflow.CherryPick) or nameof(HistoryWorkflow.CherryPickLabel)
                or nameof(HistoryWorkflow.SelectedCommits) or nameof(HistoryWorkflow.IsOtherBranch))
                RefreshStart();
        };
        commands[CherryPickCommands.Start].SetHandler(_ => StartAsync(shell), _ => history.CherryPick.Allowed, _ => history.CherryPick.Reason);

        commands[CherryPickCommands.Continue].SetHandler(_ => StepAsync(shell, skip: false), _ => banner.CanContinue,
            _ => banner.ContinueReason);
        commands[CherryPickCommands.Skip].SetHandler(_ => StepAsync(shell, skip: true), _ => banner.IsVisible,
            _ => "No cherry-pick is in progress");
        commands[CherryPickCommands.Abort].SetHandler(_ => AbortAsync(shell), _ => banner.IsVisible, _ => "No cherry-pick is in progress");

        // Conflict tools: they act on the one selected conflicted file; during a cherry-pick they name the two sides.
        FileItem? SelectedConflict() =>
            shell.Workspace.HasSession && shell.Changes.Selection.Count == 1 && shell.Changes.Selected is { IsConflict: true, Change: not null } item
                ? item : null;
        string? NoConflict() => SelectedConflict() == null ? "Select a file with a conflict" : null;
        commands[CherryPickCommands.UseOurs].SetHandler(_ => TakeSideAsync(shell, ConflictSide.Ours), _ => SelectedConflict() != null,
            _ => NoConflict());
        commands[CherryPickCommands.UseTheirs].SetHandler(_ => TakeSideAsync(shell, ConflictSide.Theirs), _ => SelectedConflict() != null,
            _ => NoConflict());
        commands[CherryPickCommands.MarkResolved].SetHandler(_ => SelectedConflict() is { } item
                ? commands[ChangesCommands.StageFile].ExecuteAsync(item) : Task.CompletedTask,
            _ => SelectedConflict() != null, _ => NoConflict());

        void RefreshBanner()
        {
            commands[CherryPickCommands.UseOurs].Label = banner.UseOursText;
            commands[CherryPickCommands.UseTheirs].Label = banner.UseTheirsText;
            foreach (var id in new[]
                     {
                         CherryPickCommands.Continue, CherryPickCommands.Skip, CherryPickCommands.Abort, CherryPickCommands.UseOurs,
                         CherryPickCommands.UseTheirs, CherryPickCommands.MarkResolved
                     })
                commands[id].Refresh();
        }
        banner.Changed += RefreshBanner;
        shell.Changes.SelectionChanged += RefreshBanner;
        shell.Changes.ListsApplied += RefreshBanner;
        RefreshStart();
        RefreshBanner();
    }

    // ------------------------------------------------------------------ start

    private static async Task StartAsync(ShellViewModel shell)
    {
        var history = shell.History;
        if (shell.Workspace.Session is not { } session || history.CherryPickPlan is not { } plan || !history.CherryPick.Allowed)
            return;
        // Opens at once on what History holds; a merge commit's parents are named behind it.
        var changes = session.Status.Changes;
        var dialog = new CherryPickDialog(plan, changes.Count, changes.Any(change => change.IsStaged));
        var shown = shell.Dialogs.ShowAsync(dialog);
        if (plan.OldestFirst.FirstOrDefault(commit => commit.Parents.Count > 1) is { } merge)
            _ = dialog.LoadBehindAsync("Reading the merge commit's parents…",
                token => session.Git.ReadMessagesAsync(session.Location, merge.Parents, token),
                messages => dialog.ParentsLoaded(messages.Select(message => message.Split('\n')[0].Trim()).ToArray()), null, shell.Ui,
                shell.Time);
        if (!await shown.ConfigureAwait(true))
            return;
        if (!StillTheSame(shell, session, plan))
            return;
        await RunAsync(shell, shell.Workspace.Session!, plan, dialog.Options, dialog.StashFirst).ConfigureAwait(true);
    }

    /// <summary>After a dialog: the same checkout at the same HEAD, nothing in progress and nothing writing; reports why not.</summary>
    private static bool StillTheSame(ShellViewModel shell, WorkspaceSession before, CherryPickPlan plan)
    {
        if (shell.Workspace.Session is { } now && Settings.PathKeys.Same(now.CheckoutPath, before.CheckoutPath) &&
            now.Status.Head == plan.ExpectedHead && now.Status.Operation == null && !shell.Operations.IsWriting)
            return true;
        shell.Operations.ReportError(new OperationError("The checkout changed. Select the commits again to cherry-pick them.",
            "HEAD, the checkout or a running operation changed while the cherry-pick dialog was open.", "Cherry-pick"));
        return false;
    }

    private static async Task RunAsync(ShellViewModel shell, WorkspaceSession session, CherryPickPlan plan, CherryPickOptions options,
        bool stash)
    {
        var count = plan.CountText;
        var text = options.NoCommit ? $"Staging the changes of {count} from {plan.Source}…" : $"Cherry-picking {count} to {plan.Target}…";
        var message = StashMessage(plan);
        CherryPickResult? result = null;
        GitException? refused = null;
        var stashed = false;
        await shell.Operations.RunAsync(stash ? "Stashing changes before the cherry-pick…" : text, async operation =>
        {
            if (stash)
            {
                var pushed = await Task.Run(() => session.Git.StashAsync(session.Location, message, includeUntracked: true)).ConfigureAwait(true);
                stashed = pushed.Created;
                operation.Report(text);
            }
            using var progress = new GitOperationProgress(operation, text.TrimEnd('…'), shell.Time, mayPrompt: false);
            try
            {
                result = await Task.Run(() => session.Git.CherryPickAsync(session.Location, plan.Ids, options, progress, operation.Token))
                    .ConfigureAwait(true);
            }
            catch (GitException ex) when (!stashed && WouldBeOverwritten(ex.Message))
            {
                refused = ex;
            }
            catch (GitException ex) when (stashed)
            {
                // The explanation first, Git's output after a blank line: the status row shows the first paragraph.
                throw new GitException($"Git did not cherry-pick. Your changes are safe in the stash “{message}”.\n\n{ex.Message}", ex.ExitCode);
            }
        }, OperationOptions.Write).ConfigureAwait(true);
        shell.Workspace.Refresh(background: true);
        if (refused != null)
        {
            await OfferStashAsync(shell, session, plan, options, refused).ConfigureAwait(true);
            return;
        }
        if (result != null)
            Report(shell, result, plan.Target, options.NoCommit, stashed);
    }

    /// <summary>
    /// Git refused before it applied anything because changes would be overwritten: staged changes ("your local changes
    /// would be overwritten by cherry-pick"), modified files or untracked files in the way ("… would be overwritten by
    /// merge"). The same words in Git 2.39.
    /// </summary>
    internal static bool WouldBeOverwritten(string message) => message.Contains("would be overwritten", StringComparison.OrdinalIgnoreCase);

    /// <summary>Git refused because local changes or untracked files would be overwritten: offer to stash them and go on.</summary>
    private static async Task OfferStashAsync(ShellViewModel shell, WorkspaceSession session, CherryPickPlan plan, CherryPickOptions options,
        GitException refused)
    {
        var files = HeaderActions.OverwrittenFiles(refused.Message);
        var offer = new ConfirmationDialog($"Git did not cherry-pick to {plan.Target}",
            (files.Count == 1 ? "This file has" : files.Count > 1 ? "These files have" : "This checkout has") +
            " changes the cherry-pick would overwrite. Stash the changes so the cherry-pick starts clean, or cancel and keep them.",
            files.Count > 0 ? string.Join("\n", files) : OperationError.Headline(refused.Message), "Stash and cherry-pick", destructive: false);
        if (!await shell.Dialogs.ShowAsync(offer).ConfigureAwait(true) || !StillTheSame(shell, session, plan))
            return;
        await RunAsync(shell, shell.Workspace.Session!, plan, options, stash: true).ConfigureAwait(true);
    }

    /// <summary>
    /// The success notice's quiet Show button: this checkout's History with the new commits selected. It does nothing once
    /// another checkout is open (the commits are not in its history).
    /// </summary>
    internal static NoticeAction ShowAction(ShellViewModel shell, IReadOnlyList<string> created)
    {
        var checkout = shell.Workspace.Session?.CheckoutPath;
        return new NoticeAction("Show", () =>
        {
            if (shell.Workspace.Session is { } session && PathKeys.Same(session.CheckoutPath, checkout))
                shell.History.ShowCommits(created);
        }, created.Count == 1 ? "Select the new commit in History" : $"Select the {created.Count} new commits in History");
    }

    /// <summary>The status row after a cherry-pick write: what was done, or where it stopped (the banner has the rest).</summary>
    private static void Report(ShellViewModel shell, CherryPickResult result, string target, bool noCommit, bool stashed)
    {
        var suffix = stashed ? " · changes stashed" : "";
        if (result.Completed)
        {
            var created = result.Created;
            shell.Operations.ShowNotice((noCommit ? "Staged the changes to commit"
                : created.Count == 0 ? "Cherry-pick finished; nothing new was committed"
                : $"Cherry-picked {CherryPickRules.Commits(created.Count)} to {target}") + suffix,
                noCommit || created.Count == 0 ? null : [ShowAction(shell, created)]);
            return;
        }
        switch (result.Stop)
        {
            case CherryPickStop.Conflicts:
                shell.Operations.ShowNotice($"Cherry-pick stopped: {(result.ConflictedPaths.Count == 1 ? "1 file has" : $"{result.ConflictedPaths.Count:N0} files have")} conflicts{suffix}");
                // The conflicts and their tools are in Changes.
                shell.Workspace.SetView(WorkspaceView.Changes);
                break;
            case CherryPickStop.Empty:
                shell.Operations.ShowNotice($"Cherry-pick stopped: {target} already has this change{suffix}");
                break;
            default:
                shell.Operations.ReportError(OperationError.FromText(result.Message, "Cherry-pick"));
                break;
        }
    }

    // ------------------------------------------------------------------ continue, skip, abort

    private static async Task StepAsync(ShellViewModel shell, bool skip)
    {
        if (shell.Workspace.Session is not { } session || !shell.CherryPick.IsVisible)
            return;
        var target = shell.CherryPick.Target;
        var noCommit = shell.CherryPick.State?.NoCommit == true;
        var text = skip ? "Skipping the commit…" : "Continuing the cherry-pick…";
        CherryPickResult? result = null;
        await shell.Operations.RunAsync(text, async operation =>
        {
            using var progress = new GitOperationProgress(operation, text.TrimEnd('…'), shell.Time, mayPrompt: false);
            result = await Task.Run(() => skip
                ? session.Git.SkipCherryPickAsync(session.Location, progress, operation.Token)
                : session.Git.ContinueCherryPickAsync(session.Location, progress, operation.Token)).ConfigureAwait(true);
        }, OperationOptions.Write).ConfigureAwait(true);
        shell.Workspace.Refresh(background: true);
        if (result != null)
            Report(shell, result, target, noCommit, stashed: false);
    }

    private static async Task AbortAsync(ShellViewModel shell)
    {
        if (shell.Workspace.Session is not { } session || !shell.CherryPick.IsVisible)
            return;
        var confirm = new ConfirmationDialog("Abort the cherry-pick?", shell.CherryPick.AbortMessage, null, "Abort cherry-pick", destructive: true);
        if (!await shell.Dialogs.ShowAsync(confirm).ConfigureAwait(true))
            return;
        if (shell.Workspace.Session is not { } current || !Settings.PathKeys.Same(current.CheckoutPath, session.CheckoutPath) ||
            shell.Operations.IsWriting)
        {
            shell.Operations.ShowNotice(HeaderActions.CheckoutChanged);
            return;
        }
        await shell.Operations.RunAsync("Aborting the cherry-pick…", operation =>
            Task.Run(() => current.Git.AbortCherryPickAsync(current.Location, null, operation.Token)), OperationOptions.UncancellableWrite,
            $"Cherry-pick aborted · {shell.CherryPick.Target} is back where it was").ConfigureAwait(true);
        shell.Workspace.Refresh(background: true);
    }

    // ------------------------------------------------------------------ conflict tools

    private static async Task TakeSideAsync(ShellViewModel shell, ConflictSide side)
    {
        if (shell.Workspace.Session is not { } session || shell.Changes.Selected is not { IsConflict: true } item)
            return;
        var label = side == ConflictSide.Ours ? shell.Commands[CherryPickCommands.UseOurs].Label : shell.Commands[CherryPickCommands.UseTheirs].Label;
        // The next conflict is selected next; with none left, the resolved file in Staged.
        shell.Changes.ExpectAfterWrite((unstaged, staged) => ChangeSelection.Single(
            unstaged.FirstOrDefault(file => file.IsConflict && file.Path != item.Path) ??
            staged.FirstOrDefault(file => file.Path == item.Path) ?? unstaged.FirstOrDefault() ?? staged.FirstOrDefault()));
        await shell.Operations.RunAsync($"{label} for {item.Name}…", _ =>
                Task.Run(() => session.Git.TakeConflictSideAsync(session.Location, item.Path, side)), OperationOptions.UncancellableWrite,
            $"Resolved {item.Name}").ConfigureAwait(true);
        shell.Workspace.Refresh(background: true);
    }
}
