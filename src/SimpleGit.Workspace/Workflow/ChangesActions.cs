using SimpleGit.Core;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Shell;

namespace SimpleGit.Workspace.Workflow;

/// <summary>
/// The Changes writes and their commands: stage and unstage (one file, the selection, a whole section), commit,
/// undo of the latest commit, the section selection commands, the expanded editor and the identity picker. Every
/// write is one exclusive operation that must finish (no Cancel), is followed by a background refresh that never
/// clears an error, and moves the selection to the next sensible file. UI thread.
/// </summary>
public sealed class ChangesActions
{
    private readonly ShellViewModel _shell;
    private readonly ComposerViewModel _composer;
    private readonly ChangesWorkflow _changes;

    internal ChangesActions(ShellViewModel shell, ComposerViewModel composer)
    {
        _shell = shell;
        _composer = composer;
        _changes = shell.Workspace.Changes;
        Attach();
        _changes.SelectionChanged += RefreshSelectionCommands;
        _changes.ListsApplied += RefreshSelectionCommands;
    }

    private WorkspaceController Workspace => _shell.Workspace;
    private OperationTracker Operations => _shell.Operations;
    private CommandRegistry Commands => _shell.Commands;

    // ------------------------------------------------------------------ staging

    /// <summary>Stages <paramref name="items"/> (unstaged rows: modified, untracked, deleted, renamed, conflicted).</summary>
    public Task<bool> StageAsync(IReadOnlyList<FileItem> items) => MoveAsync(ChangeSection.Unstaged, items);

    /// <summary>Unstages <paramref name="items"/> (staged rows; conflicts are never in the staged list).</summary>
    public Task<bool> UnstageAsync(IReadOnlyList<FileItem> items) => MoveAsync(ChangeSection.Staged, items);

    /// <summary>
    /// The changes a stage or unstage passes to Git (unique, conflicts excluded from an unstage, and a submodule whose
    /// only change is inside its own checkout excluded from a stage: Git has nothing to record for it here).
    /// </summary>
    public static IReadOnlyList<Change> ChangesFor(ChangeSection from, IReadOnlyList<FileItem> items) =>
        items.Where(item => item.Change != null && item.Staged == (from == ChangeSection.Staged) && !(from == ChangeSection.Staged && item.IsConflict) &&
                            (from == ChangeSection.Staged || item.CanStage))
            .Select(item => item.Change!).DistinctBy(change => change.Path).ToArray();

    /// <summary>
    /// Why the unstaged <paramref name="items"/> give Git nothing to stage, or null when some can be staged: only
    /// submodules with changes inside them (or nothing at all, <paramref name="empty"/>).
    /// </summary>
    public static string? NothingToStage(IReadOnlyList<FileItem> items, string empty) =>
        items.Count == 0 ? empty
        : items.Any(item => !item.Staged && item.CanStage) ? null
        : items.Count == 1 ? items[0].StageBlockedReason
        : "Nothing to stage: these submodules' changes are inside them. Open a submodule to commit its changes there.";

    private async Task<bool> MoveAsync(ChangeSection from, IReadOnlyList<FileItem> items)
    {
        var changes = ChangesFor(from, items);
        if (changes.Count == 0 || Workspace.Session is not { } session || Operations.IsWriting)
            return false;
        var before = _changes.ListOf(from).ToArray();
        var moved = changes.Select(change => change.Path).ToHashSet(StringComparer.Ordinal);
        var primary = _changes.Selected?.Path;
        var staging = from == ChangeSection.Unstaged;
        var noun = changes.Count == 1 ? Name(changes[0].Path) : $"{changes.Count:N0} files";
        return await WriteAsync(session, staging ? $"Staging {noun}…" : $"Unstaging {noun}…",
            () => staging ? session.Git.StageAsync(session.Location, changes) : session.Git.UnstageAsync(session.Location, changes),
            (unstaged, staged) => ChangeSelection.AfterMove(from, before, moved, primary, unstaged, staged),
            notice: null).ConfigureAwait(true);
    }

    // ------------------------------------------------------------------ commit

    /// <summary>
    /// Commits the staged files with the composer's message and identity. The draft is cleared only if it was not
    /// edited while the commit ran; hook output of a failure is in the error's Details.
    /// </summary>
    public async Task<bool> CommitAsync()
    {
        if (!_composer.CanCommit || Workspace.Session is not { } session || Operations.IsWriting)
            return false;
        var key = session.Location.GitDirectory;
        var submitted = _composer.Message;
        var revision = _composer.DraftRevision;
        var message = submitted.Trim();
        var identity = _composer.Identity.Override;
        string? tip = null;
        // The button reads "Committing…" until the write and its refresh are done.
        _composer.IsCommitting = true;
        bool ok;
        try
        {
            ok = await WriteAsync(session, "Committing…", async () =>
                {
                    // Core's tracked commit: a stopped Git's lock files are reported; no Cancel once it runs.
                    await session.Git.CommitAsync(session.Location, message, identity, null, CancellationToken.None).ConfigureAwait(false);
                    tip = await session.Git.ResolveTipAsync(session.Location).ConfigureAwait(false);
                },
                (unstaged, staged) => _changes.Selection.Section == ChangeSection.Unstaged && !_changes.Selection.IsEmpty
                    ? ChangeSelection.Restore(_changes.Selection, unstaged, staged)
                    : ChangeSelection.Single(unstaged.FirstOrDefault() ?? staged.FirstOrDefault()),
                notice: null).ConfigureAwait(true);
        }
        finally
        {
            _composer.IsCommitting = false;
        }
        if (!ok)
            return false;
        _composer.ClearSubmittedDraft(key, submitted, revision);
        if (tip != null && PathKeys.Same(Workspace.Session?.Location.GitDirectory, key))
            _composer.RecentCommit = tip;
        var summary = message.Split('\n', 2)[0].Trim();
        Operations.ShowNotice(tip is { Length: >= 8 } ? $"Committed {tip[..8]} · {summary}" : $"Committed · {summary}");
        return true;
    }

