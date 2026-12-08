using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Workspace.Tests;

/// <summary>
/// The Changes feature against real Git on disposable repositories under %TEMP% (isolated global configuration),
/// each outcome compared with the Git CLI.
/// </summary>
[Collection("real git")]
public sealed class ChangesGitTests : IAsyncLifetime
{
    private readonly string _root = TestGit.NewRoot();
    private string Settings => Path.Combine(_root, "settings", "desktop-settings.json");

    public ValueTask InitializeAsync() => ValueTask.CompletedTask;

    public ValueTask DisposeAsync()
    {
        TestGit.Delete(_root);
        return ValueTask.CompletedTask;
    }

    [Fact]
    public async Task Staging_in_one_linked_worktree_leaves_the_other_untouched()
    {
        var main = TestGit.NewRepository(_root, "main", ("a.txt", "one\n"), ("b.txt", "two\n"));
        var linked = Path.Combine(_root, "linked");
        TestGit.Run(main, "worktree", "add", "-q", "-b", "feature", linked);
        TestGit.Write(main, "a.txt", "one changed in main\n");
        TestGit.Write(linked, "a.txt", "one changed in linked\n");
        TestGit.Write(linked, "b.txt", "two changed in linked\n");
        TestGit.Run(linked, "add", "b.txt");

        await using var app = await ChangesHarness.OpenAsync(main, Settings);
        Assert.True(await app.DoAsync(() => app.Composer.Actions.StageAsync([app.Unstaged("a.txt")])));
        await app.WhenIdleAsync();

        Assert.Equal([("M ", "a.txt")], TestGit.Status(main));
        Assert.Equal([(" M", "a.txt"), ("M ", "b.txt")], TestGit.Status(linked).OrderBy(entry => entry.Path));
        Assert.Equal(["a.txt"], await app.Get(() => app.Changes.Staged.Select(item => item.Path).ToArray()));

        // Open the linked worktree and unstage there: main keeps its staging.
        await app.Do(() => app.Shell.Workspace.Open(linked));
        await app.WaitAsync(() => app.Shell.Workspace.Session?.CheckoutPath == linked && !app.Shell.Workspace.IsOpening);
        await app.WhenIdleAsync();
        Assert.True(await app.DoAsync(() => app.Composer.Actions.UnstageAsync(app.Changes.Staged)));
        await app.WhenIdleAsync();
        Assert.Equal([(" M", "a.txt"), (" M", "b.txt")], TestGit.Status(linked).OrderBy(entry => entry.Path));
        Assert.Equal([("M ", "a.txt")], TestGit.Status(main));
    }

    [Fact]
    public async Task Renames_stage_and_unstage_as_one_change()
    {
        var repo = TestGit.NewRepository(_root, "renames", ("old name.txt", "content that stays the same\nline two\nline three\n"));
        TestGit.Run(repo, "mv", "old name.txt", "new name.txt");
        await using var app = await ChangesHarness.OpenAsync(repo, Settings);
        var renamed = await app.Get(() => app.Staged("new name.txt"));
        Assert.Equal("old name.txt", renamed.OldPath);
        Assert.True(renamed.IsRenamed);

        Assert.True(await app.DoAsync(() => app.Composer.Actions.UnstageAsync([renamed])));
        await app.WhenIdleAsync();
        Assert.Equal([(" D", "old name.txt"), ("??", "new name.txt")], TestGit.Status(repo).OrderBy(entry => entry.Code).ToArray());

        // Stage the deletion and the new file together: Git records the rename again.
        Assert.True(await app.DoAsync(() => app.Composer.Actions.StageAsync(app.Changes.Unstaged)));
        await app.WhenIdleAsync();
        Assert.Equal([("R ", "new name.txt")], TestGit.Status(repo));
        Assert.Equal(1, await app.Get(() => app.Changes.Selection.Count));
        Assert.Equal(ChangeSection.Staged, await app.Get(() => app.Changes.Selection.Section));
    }

