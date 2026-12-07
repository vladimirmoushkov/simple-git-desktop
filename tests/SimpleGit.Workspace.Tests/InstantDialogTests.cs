using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Header;
using SimpleGit.Workspace.Selectors;
using SimpleGit.Workspace.Settings;

namespace SimpleGit.Workspace.Tests;

/// <summary>
/// Every command that opens a dialog shows it in the same frame, never after a Git read: the dialog is current as soon
/// as the command returns, before the UI thread has run anything else, so no read can have completed. The data it
/// needs loads behind it, and validation and safety checks follow when it arrives. Real Git on disposable repositories.
/// </summary>
[Collection("HeaderGit")]
public sealed class InstantDialogTests
{
    private static string Cli(string directory, params string[] args) => GitSandbox.Run(directory, args);

    /// <summary>The dialog the command showed before returning (nothing has been pumped, so no read has finished).</summary>
    private static T ShownAtOnce<T>(HeaderHarness harness, Task run) where T : DialogViewModel
    {
        var dialog = Assert.IsType<T>(harness.Shell.Dialogs.Current);
        Assert.False(run.IsCompleted);
        return dialog;
    }

    [Fact]
    public void New_branch_opens_before_the_branches_are_read_and_validation_follows_the_fresh_list()
    {
        var main = GitSandbox.Init("instant-branch");
        using var harness = new HeaderHarness();
        harness.Open(main);
        // A branch made outside the app after the cached list was read.
        Cli(main, "branch", "made-outside");

        var run = harness.Execute(RepositoryCommands.NewBranch);
        var dialog = ShownAtOnce<NewBranchDialog>(harness, run);
        Assert.True(dialog.IsLoading);
        Assert.Null(dialog.LoadingText);

        // While the read runs, validation uses the cached names: "main" is taken, "made-outside" is not known yet.
        dialog.Name.Text = "main";
        Assert.False(dialog.CanAccept);
        dialog.Name.Text = "made-outside";
        Assert.True(dialog.CanAccept);

        // The fresh list arrives behind the dialog and the field is checked again.
        Assert.True(harness.Ui.RunUntil(() => !dialog.IsLoading, 15_000));
        Assert.False(dialog.CanAccept);
        Assert.Equal("A branch named made-outside already exists.", dialog.Name.ShownError);
        Assert.Null(dialog.LoadingText);

        dialog.Name.Text = "topic";
        harness.Accept(dialog);
        harness.Finish(run);
        Assert.Equal("topic", Cli(main, "branch", "--show-current"));
    }

    [Fact]
    public void Confirming_a_new_branch_before_the_read_ends_goes_ahead_and_Git_rejects_a_real_conflict()
    {
        var main = GitSandbox.Init("instant-early");
        using var harness = new HeaderHarness();
        harness.Open(main);
        Cli(main, "branch", "made-outside");

        var run = harness.Execute(RepositoryCommands.NewBranch);
        var dialog = ShownAtOnce<NewBranchDialog>(harness, run);
        dialog.Name.Text = "made-outside";
        // Accepted at once: the dialog does not wait for the read.
        dialog.Accept();
        Assert.True(dialog.IsClosed);
        harness.Finish(run);
        Assert.Equal("main", Cli(main, "branch", "--show-current"));
        Assert.Contains("already exists", harness.Shell.Operations.Error?.Details ?? "", StringComparison.Ordinal);
    }

    [Fact]
    public void New_worktree_opens_at_once_and_branches_and_remote_start_points_arrive_behind_it()
    {
        var (_, clone) = GitSandbox.Published("instant-wt");
        using var harness = new HeaderHarness();
        harness.Open(clone);
        Cli(clone, "branch", "made-outside");

        var run = harness.Execute(RepositoryCommands.NewWorktree);
        var dialog = ShownAtOnce<NewWorktreeDialog>(harness, run);
        Assert.True(dialog.IsLoading);
        dialog.Branch.Text = "made-outside";
        Assert.Null(dialog.Existing);
        Assert.Equal("Create worktree", dialog.PrimaryText);

        Assert.True(harness.Ui.RunUntil(() => !dialog.IsLoading, 15_000));
        Assert.Equal("made-outside", dialog.Existing?.Name);
        Assert.False(dialog.StartPoint.IsEnabled);
        Assert.Contains("origin/main", dialog.StartPoint.Items.Cast<string>());
        Assert.Equal("main", dialog.StartPoint.Selected);

        dialog.Cancel();
        harness.Finish(run);
    }

