using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Dialogs;
using GitWorktreeClient.Workspace.Operations;
using GitWorktreeClient.Workspace.Settings;
using GitWorktreeClient.Workspace.Shell;

namespace GitWorktreeClient.Workspace.Workflow;

/// <summary>
/// "Stash changes": an optional message and whether untracked files go too (they do by default). The subtitle names
/// how many files and where they come from.
/// </summary>
public sealed class StashDialog : FormDialog
{
    public StashDialog(int changedFiles, string? branch) : base("Stash changes")
    {
        var files = changedFiles == 1 ? "1 changed file" : $"{changedFiles:N0} changed files";
        Subtitle = branch != null ? $"{files} on {branch}" : $"{files} on a detached HEAD";
        PrimaryText = "Stash";
        Message = Add(new TextField("Message", placeholder: "Describe the work in progress"));
        IncludeUntracked = Add(new CheckField("Include untracked files", isChecked: true));
    }

    public TextField Message { get; }
    public CheckField IncludeUntracked { get; }
}

/// <summary>
/// The stash writes and their commands: stash the checkout's changes, apply the open stash (keeping it, or deleting it
/// after a clean apply) and delete it after a confirmation. Each is one exclusive operation that must finish, followed
/// by a background refresh that re-reads the changes and the stash list. Stash, apply and delete are disabled during
/// a merge, rebase, cherry-pick or revert and in a bare repository, and say why. UI thread.
/// </summary>
public sealed class StashActions
{
    private readonly ShellViewModel _shell;