    [Fact]
    public async Task Paths_with_spaces_Unicode_and_glob_characters_stage_literally()
    {
        var repo = TestGit.NewRepository(_root, "paths", ("seed.txt", "seed\n"));
        TestGit.Write(repo, "dir with spaces/file name.txt", "spaces\n");
        TestGit.Write(repo, "unicode/zażółć gęślą.txt", "unicode\n");
        TestGit.Write(repo, "x[ab].txt", "brackets\n");
        TestGit.Write(repo, "xa.txt", "must stay unstaged\n");
        await using var app = await ChangesHarness.OpenAsync(repo, Settings);
        var targets = await app.Get(() => new[] { app.Unstaged("dir with spaces/file name.txt"), app.Unstaged("unicode/zażółć gęślą.txt"), app.Unstaged("x[ab].txt") });
        Assert.True(await app.DoAsync(() => app.Composer.Actions.StageAsync(targets)));
        await app.WhenIdleAsync();
        var status = TestGit.Status(repo).ToDictionary(entry => entry.Path, entry => entry.Code);
        Assert.Equal("A ", status["dir with spaces/file name.txt"]);
        Assert.Equal("A ", status["unicode/zażółć gęślą.txt"]);
        Assert.Equal("A ", status["x[ab].txt"]);
        Assert.Equal("??", status["xa.txt"]);
    }

    [Fact]
    public async Task Deletions_CRLF_LF_and_binary_files_stage_byte_for_byte()
    {
        var repo = TestGit.NewRepository(_root, "content", ("crlf.txt", "one\r\ntwo\r\n"), ("lf.txt", "one\ntwo\n"), ("gone.txt", "bye\n"));
        await File.WriteAllBytesAsync(Path.Combine(repo, "logo.bin"), Enumerable.Range(0, 256).Select(value => (byte)value).ToArray(),
            TestContext.Current.CancellationToken);
        TestGit.Run(repo, "add", "logo.bin");
        TestGit.Run(repo, "commit", "-q", "-m", "binary");
        TestGit.Write(repo, "crlf.txt", "one\r\ntwo changed\r\n");
        TestGit.Write(repo, "lf.txt", "one\ntwo changed\n");
        File.Delete(Path.Combine(repo, "gone.txt"));
        await File.WriteAllBytesAsync(Path.Combine(repo, "logo.bin"), Enumerable.Range(0, 256).Select(value => (byte)(255 - value)).ToArray(),
            TestContext.Current.CancellationToken);
        await using var app = await ChangesHarness.OpenAsync(repo, Settings);
        Assert.True(await app.Get(() => app.Unstaged("gone.txt").IsDeleted));
        Assert.True(await app.DoAsync(() => app.Composer.Actions.StageAsync(app.Changes.Unstaged)));
        await app.WhenIdleAsync();
        Assert.Equal([("D ", "gone.txt"), ("M ", "crlf.txt"), ("M ", "lf.txt"), ("M ", "logo.bin")], TestGit.Status(repo).OrderBy(entry => entry.Code).ThenBy(entry => entry.Path));
        Assert.Equal("one\r\ntwo changed\r\n", TestGit.Run(repo, "show", ":crlf.txt"));
        Assert.Equal("one\ntwo changed\n", TestGit.Run(repo, "show", ":lf.txt"));
        Assert.Equal(TestGit.Run(repo, "hash-object", "logo.bin").Trim(), TestGit.Run(repo, "rev-parse", ":logo.bin").Trim());
    }