    [Fact]
    public void Delete_worktree_confirms_at_once_and_its_check_refuses_a_dirty_worktree_inside_the_dialog()
    {
        var main = GitSandbox.Init("instant-dirty");
        var linked = Path.Combine(Path.GetDirectoryName(main)!, "instant-dirty-linked");
        Cli(main, "worktree", "add", "--quiet", "-b", "side", linked);
        File.WriteAllText(Path.Combine(linked, "notes.txt"), "work in progress");
        using var harness = new HeaderHarness();
        harness.Open(main);
        var row = harness.Rows(harness.Title.Worktrees).Single(item => PathKeys.Same(item.Tree.Path, linked));

        var run = harness.Execute(RepositoryCommands.DeleteWorktree, row);
        var dialog = ShownAtOnce<DeleteWorktreeDialog>(harness, run);
        Assert.True(dialog.IsLoading);
        Assert.False(dialog.IsChecked);
        Assert.Equal(Path.GetFullPath(linked), dialog.Target);
        Assert.Equal(DialogDefault.Cancel, dialog.Default);

        Assert.True(harness.Ui.RunUntil(() => dialog.IsChecked, 15_000));
        Assert.Equal("instant-dirty-linked has uncommitted changes. Git deletes only clean worktrees: commit, stash or discard " +
                     "the 1 changed file first.", dialog.Error);
        Assert.False(dialog.CanAccept);
        dialog.Accept();
        Assert.False(dialog.IsClosed);
        dialog.Cancel();
        harness.Finish(run);
        Assert.True(Directory.Exists(linked));
    }

    [Fact]
    public void Confirming_a_delete_before_its_check_ends_waits_for_the_check()
    {
        var main = GitSandbox.Init("instant-clean");
        var parent = Path.GetDirectoryName(main)!;
        var clean = Path.Combine(parent, "instant-clean-a");
        var dirty = Path.Combine(parent, "instant-clean-b");
        Cli(main, "worktree", "add", "--quiet", "-b", "a", clean);
        Cli(main, "worktree", "add", "--quiet", "-b", "b", dirty);
        File.WriteAllText(Path.Combine(dirty, "notes.txt"), "x");
        using var harness = new HeaderHarness();
        harness.Open(main);
        WorktreeItem Row(string path) => harness.Rows(harness.Title.Worktrees).Single(item => PathKeys.Same(item.Tree.Path, path));

        // A dirty worktree confirmed at once: the accept waits for the check, which refuses; nothing is deleted.
        var run = harness.Execute(RepositoryCommands.DeleteWorktree, Row(dirty));
        var refused = ShownAtOnce<DeleteWorktreeDialog>(harness, run);
        refused.Accept();
        Assert.True(refused.IsBusy);
        Assert.Equal("Checking instant-clean-b…", refused.BusyText);
        Assert.True(harness.Ui.RunUntil(() => refused.IsChecked && !refused.IsBusy, 15_000));
        Assert.False(refused.IsClosed);
        Assert.Contains("uncommitted changes", refused.Error, StringComparison.Ordinal);
        refused.Cancel();
        harness.Finish(run);
        Assert.True(Directory.Exists(dirty));

        // A clean one confirmed at once is deleted once the check passes.
        run = harness.Execute(RepositoryCommands.DeleteWorktree, Row(clean));
        var dialog = ShownAtOnce<DeleteWorktreeDialog>(harness, run);
        dialog.Accept();
        Assert.True(dialog.IsBusy);
        harness.Finish(run);
        Assert.True(dialog.IsClosed);
        Assert.False(Directory.Exists(clean));
        Assert.Equal("Deleted worktree instant-clean-a", harness.Shell.Operations.Notice);
    }

    [Fact]
    public void Lock_and_move_open_at_once_from_a_row()
    {
        var main = GitSandbox.Init("instant-lock");
        var linked = Path.Combine(Path.GetDirectoryName(main)!, "instant-lock-linked");
        Cli(main, "worktree", "add", "--quiet", "-b", "side", linked);
        using var harness = new HeaderHarness();
        harness.Open(main);
        var row = harness.Rows(harness.Title.Worktrees).Single(item => PathKeys.Same(item.Tree.Path, linked));

        var run = harness.Execute(RepositoryCommands.LockWorktree, row);
        ShownAtOnce<LockWorktreeDialog>(harness, run).Cancel();
        harness.Finish(run);
        run = harness.Execute(RepositoryCommands.MoveWorktree, row);
        ShownAtOnce<MoveWorktreeDialog>(harness, run).Cancel();
        harness.Finish(run);
    }

    [Fact]
    public void Rewrite_remote_opens_at_once_and_names_the_remote_commit_once_prepared()
    {
        var (origin, clone) = GitSandbox.Published("instant-rewrite");
        var other = GitSandbox.CloneOf(origin, "instant-rewrite-other");
        GitSandbox.Commit(other, "r.txt", "r", "Remote work");
        Cli(other, "push", "--quiet", "origin", "main");
        Cli(clone, "fetch", "--quiet");
        var localTip = GitSandbox.Commit(clone, "l.txt", "l", "Local replacement");
        var remoteTip = Cli(clone, "rev-parse", "origin/main");
        using var harness = new HeaderHarness();
        harness.Open(clone);

        var run = harness.Execute(RepositoryCommands.RewriteRemote);
        var dialog = ShownAtOnce<RewriteRemoteDialog>(harness, run);
        Assert.Null(dialog.Rewrite);
        Assert.Equal("main", dialog.RemoteBranch);
        Assert.Equal($"Replace origin/main with {localTip[..8]}.", dialog.Subtitle);

        Assert.True(harness.Ui.RunUntil(() => dialog.Rewrite != null, 15_000));
        Assert.Equal($"Replace origin/main at {remoteTip[..8]} with {localTip[..8]}.", dialog.Subtitle);
        dialog.Cancel();
        harness.Finish(run);
    }

