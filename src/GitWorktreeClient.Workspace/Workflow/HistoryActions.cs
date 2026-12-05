using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Comparison;
using GitWorktreeClient.Workspace.Operations;
using GitWorktreeClient.Workspace.Platform;
using GitWorktreeClient.Workspace.Shell;

namespace GitWorktreeClient.Workspace.Workflow;

/// <summary>
/// The History and comparison commands: copy IDs and messages (history order), show a commit in a terminal, paging,
/// search, undo and squash, and the comparison's file actions (reveal, terminal, editor, export). Attached once by the
/// shell. Owner: history feature.
/// </summary>
public static class HistoryActions
{
    /// <summary>
    /// Resolves the author for a squash (the changes feature's identity rules: the per-repository or app default identity).
    /// Null, or a null result, lets Git use its configured identity.
    /// </summary>
    public static Func<WorkspaceSession, CancellationToken, Task<GitIdentity?>>? ResolveAuthor { get; set; }

    public static void Attach(ShellViewModel shell)
    {
        var history = shell.History;
        var commands = shell.Commands;
        var state = new FileState();

        string[] selectionCommands =
        [
            HistoryCommands.CopyCommitId, HistoryCommands.CopyShownCommitId, HistoryCommands.CopyCommitMessage,
            HistoryCommands.ShowInTerminal, HistoryCommands.UndoCommit, HistoryCommands.SquashCommits,
            HistoryCommands.NewerCommits, HistoryCommands.OlderCommits, HistoryCommands.ClearSearch
        ];
        void RefreshSelectionCommands()
        {
            var count = history.SelectionCount;
            commands[HistoryCommands.CopyCommitId].Label = count > 1 ? $"Copy {count:N0} commit IDs" : "Copy commit ID";
            commands[HistoryCommands.CopyCommitMessage].Label = count > 1 ? $"Copy {count:N0} commit messages" : "Copy commit message";
            commands[HistoryCommands.SquashCommits].Label = count > 1 ? $"Squash {count:N0} commits…" : "Squash commits…";
            commands[HistoryCommands.UndoCommit].IsVisible = count <= 1;
            commands[HistoryCommands.SquashCommits].IsVisible = count > 1;
            commands[HistoryCommands.ShowInTerminal].IsVisible = count <= 1;
            commands[HistoryCommands.UndoCommit].Description = history.Undo.Allowed ? history.Undo.Reason : HistoryRules.UndoDescription;
            commands[HistoryCommands.SquashCommits].Description = history.Squash.Allowed ? history.Squash.Reason
                : "Combine the selected commits into one";
            foreach (var id in selectionCommands)
                commands[id].Refresh();
        }
        history.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName is nameof(HistoryWorkflow.SelectedCommits) or nameof(HistoryWorkflow.SelectedCommit)
                or nameof(HistoryWorkflow.Undo) or nameof(HistoryWorkflow.Squash) or nameof(HistoryWorkflow.IsReadingRevisions)
                or nameof(HistoryWorkflow.SearchText) or nameof(HistoryWorkflow.ActiveQuery) or nameof(HistoryWorkflow.Commits))
                RefreshSelectionCommands();
        };
        history.PagingChanged += RefreshSelectionCommands;
        shell.Workspace.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(WorkspaceController.Session))
                history.RefreshEligibility();
        };

        // ---- commits
        commands[HistoryCommands.CopyCommitId].SetHandler(async _ =>
        {
            var ids = history.SelectedInListOrder.Select(item => item.Commit.Id).ToArray();
            await shell.Platform.Clipboard.SetTextAsync(string.Join("\n", ids)).ConfigureAwait(true);
            shell.Operations.ShowNotice(ids.Length == 1 ? $"Copied {ids[0][..Math.Min(8, ids[0].Length)]}" : $"Copied {ids.Length:N0} commit IDs");
        }, _ => history.SelectionCount > 0, _ => "Select a commit");

        commands[HistoryCommands.CopyShownCommitId].SetHandler(async _ =>
        {
            var commit = history.SelectedCommit!.Commit;
            await shell.Platform.Clipboard.SetTextAsync(commit.Id).ConfigureAwait(true);
            shell.Operations.ShowNotice($"Copied {commit.ShortId}");
        }, _ => history.SelectedCommit != null, _ => "Select a commit");

        commands[HistoryCommands.CopyCommitMessage].SetHandler(async _ =>
        {
            var commits = history.SelectedInListOrder.Select(item => item.Commit).ToArray();
            var messages = await history.ReadMessagesAsync(commits).ConfigureAwait(true);
            if (messages == null)
                return;
            var text = string.Join("\n\n", messages.Select(message => message.TrimEnd()).Where(message => message.Length > 0));
            if (text.Length == 0)
            {
                shell.Operations.ShowNotice(commits.Length == 1 ? "The selected commit has no message." : "The selected commits have no message.");
                return;
            }
            await shell.Platform.Clipboard.SetTextAsync(text).ConfigureAwait(true);
            shell.Operations.ShowNotice(commits.Length == 1 ? "Copied the commit message" : $"Copied {commits.Length:N0} commit messages");
        }, _ => history.SelectionCount > 0 && !history.IsReadingRevisions,
            _ => history.SelectionCount == 0 ? "Select a commit" : "Reading commit messages…");

        string? TerminalBlocked()
        {
            if (history.SelectionCount != 1 || history.SelectedCommits[0] is not { } item)
                return "Select one commit";
            if (!HistoryRules.IsFullObjectId(item.Commit.Id))
                return "This commit has no full object ID";
            if (!shell.Platform.Shell.CanRunInTerminal)
                return "Running a command in a terminal is not supported on this system";
            return null;
        }
        commands[HistoryCommands.ShowInTerminal].SetHandler(async _ =>
        {
            var session = shell.Workspace.Session!;
            var commit = history.SelectedCommits[0].Commit;
            var git = await Task.Run(() => shell.Platform.Git.FindGit()).ConfigureAwait(true)
                      ?? throw new ShellLaunchException("Git was not found.");
            await shell.Platform.Shell.RunInTerminalAsync(session.CheckoutPath, git,
                ["--no-pager", "show", "--no-ext-diff", "--stat", "--format=fuller", commit.Id, "--"]).ConfigureAwait(true);
        }, _ => TerminalBlocked() == null, _ => TerminalBlocked());

        commands[HistoryCommands.NewerCommits].SetHandler(_ => history.NewerPage(), _ => history.CanGoNewer,
            _ => history.IsLoadingCommits ? "Reading commits…" : "This is the newest page");
        commands[HistoryCommands.OlderCommits].SetHandler(_ => history.OlderPage(), _ => history.CanGoOlder,
            _ => history.IsLoadingCommits ? "Reading commits…" : "This is the oldest page");
        commands[HistoryCommands.ClearSearch].SetHandler(_ => history.ClearSearch(),
            _ => history.HasSearchText || history.IsSearchActive, _ => "Nothing to clear");

        commands[HistoryCommands.UndoCommit].SetHandler(_ => UndoAsync(shell), _ => history.Undo.Allowed, _ => history.Undo.Reason);
        commands[HistoryCommands.SquashCommits].SetHandler(_ => SquashAsync(shell), _ => history.Squash.Allowed, _ => history.Squash.Reason);

        // ---- comparison file actions
        // Comparison reads are operations too (Cancel in the status row after 150 ms).
        shell.Workspace.Changes.Comparison.Tracker ??= shell.Operations;
        foreach (var comparison in new[] { shell.Workspace.Changes.Comparison, history.Comparison })
        {
            comparison.ExternalAction = request => FullPath(shell, request) is { } path
                ? ("Open externally", new RelayCommand(() => Launch(shell, () => shell.Platform.Shell.OpenFileAsync(path))))
                : null;
            comparison.PropertyChanged += (_, e) =>
            {
                if (e.PropertyName == nameof(ComparisonWorkflow.Request))
                    state.Update(shell, RefreshFileCommands);
            };
        }
        shell.Workspace.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName is nameof(WorkspaceController.View) or nameof(WorkspaceController.Session))
                state.Update(shell, RefreshFileCommands);
        };
        void RefreshFileCommands()
        {
            foreach (var id in new[]
                     {
                         HistoryCommands.RevealFile, HistoryCommands.OpenFileExternally, HistoryCommands.OpenInEditor,
                         HistoryCommands.OpenTerminalHere, HistoryCommands.CopyPath, HistoryCommands.ExportPatch
                     })
                commands[id].Refresh();
        }

        commands[HistoryCommands.RevealFile].SetHandler(_ =>
            state.Exists ? shell.Platform.Shell.RevealFileAsync(state.Path!) : shell.Platform.Shell.OpenFolderAsync(state.Folder!),
            _ => state.Folder != null, _ => state.Reason);
        commands[HistoryCommands.OpenFileExternally].SetHandler(_ => shell.Platform.Shell.OpenFileAsync(state.Path!),
            _ => state.Exists, _ => state.MissingReason);
        commands[HistoryCommands.OpenInEditor].SetHandler(_ => OpenInEditorAsync(shell, state.Path!),
            _ => state.Exists, _ => state.MissingReason);
        commands[HistoryCommands.OpenTerminalHere].SetHandler(_ => shell.Platform.Shell.OpenTerminalAsync(state.Folder!),
            _ => state.Folder != null, _ => state.Reason);
        commands[HistoryCommands.CopyPath].SetHandler(async _ =>
        {
            await shell.Platform.Clipboard.SetTextAsync(state.Path!).ConfigureAwait(true);
            shell.Operations.ShowNotice($"Copied {state.Path}");
        }, _ => state.Path != null, _ => state.Reason);
        commands[HistoryCommands.ExportPatch].SetHandler(_ => ExportPatchAsync(shell), _ => ActiveRequest(shell) != null,
            _ => "Select a file");
        state.Update(shell, RefreshFileCommands);
        RefreshSelectionCommands();
    }

    // ------------------------------------------------------------------ undo

    private static async Task UndoAsync(ShellViewModel shell)
    {
        var history = shell.History;
        if (shell.Workspace.Session is not { } session || !history.Undo.Allowed || history.SelectedCommits is not [var item])
            return;
        var branch = session.Status.Branch!;
        var commit = item.Commit;
        if (!await shell.Dialogs.ShowAsync(new UndoCommitDialog(commit, branch)).ConfigureAwait(true))
            return;
        // Re-check after the dialog: the checkout may have moved meanwhile (Core checks again under its write lock).
        if (shell.Workspace.Session is not { } current || current.Location != session.Location || current.Status.Head != commit.Id ||
            current.Status.Branch != branch || shell.Operations.IsWriting)
        {
            shell.Operations.ReportError(new OperationError("The checkout changed. Select the latest commit again to undo it.",
                "The checkout changed while the confirmation was open.", "Undo commit"));
            return;
        }
        session = current;
        UndoCommitResult? result = null;
        var done = await shell.Operations.RunAsync($"Undoing {commit.ShortId}…", async operation =>
        {
            operation.EnterFinishing($"Undoing {commit.ShortId} on {branch}…");
            result = await Task.Run(() => session.Git.UndoCommitWithPlacementAsync(session.Location, branch, commit.Id)).ConfigureAwait(true);
        }, OperationOptions.UncancellableWrite).ConfigureAwait(true);
        if (!done || result == null)
        {
            shell.Workspace.Refresh();
            return;
        }
        if (string.IsNullOrWhiteSpace(shell.Composer.Message))
            shell.Composer.Message = result.Message;
        shell.Workspace.SetView(WorkspaceView.Changes);
        shell.Workspace.Refresh();
        shell.Operations.ShowNotice(result.Staged ? "Commit undone · changes staged" : "Commit undone · changes unstaged");
    }

    // ------------------------------------------------------------------ squash

    private static async Task SquashAsync(ShellViewModel shell)
    {
        var history = shell.History;
        if (shell.Workspace.Session is not { } session || history.SquashPlan is not { } plan || !history.Squash.Allowed)
            return;
        var messages = await history.ReadMessagesAsync(plan.OldestFirst).ConfigureAwait(true);
        if (messages == null)
            return;
        if (!ReferenceEquals(shell.Workspace.Session, session) || shell.Workspace.Session.Status.Head != plan.ExpectedHead)
        {
            shell.Operations.ReportError(new OperationError("The checkout changed. Select the commits again to squash them.",
                "HEAD moved while the commit messages were read.", "Squash commits"));
            return;
        }
        var dialog = new SquashDialog(plan, messages);
        if (!await shell.Dialogs.ShowAsync(dialog).ConfigureAwait(true))
            return;

        // Re-validate after the dialog (R32): same checkout, same tip, same selection, still eligible.
        if (shell.Workspace.Session is not { } current || current.Status.Head != plan.ExpectedHead ||
            history.SquashPlan is not { } again || !again.Ids.SequenceEqual(plan.Ids) || shell.Operations.IsWriting)
        {
            shell.Operations.ReportError(new OperationError("The checkout changed. Select the commits again to squash them.",
                "HEAD, the branch or the selection changed while the squash message was edited.", "Squash commits"));
            return;
        }
        var message = dialog.Message.Trim();
        var done = await shell.Operations.RunAsync($"Squashing {plan.OldestFirst.Count} commits…", async operation =>
        {
            var author = ResolveAuthor is { } resolve ? await resolve(current, CancellationToken.None).ConfigureAwait(true) : null;
            operation.EnterFinishing($"Squashing {plan.OldestFirst.Count} commits on {plan.Branch}…");
            await Task.Run(() => current.Git.SquashCommitsAsync(current.Location, plan.Branch, plan.ExpectedHead, plan.Ids, message, author))
                .ConfigureAwait(true);
        }, OperationOptions.UncancellableWrite, $"Squashed {plan.OldestFirst.Count} commits").ConfigureAwait(true);
        // Either way the tip may have moved: re-read the status (History reloads when the tip changed).
        shell.Workspace.Refresh();
        _ = done;
    }

    // ------------------------------------------------------------------ comparison files

    private static ComparisonWorkflow ActiveComparison(ShellViewModel shell) =>
        shell.Workspace.View == WorkspaceView.History ? shell.History.Comparison : shell.Workspace.Changes.Comparison;

    private static DiffRequest? ActiveRequest(ShellViewModel shell) =>
        shell.Workspace.HasSession ? ActiveComparison(shell).Request : null;

    /// <summary>The checkout path of a request's file, if it stays inside the checkout (R32's rule).</summary>
    private static string? FullPath(ShellViewModel shell, DiffRequest request)
    {
        if (shell.Workspace.Session is not { } session)
            return null;
        try
        {
            var root = Path.GetFullPath(session.CheckoutPath);
            var full = Path.GetFullPath(Path.Combine(request.Directory, request.Path));
            var relative = Path.GetRelativePath(root, full);
            return relative == ".." || relative.StartsWith(".." + Path.DirectorySeparatorChar, StringComparison.Ordinal) ||
                   Path.IsPathRooted(relative) ? null : full;
        }
        catch (Exception ex) when (ex is ArgumentException or NotSupportedException or PathTooLongException)
        {
            return null;
        }
    }

    /// <summary>
    /// The visible comparison's file on disk: its path, whether it exists, and the nearest existing folder inside the
    /// checkout. Checked on a worker whenever the request changes (no disk access on the UI thread).
    /// </summary>
    private sealed class FileState
    {
        private int _generation;
        public string? Path { get; private set; }
        public string? Folder { get; private set; }
        public bool Exists { get; private set; }
        public string Reason => Path == null ? "Select a file" : "The file's folder is not in this checkout";
        public string MissingReason => Path == null ? "Select a file" : "The file does not exist in this checkout";

        public void Update(ShellViewModel shell, Action changed)
        {
            var generation = ++_generation;
            var request = ActiveRequest(shell);
            var path = request == null ? null : FullPath(shell, request);
            var root = shell.Workspace.Session?.CheckoutPath;
            Path = path;
            Folder = null;
            Exists = false;
            changed();
            if (path == null || root == null)
                return;
            _ = Task.Run(() =>
            {
                var exists = File.Exists(path);
                var folder = System.IO.Path.GetDirectoryName(path);
                while (folder != null && !Directory.Exists(folder))
                    folder = System.IO.Path.GetDirectoryName(folder);
                if (folder != null && System.IO.Path.GetRelativePath(root, folder).StartsWith("..", StringComparison.Ordinal))
                    folder = null;
                shell.Ui.Post(() =>
                {
                    if (generation != _generation)
                        return;
                    Exists = exists;
                    Folder = folder;
                    changed();
                });
            });
        }
    }

    private static Task OpenInEditorAsync(ShellViewModel shell, string path)
    {
        var editor = shell.Settings.Current.EditorPath;
        return string.IsNullOrWhiteSpace(editor)
            ? shell.Platform.Shell.OpenFileAsync(path)
            : shell.Platform.Shell.OpenWithAsync(editor, path);
    }

    private static void Launch(ShellViewModel shell, Func<Task> launch) => _ = LaunchAsync(shell, launch);

    private static async Task LaunchAsync(ShellViewModel shell, Func<Task> launch)
    {
        try { await launch().ConfigureAwait(true); }
        catch (Exception ex) when (OperationTracker.IsReportable(ex))
        {
            shell.Operations.ReportError(ex, "Open externally");
        }
    }

    /// <summary>
    /// Saves the full patch of the visible comparison (streamed by Git into a temporary file next to the target, then
    /// moved over it) and opens it in the editor chosen in Settings, or the OS default (inconsistency 3).
    /// </summary>
    private static async Task ExportPatchAsync(ShellViewModel shell)
    {
        var comparison = ActiveComparison(shell);
        if (shell.Workspace.Session is not { } session || comparison.Request is not { } request)
            return;
        var name = Path.GetFileName(request.Path);
        var target = await shell.Platform.Files.PickSaveFileAsync("Save patch", $"{name}.patch", session.CheckoutPath,
            [new FileFilter("Patch files", ["*.patch", "*.diff"]), new FileFilter("All files", ["*"])]).ConfigureAwait(true);
        if (target == null)
            return;
        var saved = await shell.Operations.RunAsync($"Saving the patch of {name}…", async operation =>
        {
            var temporary = $"{target}.{Guid.NewGuid():N}.tmp";
            try
            {
                await Task.Run(async () =>
                {
                    await using (var output = new FileStream(temporary, FileMode.CreateNew, FileAccess.Write, FileShare.None, 64 * 1024,
                                     FileOptions.Asynchronous))
                        await session.Git.ExportDiffAsync(request, output, operation.Token).ConfigureAwait(false);
                    File.Move(temporary, target, overwrite: true);
                }, operation.Token).ConfigureAwait(true);
            }
            finally
            {
                try { File.Delete(temporary); }
                catch (IOException) { }
                catch (UnauthorizedAccessException) { }
            }
        }, OperationOptions.Read, $"Saved {Path.GetFileName(target)}").ConfigureAwait(true);
        if (saved)
            await LaunchAsync(shell, () => OpenInEditorAsync(shell, target)).ConfigureAwait(true);
    }
}