    // ------------------------------------------------------------------ undo

    /// <summary>
    /// Undoes the latest commit after a confirmation naming it: the working files are kept; with a clean index the
    /// changes go to Unstaged, otherwise the existing staging is kept and the commit's changes join it. The message
    /// returns to the composer (when it is empty).
    /// </summary>
    public async Task<bool> UndoAsync()
    {
        if (!_composer.CanUndo || _composer.PendingCommit is not { } commit || Workspace.Session is not { } session ||
            session.Status.Branch is not { } branch)
            return false;
        var staysStaged = _changes.Staged.Count > 0;
        // The same confirmation as History's "Undo commit", with the exact placement (the composer knows the index).
        var confirmed = await _shell.Dialogs.ShowAsync(new UndoCommitDialog(commit.Commit, branch,
            "The files in this checkout are not changed: " +
            (staysStaged ? "its changes are staged together with the files already staged." : "its changes return to Unstaged."),
            _composer.HasDraft(session.Location.GitDirectory))).ConfigureAwait(true);
        if (!confirmed || !ReferenceEquals(_composer.PendingCommit, commit) || Workspace.Session?.Location.GitDirectory != session.Location.GitDirectory)
            return false;
        return await UndoCommitAsync(session, branch, commit.Commit.Id).ConfigureAwait(true);
    }

    /// <summary>
    /// The undo write itself, shared by the composer's strip and History's "Undo commit" (each confirms first): an
    /// uncancellable write through the tracker, then the lists re-read with the undone changes selected, the message
    /// back in the composer when it is empty, the Changes view, and the notice. UI thread.
    /// </summary>
    public async Task<bool> UndoCommitAsync(WorkspaceSession session, string branch, string commitId)
    {
        UndoCommitResult? result = null;
        var ok = await WriteAsync(session, "Undoing the latest commit…",
            async () => result = await session.Git.UndoCommitWithPlacementAsync(session.Location, branch, commitId).ConfigureAwait(false),
            (unstaged, staged) =>
            {
                var landed = result?.Staged == true ? staged : unstaged;
                return ChangeSelection.Single(landed.FirstOrDefault() ?? unstaged.FirstOrDefault() ?? staged.FirstOrDefault());
            },
            notice: null).ConfigureAwait(true);
        if (!ok || result == null)
            return false;
        _composer.RecentCommit = null;
        _composer.StoreDraft(session.Location.GitDirectory, result.Message.TrimEnd(), onlyIfEmpty: true);
        if (Workspace.View != WorkspaceView.Changes)
            Workspace.SetView(WorkspaceView.Changes);
        Operations.ShowNotice(result.Staged ? "Commit undone · changes staged" : "Commit undone · changes unstaged");
        _composer.RequestMessageFocus();
        return true;
    }

    // ------------------------------------------------------------------ shared write path

    private async Task<bool> WriteAsync(WorkspaceSession session, string text, Func<Task> work,
        Func<IReadOnlyList<FileItem>, IReadOnlyList<FileItem>, ChangeSelection> selectAfter, string? notice)
    {
        var ok = await Operations.RunAsync(text, async operation =>
        {
            // Local writes are atomic: no Cancel once started (the tracker shows the text after 150 ms).
            operation.EnterFinishing();
            await Task.Run(work).ConfigureAwait(false);
        }, OperationOptions.UncancellableWrite, notice).ConfigureAwait(true);
        // Refresh after success and after failure (a failed write may have changed part of the index). In the
        // background, so a failure's error and a success notice stay shown.
        if (Workspace.Session is { } current && PathKeys.Same(current.Location.GitDirectory, session.Location.GitDirectory))
        {
            if (ok)
                _changes.ExpectAfterWrite(selectAfter);
            Workspace.Refresh(background: true);
        }
        return ok;
    }

    private static string Name(string path) => path[(path.LastIndexOf('/') + 1)..];

    // ------------------------------------------------------------------ commands

    private static ChangeSection? SectionOf(object? parameter) => parameter switch
    {
        ChangeSection section => section,
        "staged" or "Staged" => ChangeSection.Staged,
        "unstaged" or "Unstaged" => ChangeSection.Unstaged,
        _ => null
    };