    [Fact]
    public void Publish_opens_at_once_with_the_cached_remotes()
    {
        var (_, clone) = GitSandbox.Published("instant-publish");
        Cli(clone, "switch", "--quiet", "-c", "feature");
        using var harness = new HeaderHarness();
        harness.Open(clone);

        var run = harness.Execute(RepositoryCommands.Push);
        var dialog = ShownAtOnce<PublishDialog>(harness, run);
        Assert.Equal("origin", dialog.Remote.Selected);
        Assert.True(harness.Ui.RunUntil(() => !dialog.IsLoading, 15_000));
        Assert.Equal(["origin"], dialog.Remote.Items.Cast<string>());
        dialog.Cancel();
        harness.Finish(run);
    }

    /// <summary>Three commits with bodies on main, History open with the newest two selected (a squash plan).</summary>
    private static (string Main, HeaderHarness Harness) SquashReady(string name)
    {
        var main = GitSandbox.Init(name);
        foreach (var index in new[] { 1, 2, 3 })
        {
            File.WriteAllText(Path.Combine(main, $"f{index}.txt"), $"{index}\n");
            Cli(main, "add", "--", $"f{index}.txt");
            Cli(main, "commit", "--quiet", "-m", $"Subject {index}", "-m", $"Body of commit {index}.");
        }
        var harness = new HeaderHarness();
        harness.Open(main);
        harness.Shell.Workspace.SetView(Workflow.WorkspaceView.History);
        var history = harness.Shell.History;
        Assert.True(harness.Ui.RunUntil(() => !history.IsLoadingCommits && history.Commits.Count >= 4, 15_000));
        var newest = history.Commits.Take(2).ToArray();
        history.SetSelection(newest, newest[0]);
        Assert.True(history.Squash.Allowed, history.Squash.Reason);
        return (main, harness);
    }

    [Fact]
    public void Squash_opens_at_once_on_the_subjects_and_the_full_messages_replace_them()
    {
        var (_, harness) = SquashReady("instant-squash");
        using (harness)
        {
            var run = harness.Execute(HistoryCommands.SquashCommits);
            var dialog = ShownAtOnce<Workflow.SquashDialog>(harness, run);
            Assert.True(dialog.IsLoading);
            Assert.Equal("Subject 2\n\nSubject 3", dialog.Message);
            Assert.True(dialog.CanAccept);
            Assert.False(dialog.IsEdited);

            Assert.True(harness.Ui.RunUntil(() => !dialog.IsLoading, 15_000));
            Assert.Equal("Subject 2\n\nBody of commit 2.\n\nSubject 3\n\nBody of commit 3.", dialog.Message);
            Assert.Null(dialog.LoadingText);
            dialog.Cancel();
            harness.Finish(run);
        }
    }

    [Fact]
    public void Squash_keeps_the_users_edits_when_the_full_messages_arrive()
    {
        var (_, harness) = SquashReady("instant-squash-edit");
        using (harness)
        {
            var run = harness.Execute(HistoryCommands.SquashCommits);
            var dialog = ShownAtOnce<Workflow.SquashDialog>(harness, run);
            dialog.Message = "My own message";
            Assert.True(dialog.IsEdited);

            Assert.True(harness.Ui.RunUntil(() => !dialog.IsLoading, 15_000));
            Assert.Equal("My own message", dialog.Message);
            Assert.Equal(Workflow.SquashDialog.EditsKept, dialog.LoadingText);
            dialog.Cancel();
            harness.Finish(run);
        }
    }

    [Fact]
    public void Confirming_a_squash_before_the_messages_arrive_uses_the_field_as_it_is()
    {
        var (main, harness) = SquashReady("instant-squash-early");
        using (harness)
        {
            var run = harness.Execute(HistoryCommands.SquashCommits);
            var dialog = ShownAtOnce<Workflow.SquashDialog>(harness, run);
            Assert.True(dialog.IsLoading);
            dialog.Accept();
            Assert.True(dialog.IsClosed);
            harness.Finish(run);
            Assert.Equal("Subject 2\n\nSubject 3", Cli(main, "log", "-1", "--format=%B"));
            Assert.Equal(["Subject 2", "Subject 1", "Initial commit"], Cli(main, "log", "--format=%s").Split('\n'));
        }
    }

    [Fact]
    public void A_choice_list_updated_in_place_keeps_its_selection()
    {
        var field = new ChoiceField("Start from", ["main", "a", "c"], "c");
        var items = field.Items;
        field.SetItems(["main", "a", "b", "c", "origin/main"]);
        Assert.Same(items, field.Items);
        Assert.Equal(["main", "a", "b", "c", "origin/main"], field.Items.Cast<string>());
        Assert.Equal("c", field.Selected);
        field.SetItems(["main", "origin/main", "a"]);
        Assert.Equal(["main", "origin/main", "a"], field.Items.Cast<string>());
        Assert.Equal("main", field.Selected);
        field.SetItems([]);
        Assert.Empty(field.Items);
        Assert.Null(field.Selected);
    }
}
