using SimpleGit.Core;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Shell;

namespace SimpleGit.Workspace.Workflow;

/// <summary>
/// The submodule commands: open a submodule as a repository and go back to its superproject, initialize, check out the
/// recorded commit (one or all), check out the latest commit of the branch it follows, stage the new commit, and sync its
/// URL. Every write goes through Core's write lock as one operation in the status row, with Git's progress and Cancel
/// while data moves; it is followed by a background refresh. A checkout that would move a submodule with changes inside,
/// or leave commits on no branch behind, asks first. UI thread.
/// </summary>
public sealed class SubmoduleActions
{
    private readonly ShellViewModel _shell;
    private (string Superproject, string Path, bool FromList)? _return;

    internal SubmoduleActions(ShellViewModel shell)
    {
        _shell = shell;
        Attach();
        List.TargetChanged += RefreshCommands;
        List.ListApplied += RefreshCommands;
        Workspace.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(WorkspaceController.Session))
                RefreshCommands();
        };
        Workspace.Opened += ReturnToList;
        RefreshCommands();
    }

    private WorkspaceController Workspace => _shell.Workspace;
    private SubmodulesWorkflow List => Workspace.SubmoduleList;
    private OperationTracker Operations => _shell.Operations;
    private CommandRegistry Commands => _shell.Commands;

    /// <summary>The submodule a command acts on: its parameter (a list row), else the one the detail shows.</summary>
    private SubmoduleEntry? EntryOf(object? parameter) => parameter switch
    {
        SubmoduleItem item => List.Entries.FirstOrDefault(entry => entry.Path == item.Path) ?? item.Entry,
        SubmoduleEntry entry => entry,
        _ => List.DetailVisible ? List.Target : null
    };

    // ------------------------------------------------------------------ why a command is disabled

    private string? CheckoutBlocked() => Workspace.Session switch
    {
        null => "Open a repository first",
        { Location.IsBare: true } => "A bare repository has no submodules checked out",
        _ => null
    };

    private string? OpenBlocked(object? parameter) => CheckoutBlocked() ?? EntryOf(parameter) switch
    {
        null => "Select a submodule",
        { IsInitialized: false } entry => $"Initialize {entry.Name} first: its files are not checked out",
        _ => null
    };

    private string? InitializeBlocked(object? parameter) => CheckoutBlocked() ?? EntryOf(parameter) switch
    {
        null => "Select a submodule",
        { IsInitialized: true } entry => $"{entry.Name} is initialized",
        { Directory.Length: 0 } entry => $"{entry.Name} is no longer in the index",
        _ => null
    };

    private string? MoveBlocked(object? parameter, bool latest) => CheckoutBlocked() ?? OperationBlocked() ?? EntryOf(parameter) switch
    {
        null => "Select a submodule",
        { IsInitialized: false } entry => $"Initialize {entry.Name} first",
        { Head: null } entry => $"{entry.Name}'s checked-out commit is unknown: open it to see its state",
        var entry when !latest && string.Equals(entry.Head, entry.Recorded, StringComparison.OrdinalIgnoreCase) =>
            $"{entry.Name} is at the recorded commit",
        _ => null
    };

    /// <summary>A merge, rebase, cherry-pick or revert is in progress in the superproject: finish it before moving submodules.</summary>
    private string? OperationBlocked() => Workspace.Session?.Status.Operation is { } operation ? $"{operation}. Finish it first" : null;

    private string? StageBlocked(object? parameter) => CheckoutBlocked() ?? EntryOf(parameter) switch
    {
        null => "Select a submodule",
        var entry when PointerRow(entry) == null => $"{entry.Name} has no new commit to stage",
        _ => null
    };

    private string? UpdateAllBlocked() => CheckoutBlocked() ?? OperationBlocked() ??
        (List.Entries.Any(entry => entry.IsInitialized) ? null : "No submodule is initialized");

    private string? InitializeAllBlocked() => CheckoutBlocked() ?? (List.CanInitializeAll ? null : "Every submodule is initialized");

    private string? SyncBlocked(object? parameter) => CheckoutBlocked() ?? EntryOf(parameter) switch
    {
        null => "Select a submodule",
        { IsInitialized: false } entry => $"Initialize {entry.Name} first",
        _ => null
    };

    private string? BackBlocked() => Workspace.Session?.Superproject == null ? "This repository is not a submodule" : null;

    private string? AddBlocked() => CheckoutBlocked() ?? OperationBlocked() ??
        (Workspace.Session?.Status.Head == null ? "Commit once before adding a submodule" : null);

    private string? RemoveBlocked(object? parameter) => CheckoutBlocked() ?? OperationBlocked() ?? EntryOf(parameter) switch
    {
        null => "Select a submodule",
        { Directory.Length: 0 } entry => $"{entry.Name} is no longer in the index",
        _ => null
    };

    /// <summary>The unstaged Changes row that stages the submodule's new commit, if any.</summary>
    private FileItem? PointerRow(SubmoduleEntry entry) =>
        Workspace.Changes.Unstaged.FirstOrDefault(item => item.Path == entry.Path && item is { IsSubmodule: true, CanStage: true });

    private void Attach()
    {
        Commands[SubmoduleCommands.Open].SetHandler(parameter => Open(EntryOf(parameter)), parameter => OpenBlocked(parameter) == null,
            parameter => OpenBlocked(parameter));
        Commands[SubmoduleCommands.BackToSuperproject].SetHandler(_ => Back(), _ => BackBlocked() == null, _ => BackBlocked());
        Commands[SubmoduleCommands.Initialize].SetHandler(parameter => InitializeAsync(EntryOf(parameter) is { } entry ? [entry] : []),
            parameter => InitializeBlocked(parameter) == null, parameter => InitializeBlocked(parameter));
        Commands[SubmoduleCommands.InitializeAll].SetHandler(_ => InitializeAsync(List.Entries.Where(entry => !entry.IsInitialized).ToArray()),
            _ => InitializeAllBlocked() == null, _ => InitializeAllBlocked());
        Commands[SubmoduleCommands.UpdateAll].SetHandler(_ => UpdateAllAsync(), _ => UpdateAllBlocked() == null, _ => UpdateAllBlocked());
        Commands[SubmoduleCommands.CheckOutRecorded].SetHandler(parameter => CheckOutAsync(EntryOf(parameter), latest: false),
            parameter => MoveBlocked(parameter, latest: false) == null, parameter => MoveBlocked(parameter, latest: false));
        Commands[SubmoduleCommands.PullLatest].SetHandler(parameter => CheckOutAsync(EntryOf(parameter), latest: true),
            parameter => MoveBlocked(parameter, latest: true) == null, parameter => MoveBlocked(parameter, latest: true));
        Commands[SubmoduleCommands.StagePointer].SetHandler(parameter => StagePointerAsync(EntryOf(parameter)),
            parameter => StageBlocked(parameter) == null, parameter => StageBlocked(parameter));
        Commands[SubmoduleCommands.SyncUrl].SetHandler(parameter => SyncUrlAsync(EntryOf(parameter)), parameter => SyncBlocked(parameter) == null,
            parameter => SyncBlocked(parameter));
        Commands[SubmoduleCommands.Add].SetHandler(_ => AddAsync(), _ => AddBlocked() == null, _ => AddBlocked());
        Commands[SubmoduleCommands.Remove].SetHandler(parameter => RemoveAsync(EntryOf(parameter)), parameter => RemoveBlocked(parameter) == null,
            parameter => RemoveBlocked(parameter));
    }

    private static readonly string[] Ids =
    [
        SubmoduleCommands.Open, SubmoduleCommands.BackToSuperproject, SubmoduleCommands.Initialize, SubmoduleCommands.InitializeAll,
        SubmoduleCommands.UpdateAll, SubmoduleCommands.CheckOutRecorded, SubmoduleCommands.PullLatest, SubmoduleCommands.StagePointer,
        SubmoduleCommands.SyncUrl, SubmoduleCommands.Add, SubmoduleCommands.Remove
    ];

    /// <summary>Labels name the submodule and the commit: "Open web", "Check out the recorded a1b2c3d4", "Pull latest from main".</summary>
    private void RefreshCommands()
    {
        var entry = List.DetailVisible ? List.Target : null;
        Commands[SubmoduleCommands.Open].Label = entry != null ? $"Open {entry.Name}" : "Open";
        Commands[SubmoduleCommands.CheckOutRecorded].Label = entry is { Recorded.Length: > 0 }
            ? $"Check out the recorded {SubmoduleItem.Short(entry.Recorded)}" : "Check out recorded";
        var branch = entry != null ? List.DeclarationOf(entry.Path)?.Branch : null;
        Commands[SubmoduleCommands.PullLatest].Label = branch is { Length: > 0 } && branch != "." ? $"Pull latest from {branch}" : "Pull latest";
        Commands[SubmoduleCommands.SyncUrl].Label = entry != null ? $"Sync the URL of {entry.Name}" : "Sync URL";
        Commands[SubmoduleCommands.Remove].Label = entry != null ? $"Remove {entry.Name}…" : "Remove submodule…";
        Commands[SubmoduleCommands.BackToSuperproject].Label = Workspace.Session?.Superproject is { } superproject
            ? $"Back to {superproject.Name}" : "Back";
        foreach (var id in Ids)
            Commands[id].Refresh();
    }

    // ------------------------------------------------------------------ open and back

    /// <summary>Opens the submodule's checkout through the normal open path; Back returns to the list if it came from there.</summary>
    public void Open(SubmoduleEntry? entry)
    {
        if (entry is not { IsInitialized: true } || Workspace.Session is not { } session || Operations.IsWriting)
            return;
        _return = (session.CheckoutPath, entry.Path, List.IsOpen);
        Workspace.Open(entry.Directory);
    }

    /// <summary>"Back to platform": opens the superproject; the submodule's row is selected in its list.</summary>
    public void Back()
    {
        if (Workspace.Session?.Superproject is not { } superproject || Operations.IsWriting)
            return;
        var fromList = _return is { } known && PathKeys.Same(known.Superproject, superproject.Worktree) ? known.FromList : false;
        _return = (superproject.Worktree, superproject.Path, fromList);
        Workspace.Open(superproject.Worktree);
    }

    /// <summary>After an open: back in the superproject, the list shows again (if Open came from it) with the submodule selected.</summary>
    private void ReturnToList()
    {
        if (_return is not { } back || Workspace.Session is not { } session)
            return;
        if (!PathKeys.Same(session.CheckoutPath, back.Superproject))
        {
            // The submodule itself opened: keep the way back.
            if (session.Superproject is { } parent && PathKeys.Same(parent.Worktree, back.Superproject))
                return;
            _return = null;
            return;
        }
        _return = null;
        // Opening a clean submodule may have shown History; the list is in the Changes tab.
        if (back.FromList)
        {
            List.OpenList();
            List.SelectInList(back.Path);
        }
    }

    // ------------------------------------------------------------------ writes

    /// <summary>Initializes <paramref name="entries"/>: clone and check out the recorded commits (Cancel while data moves).</summary>
    public async Task<bool> InitializeAsync(IReadOnlyList<SubmoduleEntry> entries)
    {
        if (entries.Count == 0 || Workspace.Session is not { } session || Operations.IsWriting)
            return false;
        var paths = entries.Select(entry => entry.Path).ToArray();
        var noun = paths.Length == 1 ? paths[0] : $"{paths.Length:N0} submodules";
        return await WriteAsync(session, $"Initializing {noun}…", $"Initializing {noun}", mayPrompt: true,
            (progress, token) => session.Git.InitializeSubmodulesAsync(session.Location, paths, progress, token),
            $"Initialized {noun}").ConfigureAwait(true);
    }

    /// <summary>
    /// Check out the recorded commit, or (<paramref name="latest"/>) the latest commit of the branch the submodule follows.
    /// Asks first when the submodule has changes inside or commits on no branch that the move would leave behind.
    /// </summary>
    public async Task<bool> CheckOutAsync(SubmoduleEntry? entry, bool latest)
    {
        if (entry is not { IsInitialized: true } || MoveBlocked(entry, latest) != null || Workspace.Session is not { } session ||
            Operations.IsWriting)
            return false;
        var recorded = SubmoduleItem.Short(entry.Recorded);
        var branch = List.DeclarationOf(entry.Path)?.Branch is { Length: > 0 } declared && declared != "." ? declared : null;
        var risks = Risks(entry);
        if (risks.Count > 0 || UnknownRisk(entry))
        {
            var where = latest ? $"the latest commit of {branch ?? "the branch it follows"}" : $"the recorded commit {recorded}";
            var dialog = new ConfirmationDialog(latest ? $"Pull the latest {entry.Name}?" : $"Check out the recorded commit in {entry.Name}?",
                $"{entry.Name} moves to {where}, detached." + (risks.Count > 0 ? "\n\n" + string.Join("\n", risks) : "") +
                (UnknownRisk(entry) ? "\n\nCommits checked out on no branch are left behind; Git's reflog keeps them for a while." : ""),
                entry.Path, latest ? "Pull latest" : $"Check out {recorded}", destructive: Unreferenced(entry) > 0);
            if (!await _shell.Dialogs.ShowAsync(dialog).ConfigureAwait(true) || !CanStillWrite(session))
                return false;
        }
        return latest
            ? await WriteAsync(session, $"Pulling the latest {entry.Name}…", $"Pulling the latest {entry.Name}", mayPrompt: true,
                (progress, token) => session.Git.CheckOutLatestSubmoduleAsync(session.Location, entry.Path, progress, token),
                $"{entry.Name} is at the latest {branch ?? "commit"} · stage it to record it").ConfigureAwait(true)
            : await WriteAsync(session, $"Checking out {recorded} in {entry.Name}…", $"Checking out {recorded} in {entry.Name}", mayPrompt: true,
                (progress, token) => session.Git.CheckOutRecordedSubmodulesAsync(session.Location, [entry.Path], progress, token),
                $"{entry.Name} is at the recorded commit {recorded}").ConfigureAwait(true);
    }

    /// <summary>"Update all": every initialized submodule to its recorded commit; asks first when any would move.</summary>
    public async Task<bool> UpdateAllAsync()
    {
        if (UpdateAllBlocked() != null || Workspace.Session is not { } session || Operations.IsWriting)
            return false;
        var moving = List.Entries.Where(entry => entry is { IsInitialized: true } &&
                                                 !string.Equals(entry.Head, entry.Recorded, StringComparison.OrdinalIgnoreCase)).ToArray();
        if (moving.Length > 0)
        {
            var names = string.Join(", ", moving.Take(5).Select(entry => entry.Path)) + (moving.Length > 5 ? $" and {moving.Length - 5:N0} more" : "");
            var risks = moving.SelectMany(entry => Risks(entry).Select(risk => risk)).ToList();
            if (moving.Any(UnknownRisk))
                risks.Add("Commits checked out on no branch are left behind; Git's reflog keeps them for a while.");
            var dialog = new ConfirmationDialog(moving.Length == 1 ? "Check out the recorded commit?" : $"Check out the recorded commits in {moving.Length:N0} submodules?",
                $"{(moving.Length == 1 ? "This submodule moves" : "These submodules move")} to the commit the superproject records, detached." +
                (risks.Count > 0 ? "\n\n" + string.Join("\n", risks.Distinct()) : ""),
                names, moving.Length == 1 ? "Update 1 submodule" : $"Update {moving.Length:N0} submodules",
                destructive: moving.Any(entry => Unreferenced(entry) > 0));
            if (!await _shell.Dialogs.ShowAsync(dialog).ConfigureAwait(true) || !CanStillWrite(session))
                return false;
        }
        return await WriteAsync(session, "Updating submodules…", "Updating submodules", mayPrompt: true,
            (progress, token) => session.Git.CheckOutRecordedSubmodulesAsync(session.Location, [], progress, token),
            "Every initialized submodule is at its recorded commit").ConfigureAwait(true);
    }

    /// <summary>Stages the submodule's new commit (<c>git add</c>), as the row's stage button does.</summary>
    public async Task<bool> StagePointerAsync(SubmoduleEntry? entry)
    {
        if (entry == null || PointerRow(entry) is not { } row)
            return false;
        return await Commands[ChangesCommands.StageFile].ExecuteAsync(row).ConfigureAwait(true);
    }

    public async Task<bool> SyncUrlAsync(SubmoduleEntry? entry)
    {
        if (entry is not { IsInitialized: true } || Workspace.Session is not { } session || Operations.IsWriting)
            return false;
        return await WriteAsync(session, $"Syncing the URL of {entry.Name}…", $"Syncing the URL of {entry.Name}", mayPrompt: false,
            (_, _) => session.Git.SyncSubmoduleUrlAsync(session.Location, entry.Path),
            $"{entry.Name}'s URL now matches .gitmodules").ConfigureAwait(true);
    }

    /// <summary>
    /// "Add submodule…": the dialog (URL, folder, branch), then <c>git submodule add</c> with Git's progress and Cancel while
    /// data moves. The list then shows it, selected; the new submodule and <c>.gitmodules</c> are staged.
    /// </summary>
    public async Task<bool> AddAsync()
    {
        if (AddBlocked() != null || Workspace.Session is not { Location.WorktreePath: { } worktree } session || Operations.IsWriting)
            return false;
        var dialog = new AddSubmoduleDialog(session.RepositoryName, worktree,
            List.Entries.Select(entry => entry.Path).ToHashSet(StringComparer.Ordinal));
        if (!await _shell.Dialogs.ShowAsync(dialog).ConfigureAwait(true) || !CanStillWrite(session))
            return false;
        var url = dialog.Url.Text.Trim();
        var path = dialog.RelativePath;
        var branch = dialog.Branch.Text.Trim();
        var ok = await WriteAsync(session, $"Adding {path}…", $"Adding {path}", mayPrompt: true,
            (progress, token) => session.Git.AddSubmoduleAsync(session.Location, url, path, branch.Length > 0 ? branch : null, progress, token),
            $"Added {path} · commit to record it").ConfigureAwait(true);
        if (ok && SameCheckout(session))
        {
            void Select()
            {
                List.ListApplied -= Select;
                if (List.Entries.Any(entry => entry.Path == path))
                {
                    List.OpenList();
                    List.SelectInList(path);
                }
            }
            List.ListApplied += Select;
        }
        return ok;
    }

    /// <summary>
    /// "Remove submodule…": a destructive confirmation naming the path (Cancel is the default, the changes inside it are
    /// counted), then <c>git submodule deinit --force</c> and <c>git rm</c>; the removal is staged.
    /// </summary>
    public async Task<bool> RemoveAsync(SubmoduleEntry? entry)
    {
        if (entry == null || RemoveBlocked(entry) != null || Workspace.Session is not { } session || Operations.IsWriting)
            return false;
        var location = session.Location;
        var inside = Workspace.Submodules.InsideCountsFor(location).TryGetValue(entry.Path, out var count) ? count : 0;
        var lost = inside > 0 ? $" Its {(inside == 1 ? "change" : $"{inside:N0} changes")} inside {(inside == 1 ? "is" : "are")} discarded." : "";
        var dialog = new ConfirmationDialog($"Remove the submodule {entry.Name}?",
            $"Its files are deleted from this checkout and the removal is staged with .gitmodules; commit to record it.{lost} " +
            "Git keeps its repository under .git/modules, so its commits stay.", entry.Path, "Remove", destructive: true);
        if (!await _shell.Dialogs.ShowAsync(dialog).ConfigureAwait(true) || !CanStillWrite(session))
            return false;
        return await WriteAsync(session, $"Removing {entry.Path}…", $"Removing {entry.Path}", mayPrompt: false,
            (_, _) => session.Git.RemoveSubmoduleAsync(location, entry.Path),
            $"Removed {entry.Path} · commit to record it").ConfigureAwait(true);
    }

    // ------------------------------------------------------------------ what a move would risk

    /// <summary>Changes inside (from the scan) and commits on no branch (when the detail read them), in words.</summary>
    private List<string> Risks(SubmoduleEntry entry)
    {
        var risks = new List<string>(2);
        var location = Workspace.Session?.Location;
        if (location != null && Workspace.Submodules.InsideCountsFor(location).TryGetValue(entry.Path, out var inside) && inside > 0)
            risks.Add($"{entry.Name} has {(inside == 1 ? "1 change" : $"{inside:N0} changes")} inside: Git keeps them, or stops if the other commit changes the same files.");
        else if (Workspace.Session?.Status.Changes.Any(change => change.Path == entry.Path && change.ChangedInside) == true)
            risks.Add($"{entry.Name} has changes inside: Git keeps them, or stops if the other commit changes the same files.");
        if (Unreferenced(entry) is > 0 and var lost)
            risks.Add($"{(lost == 1 ? "1 commit" : $"{lost:N0} commits")} checked out in {entry.Name} {(lost == 1 ? "is" : "are")} on no branch and will be left behind; Git's reflog keeps {(lost == 1 ? "it" : "them")} for a while.");
        return risks;
    }

    /// <summary>The commits on no branch the detail read for this checkout, or null when not read.</summary>
    private int? Unreferenced(SubmoduleEntry entry) =>
        List.Target is { } target && target.Path == entry.Path && string.Equals(target.Head, entry.Head, StringComparison.OrdinalIgnoreCase)
            ? List.TargetUnreferenced : null;

    /// <summary>A detached checkout away from the recorded commit whose commits on no branch were not counted yet.</summary>
    private bool UnknownRisk(SubmoduleEntry entry) =>
        entry is { Branch: null, Head: { } head } && !string.Equals(head, entry.Recorded, StringComparison.OrdinalIgnoreCase) &&
        Unreferenced(entry) == null;

    // ------------------------------------------------------------------ shared write path

    private bool SameCheckout(WorkspaceSession before) =>
        Workspace.Session is { } now && PathKeys.Same(now.CheckoutPath, before.CheckoutPath);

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
    /// One exclusive write with Git's progress in the status row and, for a transfer (<paramref name="mayPrompt"/>), Cancel
    /// while data moves (Core says when the write must finish); then a background refresh (after a failure too: a stopped
    /// update may have moved some submodules).
    /// </summary>
    private async Task<bool> WriteAsync(WorkspaceSession session, string text, string subject, bool mayPrompt,
        Func<IProgress<GitProgress>, CancellationToken, Task> work, string notice)
    {
        // A local write (Sync URL, Remove) has nothing to cancel once it runs; a transfer may prompt and can be cancelled.
        var transfer = mayPrompt;
        var ok = await Operations.RunAsync(text, async operation =>
        {
            if (!transfer)
                operation.EnterFinishing();
            using var progress = new GitOperationProgress(operation, subject, Workspace.Time, mayPrompt);
            await Task.Run(() => work(progress, operation.Token)).ConfigureAwait(true);
        }, transfer ? OperationOptions.Write : OperationOptions.UncancellableWrite, notice).ConfigureAwait(true);
        if (SameCheckout(session))
            Workspace.Refresh(background: true);
        return ok;
    }
}