    private void Attach()
    {
        Commands[ChangesCommands.StageFile].SetHandler(parameter => parameter is FileItem { Staged: false, CanStage: true } item ? StageAsync([item]) : Task.CompletedTask,
            parameter => parameter is null or FileItem { Staged: false, CanStage: true },
            parameter => parameter is FileItem { Staged: false, CanStage: false } item ? item.StageBlockedReason : null);
        Commands[ChangesCommands.UnstageFile].SetHandler(parameter => parameter is FileItem { Staged: true } item ? UnstageAsync([item]) : Task.CompletedTask,
            parameter => parameter is null or FileItem { Staged: true });
        Commands[ChangesCommands.StageSelected].SetHandler(_ => StageAsync(_changes.Selection.Items),
            _ => _changes.Selection is { Section: ChangeSection.Unstaged, IsEmpty: false } selection &&
                 NothingToStage(selection.Items, "") == null,
            _ => _changes.Selection is { Section: ChangeSection.Unstaged, IsEmpty: false } selection
                ? NothingToStage(selection.Items, "Select unstaged files") : "Select unstaged files");
        Commands[ChangesCommands.UnstageSelected].SetHandler(_ => UnstageAsync(_changes.Selection.Items),
            _ => _changes.Selection is { Section: ChangeSection.Staged, IsEmpty: false }, _ => "Select staged files");
        Commands[ChangesCommands.StageAll].SetHandler(_ => StageAsync(_changes.Unstaged),
            _ => NothingToStage(_changes.Unstaged, "") == null, _ => NothingToStage(_changes.Unstaged, "Nothing to stage"));
        Commands[ChangesCommands.UnstageAll].SetHandler(_ => UnstageAsync(_changes.Staged), _ => _changes.HasStaged, _ => "Nothing staged");

        Commands[ChangesCommands.SelectAll].SetHandler(parameter => _changes.SelectAll(SectionOf(parameter) ?? _changes.Selection.Section),
            parameter => SectionOf(parameter) is var section && ChangeSelection.CanSelectAll(section ?? _changes.Selection.Section,
                _changes.ListOf(section ?? _changes.Selection.Section), _changes.Selection));
        Commands[ChangesCommands.ClearSelection].SetHandler(parameter => _changes.ClearSelection(SectionOf(parameter) ?? _changes.Selection.Section),
            parameter => ChangeSelection.CanClear(SectionOf(parameter) ?? _changes.Selection.Section, _changes.Selection));
        Commands[ChangesCommands.InvertSelection].SetHandler(parameter => _changes.InvertSelection(SectionOf(parameter) ?? _changes.Selection.Section),
            parameter => _changes.ListOf(SectionOf(parameter) ?? _changes.Selection.Section).Count > 0);

        Commands[ChangesCommands.Commit].SetHandler(_ => CommitAsync(), _ => _composer.CanCommit, _ => _composer.CommitBlockedReason);
        Commands[ChangesCommands.ExpandEditor].SetHandler(_ => ShowEditorAsync());
        Commands[ChangesCommands.ChooseIdentity].SetHandler(_ => _composer.RequestIdentityPicker());
        Commands[ChangesCommands.UndoLastCommit].SetHandler(_ => UndoAsync(), _ => _composer.CanUndo,
            _ => _composer.HasPendingCommit ? "Wait for the running Git operation to finish" : "No local commit to undo");
        RefreshSelectionCommands();
    }

    private async Task ShowEditorAsync()
    {
        if (Workspace.Session is null)
            return;
        var editor = new CommitEditorDialog(_composer);
        if (await _shell.Dialogs.ShowAsync(editor).ConfigureAwait(true))
            await CommitAsync().ConfigureAwait(true);
        else
            _composer.RequestMessageFocus();
    }

    private void RefreshSelectionCommands()
    {
        var selection = _changes.Selection;
        var stage = Commands[ChangesCommands.StageSelected];
        var unstage = Commands[ChangesCommands.UnstageSelected];
        var inUnstaged = selection.Section == ChangeSection.Unstaged ? ChangesFor(ChangeSection.Unstaged, selection.Items).Count : 0;
        var inStaged = selection.Section == ChangeSection.Staged ? ChangesFor(ChangeSection.Staged, selection.Items).Count : 0;
        stage.Label = ChangeSelection.CountLabel("Stage", inUnstaged);
        unstage.Label = ChangeSelection.CountLabel("Unstage", inStaged);
        // The shared context menu shows the action of the list the selection is in.
        stage.IsVisible = selection.IsEmpty || selection.Section == ChangeSection.Unstaged;
        unstage.IsVisible = selection.IsEmpty || selection.Section == ChangeSection.Staged;
        foreach (var id in new[]
                 {
                     ChangesCommands.StageSelected, ChangesCommands.UnstageSelected, ChangesCommands.StageAll, ChangesCommands.UnstageAll,
                     ChangesCommands.SelectAll, ChangesCommands.ClearSelection, ChangesCommands.InvertSelection, ChangesCommands.StageFile,
                     ChangesCommands.UnstageFile
                 })
            Commands[id].Refresh();
    }
}