    internal StashActions(ShellViewModel shell)
    {
        _shell = shell;
        Attach();
        Stashes.ShownChanged += RefreshCommands;
        Stashes.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName is nameof(StashWorkflow.Page))
                RefreshCommands();
        };
        Changes.ListsApplied += RefreshCommands;
        Workspace.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(WorkspaceController.Session))
                RefreshCommands();
        };
    }

    private WorkspaceController Workspace => _shell.Workspace;
    private StashWorkflow Stashes => Workspace.Stashes;
    private ChangesWorkflow Changes => Workspace.Changes;
    private OperationTracker Operations => _shell.Operations;
    private CommandRegistry Commands => _shell.Commands;

    // ------------------------------------------------------------------ why a command is disabled

    /// <summary>Stash, apply and delete need a working checkout with no merge, rebase, cherry-pick or revert in progress.</summary>
    private string? CheckoutBlocked() => Workspace.Session switch
    {
        null => "Open a repository first",
        { Location.IsBare: true } => "A bare repository has no working files",
        { Status.Operation: { } operation } => $"{operation}. Finish it first",
        _ => null
    };

    /// <summary>Why "Stash changes…" is disabled, or null.</summary>
    public string? StashBlocked() => CheckoutBlocked() ?? Workspace.Session switch
    {
        { Status.Head: null } => "Commit once before stashing",
        { Status.Changes.Count: 0 } => "No changes to stash",
        _ when Changes.HasConflicts => "Resolve the conflicts first",
        _ => null
    };

    /// <summary>Why Apply and "Apply and delete" are disabled, or null.</summary>
    public string? ApplyBlocked() => CheckoutBlocked() ?? (Stashes.Shown == null ? "Open a stash"
        : Changes.HasConflicts ? "Resolve the conflicts in this checkout first" : null);

    /// <summary>Why Delete is disabled, or null.</summary>
    public string? DeleteBlocked() => CheckoutBlocked() ?? (Stashes.Shown == null ? "Open a stash" : null);

    private void Attach()
    {
        Commands[StashCommands.Stash].SetHandler(_ => StashAsync(), _ => StashBlocked() == null, _ => StashBlocked());
        Commands[StashCommands.Apply].SetHandler(_ => ApplyAsync(drop: false), _ => ApplyBlocked() == null, _ => ApplyBlocked());
        Commands[StashCommands.ApplyAndDelete].SetHandler(_ => ApplyAsync(drop: true), _ => ApplyBlocked() == null, _ => ApplyBlocked());
        Commands[StashCommands.Delete].SetHandler(_ => DeleteAsync(), _ => DeleteBlocked() == null, _ => DeleteBlocked());
    }

    private void RefreshCommands()
    {
        foreach (var id in new[] { StashCommands.Stash, StashCommands.Apply, StashCommands.ApplyAndDelete, StashCommands.Delete })
            Commands[id].Refresh();
    }

    // ------------------------------------------------------------------ stash

    /// <summary>"Stash changes…": the dialog, then <c>git stash push</c>; the notice names the stash.</summary>
    public async Task<bool> StashAsync()
    {
        if (StashBlocked() != null || Operations.IsWriting || Workspace.Session is not { } session)
            return false;
        var dialog = new StashDialog(session.Status.Changes.Count, session.Status.Branch);
        if (!await _shell.Dialogs.ShowAsync(dialog).ConfigureAwait(true) || !CanStillWrite(session))
            return false;
        var message = dialog.Message.Text.Trim();
        var untracked = dialog.IncludeUntracked.IsChecked;
        StashPushResult? pushed = null;
        var ok = await WriteAsync(session, "Stashing changes…", async () =>
            pushed = await session.Git.StashAsync(session.Location, message.Length > 0 ? message : null, untracked).ConfigureAwait(false));
        if (!ok || pushed == null)
            return false;
        Operations.ShowNotice(pushed.Created ? $"Stashed “{(message.Length > 0 ? message : StashItem.WorkInProgress)}”" : "No local changes to save");
        return pushed.Created;
    }

    // ------------------------------------------------------------------ apply

    /// <summary>
    /// Applies the open stash; with <paramref name="drop"/> it is deleted after a clean apply. Back to Changes afterwards,
    /// where the applied files show (the first conflicted file is selected when there are conflicts).
    /// </summary>
    public async Task<bool> ApplyAsync(bool drop)
    {
        if (ApplyBlocked() != null || Operations.IsWriting || Workspace.Session is not { } session || Stashes.Shown is not { } item)
            return false;
        StashApplyResult? result = null;
        var title = item.Title;
        var ok = await WriteAsync(session, drop ? $"Applying and deleting “{title}”…" : $"Applying “{title}”…",
            async () => result = await session.Git.ApplyStashAsync(session.Location, item.Entry, drop).ConfigureAwait(false),
            (unstaged, staged) => ChangeSelection.Single(unstaged.FirstOrDefault(file => file.IsConflict) ??
                                                         unstaged.FirstOrDefault() ?? staged.FirstOrDefault()));
        if (!ok || result == null)
            return false;
        if (SameCheckout(session))
            Stashes.Close();
        Operations.ShowNotice(ApplyNotice(title, drop, result));
        return true;
    }

    /// <summary>The notice after an apply: applied (and deleted), with conflicts, and whether the staged state came back.</summary>
    public static string ApplyNotice(string title, bool drop, StashApplyResult result)
    {
        var staged = result.IndexRestored ? "" : " (staged state not restored)";
        if (result.HasConflicts)
        {
            var files = result.Conflicts.Count == 1 ? "1 file" : $"{result.Conflicts.Count:N0} files";
            return $"Applied with conflicts in {files} · the stash is kept{staged}";
        }
        if (drop && !result.Dropped)
            return $"Applied “{title}” · the stash list changed, so the stash was kept{staged}";
        return (result.Dropped ? $"Applied and deleted “{title}”" : $"Applied “{title}”") + staged;
    }

    // ------------------------------------------------------------------ delete

    /// <summary>Deletes the open stash after a confirmation naming it (Cancel is the default). Back to the list.</summary>
    public async Task<bool> DeleteAsync()
    {
        if (DeleteBlocked() != null || Operations.IsWriting || Workspace.Session is not { } session || Stashes.Shown is not { } item)
            return false;
        var confirmed = await _shell.Dialogs.ShowAsync(DeleteConfirmation(item)).ConfigureAwait(true);
        if (!confirmed || !CanStillWrite(session))
            return false;
        if (Stashes.Shown?.Entry.Id != item.Entry.Id)
        {
            Operations.ShowNotice(GitRepository.StashListChanged);
            return false;
        }
        var target = Stashes.Shown.Entry;
        var ok = await WriteAsync(session, "Deleting the stash…", () => session.Git.DropStashAsync(session.Location, target));
        if (!ok)
            return false;
        // Back to the list; the refresh that follows every write closes it if this was the last stash.
        if (SameCheckout(session) && Stashes.IsDetailShown)
            Stashes.Back();
        Operations.ShowNotice("Stash deleted");
        return true;
    }

    /// <summary>"Delete this stash?" naming its message and branch; destructive, so Cancel is the default.</summary>
    public static ConfirmationDialog DeleteConfirmation(StashItem item) =>
        new("Delete this stash?",
            $"“{item.Title}” on {(item.Entry.Branch ?? "a detached HEAD")}.\nThis can't be undone.", null, "Delete", destructive: true);

    // ------------------------------------------------------------------ shared write path

    private bool SameCheckout(WorkspaceSession before) =>
        Workspace.Session is { } now && PathKeys.Same(now.CheckoutPath, before.CheckoutPath);

    /// <summary>After a dialog: the checkout must still be open and nothing may be writing; says why otherwise.</summary>
    private bool CanStillWrite(WorkspaceSession before)
    {
        if (!SameCheckout(before))
        {
            Operations.ShowNotice(Header.HeaderActions.CheckoutChanged);
            return false;
        }
        if (Operations.IsWriting)
        {
            Operations.ShowNotice(Header.HeaderActions.BlockedByWrite);
            return false;
        }
        return true;
    }

    /// <summary>
    /// One exclusive, uncancellable write through the tracker, then a background refresh (after failure too: a failed
    /// apply may have changed files), which re-reads the changes and the stash list and keeps an error or a notice.
    /// </summary>
    private async Task<bool> WriteAsync(WorkspaceSession session, string text, Func<Task> work,
        Func<IReadOnlyList<FileItem>, IReadOnlyList<FileItem>, ChangeSelection>? selectAfter = null)
    {
        var ok = await Operations.RunAsync(text, async operation =>
        {
            operation.EnterFinishing();
            await Task.Run(work).ConfigureAwait(false);
        }, OperationOptions.UncancellableWrite).ConfigureAwait(true);
        if (SameCheckout(session))
        {
            if (ok && selectAfter != null)
                Changes.ExpectAfterWrite(selectAfter);
            Workspace.Refresh(background: true);
        }
        return ok;
    }
}