    [Fact]
    public async Task Conflicts_are_marked_block_the_commit_and_stage_as_resolved()
    {
        var repo = TestGit.NewRepository(_root, "conflict", ("shared.txt", "base\n"));
        TestGit.Run(repo, "checkout", "-q", "-b", "other");
        TestGit.Write(repo, "shared.txt", "other\n");
        TestGit.Run(repo, "commit", "-q", "-am", "other");
        TestGit.Run(repo, "checkout", "-q", "main");
        TestGit.Write(repo, "shared.txt", "main\n");
        TestGit.Run(repo, "commit", "-q", "-am", "main");
        try { TestGit.Run(repo, "merge", "other"); } catch (InvalidOperationException) { }
        await using var app = await ChangesHarness.OpenAsync(repo, Settings);
        var conflict = await app.Get(() => app.Unstaged("shared.txt"));
        Assert.True(conflict.IsConflict);
        Assert.Equal("!", conflict.Letter);
        Assert.Empty(await app.Get(() => app.Changes.Staged.ToArray()));
        await app.Do(() => app.Composer.Message = "Merge other");
        Assert.Equal("Resolve the conflicts before committing", await app.Get(() => app.Composer.CommitBlockedReason));
        // The status row says what is in progress, as R32 did (PARITY §5).
        await app.WaitAsync(() => app.Shell.Status.IdleText == "Merge in progress. Continue in Terminal.");

        TestGit.Write(repo, "shared.txt", "resolved\n");
        Assert.True(await app.DoAsync(() => app.Composer.Actions.StageAsync([conflict])));
        await app.WhenIdleAsync();
        Assert.Equal([("M ", "shared.txt")], TestGit.Status(repo));
        Assert.Null(await app.Get(() => app.Composer.CommitBlockedReason));
    }

    [Fact]
    public async Task The_first_commit_of_an_empty_repository_and_its_undo()
    {
        var repo = TestGit.NewRepository(_root, "empty");
        TestGit.Write(repo, "first.txt", "first\n");
        await using var app = await ChangesHarness.OpenAsync(repo, Settings);
        Assert.True(await app.DoAsync(() => app.Composer.Actions.StageAsync(app.Changes.Unstaged)));
        await app.WhenIdleAsync();
        await app.Do(() => app.Composer.Message = "  First commit\n\nBody  ");
        Assert.True(await app.Get(() => app.Shell.Commands[ChangesCommands.Commit].IsEnabled));
        Assert.True(await app.DoAsync(() => app.Composer.Actions.CommitAsync()));
        await app.WhenIdleAsync();
        Assert.Equal("First commit\n\nBody", TestGit.Run(repo, "log", "-1", "--format=%B").Trim());
        Assert.Equal("Test Author <test@example.invalid>", TestGit.Run(repo, "log", "-1", "--format=%an <%ae>").Trim());
        Assert.Equal("", await app.Get(() => app.Composer.Message));
        await app.WaitAsync(() => app.Composer.PendingCommit?.Subject == "First commit");
        Assert.Contains("Not published", await app.Get(() => app.Composer.PendingCaption));

        // Undo the root commit: the branch is unborn again, the file is untracked, the message is back.
        Assert.True(await UndoAsync(app));
        Assert.Equal([("??", "first.txt")], TestGit.Status(repo));
        Assert.Equal("First commit\n\nBody", await app.Get(() => app.Composer.Message));
        Assert.Null(await app.Get(() => app.Composer.PendingCommit));
    }

    [Fact]
    public async Task Undo_with_a_clean_index_returns_the_changes_to_Unstaged()
    {
        var repo = TestGit.NewRepository(_root, "undo-clean", ("a.txt", "a\n"), ("b.txt", "b\n"));
        TestGit.Write(repo, "a.txt", "a changed\n");
        TestGit.Run(repo, "commit", "-q", "-am", "Change a");
        await using var app = await ChangesHarness.OpenAsync(repo, Settings);
        await app.WaitAsync(() => app.Composer.PendingCommit?.Subject == "Change a");
        Assert.Contains("return to Unstaged", await app.Get(() => app.Composer.UndoTooltip));
        Assert.True(await UndoAsync(app));
        Assert.Equal([(" M", "a.txt")], TestGit.Status(repo));
        Assert.Equal("a changed\n", await File.ReadAllTextAsync(Path.Combine(repo, "a.txt"), TestContext.Current.CancellationToken));
        Assert.Equal("Change a", await app.Get(() => app.Composer.Message));
        Assert.Equal("a.txt", await app.Get(() => app.Changes.Selected?.Path));
        Assert.Equal("Commit undone · changes unstaged", await app.Get(() => app.Shell.Operations.Notice));
    }

    [Fact]
    public async Task Undo_with_staged_changes_keeps_the_staging_and_adds_the_commit()
    {
        var repo = TestGit.NewRepository(_root, "undo-staged", ("a.txt", "a\n"), ("b.txt", "b\n"));
        TestGit.Write(repo, "a.txt", "a changed\n");
        TestGit.Run(repo, "commit", "-q", "-am", "Change a");
        TestGit.Write(repo, "b.txt", "b staged\n");
        TestGit.Run(repo, "add", "b.txt");
        await using var app = await ChangesHarness.OpenAsync(repo, Settings);
        await app.WaitAsync(() => app.Composer.PendingCommit?.Subject == "Change a");
        await app.Do(() => app.Composer.Message = "Existing draft");
        Assert.Contains("staged together with the files already staged", await app.Get(() => app.Composer.UndoTooltip));
        Assert.True(await UndoAsync(app));
        Assert.Equal([("M ", "a.txt"), ("M ", "b.txt")], TestGit.Status(repo).OrderBy(entry => entry.Path));
        // The composer had a draft: it is kept (the undone message is not lost: it is in the reflog and the notice).
        Assert.Equal("Existing draft", await app.Get(() => app.Composer.Message));
        Assert.Equal(ChangeSection.Staged, await app.Get(() => app.Changes.Selection.Section));
        Assert.Equal("Commit undone · changes staged", await app.Get(() => app.Shell.Operations.Notice));
    }

    [Fact]
    public async Task A_detached_HEAD_commits_but_offers_no_strip_or_undo()
    {
        var repo = TestGit.NewRepository(_root, "detached", ("a.txt", "a\n"));
        TestGit.Run(repo, "checkout", "-q", "--detach");
        TestGit.Write(repo, "a.txt", "a detached\n");
        TestGit.Run(repo, "add", "a.txt");
        await using var app = await ChangesHarness.OpenAsync(repo, Settings);
        await app.Do(() => app.Composer.Message = "Detached commit");
        Assert.True(await app.DoAsync(() => app.Composer.Actions.CommitAsync()));
        await app.WhenIdleAsync();
        Assert.Equal("Detached commit", TestGit.Run(repo, "log", "-1", "--format=%s").Trim());
        Assert.Null(await app.Get(() => app.Composer.PendingCommit));
        Assert.False(await app.Get(() => app.Composer.CanUndo));
    }

    [Fact]
    public async Task A_failing_hook_keeps_the_draft_and_its_output_is_in_the_details()
    {
        var repo = TestGit.NewRepository(_root, "hook", ("a.txt", "a\n"));
        TestGit.Write(repo, ".git/hooks/pre-commit", "#!/bin/sh\necho 'lint: trailing whitespace in a.txt' >&2\nexit 1\n");
        if (!OperatingSystem.IsWindows()) // Git runs only executable hooks there.
            File.SetUnixFileMode(Path.Combine(repo, ".git", "hooks", "pre-commit"),
                UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
        TestGit.Write(repo, "a.txt", "a changed\n");
        TestGit.Run(repo, "add", "a.txt");
        await using var app = await ChangesHarness.OpenAsync(repo, Settings);
        await app.Do(() => app.Composer.Message = "Rejected by the hook");
        Assert.False(await app.DoAsync(() => app.Composer.Actions.CommitAsync()));
        await app.WhenIdleAsync();
        var error = await app.Get(() => app.Shell.Operations.Error);
        Assert.NotNull(error);
        Assert.Contains("lint: trailing whitespace in a.txt", error.Details);
        Assert.Equal("Rejected by the hook", await app.Get(() => app.Composer.Message));
        Assert.Equal([("M ", "a.txt")], TestGit.Status(repo));
    }

    [Fact]
    public async Task An_explicit_identity_is_the_commit_author()
    {
        var repo = TestGit.NewRepository(_root, "identity", ("a.txt", "a\n"));
        TestGit.Write(repo, "a.txt", "a changed\n");
        TestGit.Run(repo, "add", "a.txt");
        await using var app = await ChangesHarness.OpenAsync(repo, Settings, settings =>
            settings.AuthorProfiles = [new Core.GitIdentity("Robin Example", "robin@example.invalid")]);
        var robin = await app.Get(() => app.Composer.IdentityOptions.First(option => option.Label == "Robin Example").Choice!);
        await app.Do(() => app.Composer.Choose(robin));
        await app.Do(() => app.Composer.Message = "Authored by Robin");
        Assert.True(await app.DoAsync(() => app.Composer.Actions.CommitAsync()));
        Assert.Equal("Robin Example <robin@example.invalid>", TestGit.Run(repo, "log", "-1", "--format=%an <%ae>").Trim());
    }

    [Fact]
    public async Task Drafts_are_kept_per_checkout_across_switches_and_restarts_until_committed()
    {
        var main = TestGit.NewRepository(_root, "drafts", ("a.txt", "a\n"));
        var linked = Path.Combine(_root, "drafts-linked");
        TestGit.Run(main, "worktree", "add", "-q", "-b", "feature", linked);
        TestGit.Write(main, "a.txt", "a changed\n");
        TestGit.Run(main, "add", "a.txt");
        await using (var app = await ChangesHarness.OpenAsync(main, Settings))
        {
            await app.Do(() => app.Composer.Message = "Main draft");
            await app.Do(() => app.Shell.Workspace.Open(linked));
            await app.WaitAsync(() => app.Shell.Workspace.Session?.CheckoutPath == linked && !app.Shell.Workspace.IsOpening);
            Assert.Equal("", await app.Get(() => app.Composer.Message));
            await app.Do(() => app.Composer.Message = "Linked draft");
            await app.Do(() => app.Shell.Workspace.Open(main));
            await app.WaitAsync(() => app.Shell.Workspace.Session?.CheckoutPath == main && !app.Shell.Workspace.IsOpening);
            Assert.Equal("Main draft", await app.Get(() => app.Composer.Message));
        }

        // A restart (new shell, same settings location) restores the draft of the checkout it opens.
        await using (var restarted = await ChangesHarness.OpenAsync(main, Settings))
        {
            await restarted.WaitAsync(() => restarted.Composer.Message == "Main draft", 5_000);
            await restarted.WhenIdleAsync();
            Assert.True(await restarted.DoAsync(() => restarted.Composer.Actions.CommitAsync()));
            Assert.Equal("", await restarted.Get(() => restarted.Composer.Message));
        }
        await using (var again = await ChangesHarness.OpenAsync(main, Settings))
        {
            await Task.Delay(300, TestContext.Current.CancellationToken);
            Assert.Equal("", await again.Get(() => again.Composer.Message));
            await again.Do(() => again.Shell.Workspace.Open(linked));
            await again.WaitAsync(() => again.Shell.Workspace.Session?.CheckoutPath == linked && !again.Shell.Workspace.IsOpening);
            Assert.Equal("Linked draft", await again.Get(() => again.Composer.Message));
        }
    }

    [Fact]
    public async Task An_edit_during_the_commit_keeps_the_new_draft()
    {
        var repo = TestGit.NewRepository(_root, "draft-race", ("a.txt", "a\n"));
        TestGit.Write(repo, "a.txt", "a changed\n");
        TestGit.Run(repo, "add", "a.txt");
        await using var app = await ChangesHarness.OpenAsync(repo, Settings);
        await app.Do(() => app.Composer.Message = "Submitted");
        var commit = await app.Get(() => app.Composer.Actions.CommitAsync());
        await app.Do(() => app.Composer.Message = "Typed while committing");
        Assert.True(await commit);
        Assert.Equal("Submitted", TestGit.Run(repo, "log", "-1", "--format=%s").Trim());
        Assert.Equal("Typed while committing", await app.Get(() => app.Composer.Message));
    }

    [Fact]
    public async Task Refresh_with_nothing_changed_keeps_lists_selection_and_comparison()
    {
        var repo = TestGit.NewRepository(_root, "refresh", ("a.txt", "a\n"), ("b.txt", "b\n"));
        TestGit.Write(repo, "a.txt", "a changed\n");
        TestGit.Write(repo, "b.txt", "b changed\n");
        await using var app = await ChangesHarness.OpenAsync(repo, Settings);
        await app.WaitAsync(() => app.Changes.Comparison.Document is { IsComplete: true });
        await app.Do(() => app.Changes.SetSelection(new ChangeSelection(ChangeSection.Unstaged, [app.Unstaged("a.txt"), app.Unstaged("b.txt")], app.Unstaged("b.txt"))));
        await app.WaitAsync(() => app.Changes.Comparison.Document is { IsComplete: true } document && document.Request.Path == "b.txt");
        var before = await app.Get(() => (app.Changes.Unstaged, app.Changes.Selection, app.Changes.Comparison.Document));
        var loadingSeen = false;
        await app.Do(() => app.Changes.Comparison.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(ComparisonWorkflow.IsLoading) && app.Changes.Comparison.IsLoading)
                loadingSeen = true;
        });
        await app.RefreshAsync();
        var after = await app.Get(() => (app.Changes.Unstaged, app.Changes.Selection, app.Changes.Comparison.Document));
        Assert.Same(before.Item1, after.Item1);
        Assert.Same(before.Item2, after.Item2);
        Assert.Same(before.Item3, after.Item3);
        Assert.False(loadingSeen);

        // A selection the user cleared stays cleared.
        await app.Do(() => app.Changes.ClearSelection(ChangeSection.Unstaged));
        await app.RefreshAsync();
        Assert.True(await app.Get(() => app.Changes.Selection.IsEmpty));
    }

    [Fact]
    public async Task A_selection_made_while_Git_reads_after_a_write_is_respected()
    {
        var repo = TestGit.NewRepository(_root, "respect", ("a.txt", "a\n"), ("b.txt", "b\n"), ("c.txt", "c\n"));
        TestGit.Write(repo, "a.txt", "a changed\n");
        TestGit.Write(repo, "b.txt", "b changed\n");
        TestGit.Write(repo, "c.txt", "c changed\n");
        await using var app = await ChangesHarness.OpenAsync(repo, Settings);
        await app.DoAsync(async () =>
        {
            await app.Composer.Actions.StageAsync([app.Unstaged("a.txt")]);
            // The refresh that follows the write is still reading: the user picks c.txt.
            app.Changes.Select(app.Unstaged("c.txt"));
            return true;
        });
        await app.WhenIdleAsync();
        Assert.Equal("c.txt", await app.Get(() => app.Changes.Selected?.Path));
        Assert.Equal("c.txt", await app.Get(() => app.Changes.Comparison.Request?.Path));

        // Without the user's choice the selection moves to the file that took a.txt's place.
        await app.DoAsync(() => app.Composer.Actions.StageAsync([app.Unstaged("c.txt")]));
        await app.WhenIdleAsync();
        Assert.Equal("b.txt", await app.Get(() => app.Changes.Selected?.Path));
    }

    [Fact]
    public async Task The_unpushed_strip_leaves_once_the_commit_is_on_the_upstream()
    {
        // A clone of a bare origin with one pushed commit (QA Linux D1).
        var seed = TestGit.NewRepository(_root, "seed", ("a.txt", "a\n"));
        var origin = Path.Combine(_root, "origin.git");
        TestGit.Run(_root, "clone", "-q", "--bare", seed, origin);
        var work = Path.Combine(_root, "work");
        TestGit.Run(_root, "clone", "-q", origin, work);
        TestGit.Write(work, "a.txt", "a changed\n");
        await using var app = await ChangesHarness.OpenAsync(work, Settings);
        Assert.True(await app.DoAsync(() => app.Composer.Actions.StageAsync(app.Changes.Unstaged)));
        await app.WhenIdleAsync();
        await app.Do(() => app.Composer.Message = "Change a");
        Assert.True(await app.DoAsync(() => app.Composer.Actions.CommitAsync()));
        await app.WhenIdleAsync();
        await app.WaitAsync(() => app.Composer.PendingCommit?.Subject == "Change a");
        Assert.StartsWith("Not pushed", await app.Get(() => app.Composer.PendingCaption), StringComparison.Ordinal);

        // Pushed elsewhere (the CLI), then F5: the commit is on the upstream, so the strip leaves.
        TestGit.Run(work, "push", "-q", "origin", "HEAD");
        Assert.Equal("", TestGit.Run(work, "rev-list", "@{upstream}..HEAD").Trim());
        await app.RefreshAsync();
        await app.WaitAsync(() => app.Composer.PendingCommit == null);
        Assert.False(await app.Get(() => app.Composer.HasPendingCommit));
        Assert.Equal("", await app.Get(() => app.Composer.PendingCaption));
    }

    [Fact]
    public async Task The_undo_dialog_says_whether_the_message_comes_back_or_the_draft_stays()
    {
        var repo = TestGit.NewRepository(_root, "undo-draft", ("a.txt", "a\n"));
        TestGit.Write(repo, "a.txt", "a changed\n");
        TestGit.Run(repo, "commit", "-q", "-am", "Change a");
        await using var app = await ChangesHarness.OpenAsync(repo, Settings);
        await app.WaitAsync(() => app.Composer.PendingCommit?.Subject == "Change a");

        // An empty box: the message goes back to it.
        string? explanation = null;
        Assert.True(await UndoAsync(app, dialog => explanation = dialog.Explanation));
        Assert.EndsWith("The message goes back to the commit message box.", explanation, StringComparison.Ordinal);
        Assert.Equal("Change a", await app.Get(() => app.Composer.Message));

        // A draft in the box: it stays, and the dialog says the undone message is not restored (PARITY §6).
        await app.Do(() => app.Composer.Message = "");
        TestGit.Run(repo, "commit", "-q", "-am", "Change a again");
        await app.Do(() => app.Shell.Workspace.Refresh());
        await app.WaitAsync(() => app.Composer.PendingCommit?.Subject == "Change a again");
        await app.Do(() => app.Composer.Message = "Work in progress");
        Assert.True(await UndoAsync(app, dialog => explanation = dialog.Explanation));
        Assert.EndsWith("The draft in the commit message box stays; the undone commit's message is not restored.", explanation,
            StringComparison.Ordinal);
        Assert.DoesNotContain("goes back", explanation, StringComparison.Ordinal);
        Assert.Equal("Work in progress", await app.Get(() => app.Composer.Message));
    }

    private static async Task<bool> UndoAsync(ChangesHarness app, Action<UndoCommitDialog>? inspect = null)
    {
        var undo = await app.Get(() => app.Composer.Actions.UndoAsync());
        // The integration shares History's undo confirmation (same rules: destructive, Cancel default, the commit named).
        await app.WaitAsync(() => app.Shell.Dialogs.Current is UndoCommitDialog);
        var dialog = await app.Get(() => (UndoCommitDialog)app.Shell.Dialogs.Current!);
        inspect?.Invoke(dialog);
        Assert.True(dialog.IsDestructive);
        Assert.Equal(DialogDefault.Cancel, dialog.Default);
        await app.Do(dialog.Accept);
        var result = await undo;
        await app.WhenIdleAsync();
        return result;
    }
}

[CollectionDefinition("real git", DisableParallelization = true)]
public sealed class RealGitCollection;
