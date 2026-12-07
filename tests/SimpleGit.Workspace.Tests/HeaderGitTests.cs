using System.Diagnostics;
using SimpleGit.Core;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Header;
using SimpleGit.Workspace.Selectors;
using SimpleGit.Workspace.Settings;

namespace SimpleGit.Workspace.Tests;

/// <summary>
/// The title bar's flows over real Git on disposable repositories, through the real shell view-model and commands,
/// compared against the Git CLI.
/// </summary>
[Collection("HeaderGit")]
public sealed class HeaderGitTests
{
    private static string Cli(string directory, params string[] args) => GitSandbox.Run(directory, args);

    // ------------------------------------------------------------------ worktree rows

    [Fact]
    public void Linked_locked_detached_and_missing_worktrees_match_git()
    {
        var main = GitSandbox.Init("rows");
        var parent = Path.GetDirectoryName(main)!;
        string Wt(string name) => Path.Combine(parent, name);
        Cli(main, "worktree", "add", "--quiet", "-b", "linked", Wt("linked"));
        Cli(main, "worktree", "add", "--quiet", "-b", "locked", Wt("locked"));
        Cli(main, "worktree", "lock", "--reason", "usb drive", Wt("locked"));
        Cli(main, "worktree", "add", "--quiet", "--detach", Wt("detached"), "HEAD");
        Cli(main, "worktree", "add", "--quiet", "-b", "gone", Wt("gone"));
        GitSandbox.DeleteDirectory(Wt("gone"));

        using var harness = new HeaderHarness();
        harness.Open(main);
        var rows = harness.Rows(harness.Title.Worktrees);
        var porcelain = Cli(main, "worktree", "list", "--porcelain").Split('\n').Where(line => line.StartsWith("worktree ", StringComparison.Ordinal))
            .Select(line => Path.GetFullPath(line["worktree ".Length..].Trim())).ToArray();
        Assert.Equal(porcelain, rows.Select(row => row.Tree.Path));
        WorktreeItem Row(string name) => rows.Single(row => row.Title == name);
        Assert.True(Row(Path.GetFileName(main)).IsCurrent);
        Assert.Equal(["Main"], Row(Path.GetFileName(main)).Tags);
        Assert.Equal(["Locked"], Row("locked").Tags);
        Assert.Contains("usb drive", Row("locked").Tooltip, StringComparison.Ordinal);
        Assert.Equal([RepositoryCommands.UnlockWorktree], Row("locked").Actions.Select(action => action.Command.Id));
        Assert.EndsWith("(detached)", Row("detached").Detail, StringComparison.Ordinal);
        Assert.Equal(["Missing"], Row("gone").Tags);
        Assert.False(Row("gone").IsEnabled);
        Assert.Empty(Row("gone").Actions);
        Assert.Equal([RepositoryCommands.LockWorktree, RepositoryCommands.MoveWorktree, RepositoryCommands.DeleteWorktree],
            Row("linked").Actions.Select(action => action.Command.Id));
    }

    [Fact]
    public void A_bare_repository_with_linked_worktrees_has_no_branch_chip_and_lists_its_worktrees()
    {
        var (origin, _) = GitSandbox.Published("bare");
        var linked = Path.Combine(Path.GetDirectoryName(origin)!, "bare-linked");
        Cli(origin, "worktree", "add", "--quiet", "-b", "feature", linked, "main");

        using var harness = new HeaderHarness();
        harness.Open(origin);
        var session = harness.Shell.Workspace.Session!;
        Assert.True(session.Location.IsBare);
        Assert.False(harness.Title.ShowBranch);
        Assert.False(harness.Shell.Commands[RepositoryCommands.NewBranch].IsEnabled);
        var rows = harness.Rows(harness.Title.Worktrees);
        Assert.Equal(2, rows.Count);
        Assert.Equal(["Main", "Bare"], rows[0].Tags);
        Assert.Empty(rows[0].Actions);
        Assert.Equal("feature", rows[1].Detail);
        Assert.True(rows[1].HasActions);
        // No remote in the bare repository itself: the verb is "Add remote…".
        Assert.Equal(SyncVerb.Configure, harness.Title.Sync.Verb);

        // Opening the linked worktree shows its branch.
        harness.Shell.Workspace.Open(linked);
        harness.WaitForCheckout(linked);
        Assert.True(harness.Title.ShowBranch);
        Assert.Equal("feature", harness.Title.BranchText);
    }

    [Fact]
    public void An_empty_repository_shows_its_unborn_branch_and_add_remote()
    {
        var path = GitSandbox.Init("empty", commit: false);
        using var harness = new HeaderHarness();
        harness.Open(path);
        var rows = harness.Rows(harness.Title.Branches);
        var only = Assert.Single(rows);
        Assert.Equal("main", only.Title);
        Assert.True(only.IsCurrent);
        Assert.Equal(SyncVerb.Configure, harness.Title.Sync.Verb);
        Assert.False(harness.Shell.Commands[RepositoryCommands.Push].IsEnabled);
    }

    [Fact]
    public void A_detached_head_fetches_and_the_branch_chip_names_the_commit()
    {
        var (_, clone) = GitSandbox.Published("detached");
        var head = Cli(clone, "rev-parse", "HEAD");
        Cli(clone, "switch", "--quiet", "--detach");
        using var harness = new HeaderHarness();
        harness.Open(clone);
        Assert.Equal($"Detached at {head[..8]}", harness.Title.BranchText);
        Assert.Equal(SyncVerb.Fetch, harness.Title.Sync.Verb);
        Assert.False(harness.Shell.Commands[RepositoryCommands.Pull].IsEnabled);
        Assert.Equal($"{head[..8]} (detached)", harness.Rows(harness.Title.Worktrees)[0].Detail);
        Assert.False(harness.Shell.Commands[RepositoryCommands.MergeBranch].IsEnabled);
    }

    // ------------------------------------------------------------------ routing

    [Fact]
    public void A_branch_checked_out_in_another_worktree_opens_that_worktree()
    {
        var main = GitSandbox.Init("route");
        var other = Path.Combine(Path.GetDirectoryName(main)!, "route-other");
        Cli(main, "worktree", "add", "--quiet", "-b", "busy", other);
        using var harness = new HeaderHarness();
        harness.Open(main);
        var busy = harness.Rows(harness.Title.Branches).Single(row => row.Title == "busy");
        Assert.DoesNotContain(busy.Actions, action => action.Command.Id == RepositoryCommands.DeleteBranch);
        var accept = harness.Title.Branches.AcceptAsync(busy);
        harness.Finish(accept);
        harness.WaitForCheckout(other);
        Assert.Equal($"busy is already checked out in {Path.GetFullPath(other)}.", harness.Shell.Operations.Notice);
        // The branch of the main checkout is unchanged (no switch happened).
        Assert.Equal("main", Cli(main, "branch", "--show-current"));

        // New worktree on an occupied branch routes too.
        var run = harness.Execute(RepositoryCommands.NewWorktree);
        var dialog = harness.Dialog<NewWorktreeDialog>();
        dialog.Branch.Text = "main";
        Assert.Equal("Open worktree", dialog.PrimaryText);
        harness.Accept(dialog);
        harness.Finish(run);
        harness.WaitForCheckout(main);
    }

    // ------------------------------------------------------------------ worktree writes

    [Fact]
    public void New_worktree_lock_move_unlock_and_delete_with_real_git()
    {
        var main = GitSandbox.Init("wt");
        using var harness = new HeaderHarness();
        harness.Open(main);

        var run = harness.Execute(RepositoryCommands.NewWorktree);
        var create = harness.Dialog<NewWorktreeDialog>();
        create.Branch.Text = "feature/one";
        Assert.Equal(Path.Combine(Path.GetDirectoryName(main)!, "wt-one"), create.Folder.Text);
        Assert.Equal("main", create.StartPoint.Selected);
        create.Lock.IsChecked = true;
        harness.Accept(create);
        harness.Finish(run);
        var folder = Path.Combine(Path.GetDirectoryName(main)!, "wt-one");
        harness.WaitForCheckout(folder);
        Assert.Equal("feature/one", Cli(folder, "branch", "--show-current"));
        Assert.Contains($"worktree {folder.Replace('\\', '/')}\nHEAD", Cli(main, "worktree", "list", "--porcelain").Replace("\r", ""),
            StringComparison.OrdinalIgnoreCase);
        Assert.Contains("locked", Cli(main, "worktree", "list", "--porcelain"), StringComparison.Ordinal);

        harness.Open(main);
        WorktreeItem Row(string path) => harness.Rows(harness.Title.Worktrees).Single(row => PathKeys.Same(row.Tree.Path, path));
        harness.Finish(harness.Execute(RepositoryCommands.UnlockWorktree, Row(folder)));
        Assert.DoesNotContain("locked", Cli(main, "worktree", "list", "--porcelain"), StringComparison.Ordinal);

        run = harness.Execute(RepositoryCommands.LockWorktree, Row(folder));
        var lockDialog = harness.Dialog<LockWorktreeDialog>();
        lockDialog.Reason.Text = "external disk";
        harness.Accept(lockDialog);
        harness.Finish(run);
        Assert.Contains("locked external disk", Cli(main, "worktree", "list", "--porcelain"), StringComparison.Ordinal);
        harness.Finish(harness.Execute(RepositoryCommands.UnlockWorktree, Row(folder)));

        var parent = Path.Combine(Path.GetDirectoryName(main)!, "moved");
        Directory.CreateDirectory(parent);
        run = harness.Execute(RepositoryCommands.MoveWorktree, Row(folder));
        var move = harness.Dialog<MoveWorktreeDialog>();
        move.Target.Text = parent;
        harness.Accept(move);
        harness.Finish(run);
        var moved = Path.Combine(parent, "wt-one");
        Assert.True(Directory.Exists(moved));
        Assert.Equal("feature/one", Cli(moved, "branch", "--show-current"));

        // A dirty worktree is explained in the confirmation, which cannot delete it.
        File.WriteAllText(Path.Combine(moved, "notes.txt"), "x");
        run = harness.Execute(RepositoryCommands.DeleteWorktree, Row(moved));
        var refused = harness.Dialog<DeleteWorktreeDialog>();
        Assert.True(harness.Ui.RunUntil(() => refused.IsChecked, 15_000));
        Assert.Contains("uncommitted changes", refused.Error, StringComparison.Ordinal);
        Assert.False(refused.CanAccept);
        refused.Cancel();
        harness.Finish(run);
        Assert.True(Directory.Exists(moved));

        File.Delete(Path.Combine(moved, "notes.txt"));
        run = harness.Execute(RepositoryCommands.DeleteWorktree, Row(moved));
        var confirm = harness.Dialog<ConfirmationDialog>();
        Assert.True(confirm.IsDestructive);
        Assert.Equal(DialogDefault.Cancel, confirm.Default);
        Assert.Equal(Path.GetFullPath(moved), confirm.Target);
        harness.Accept(confirm);
        harness.Finish(run);
        Assert.False(Directory.Exists(moved));
        Assert.DoesNotContain("wt-one", Cli(main, "worktree", "list"), StringComparison.Ordinal);
    }

    [Fact]
    public void Deleting_the_open_worktree_runs_from_the_main_checkout_and_opens_it()
    {
        var main = GitSandbox.Init("active");
        var linked = Path.Combine(Path.GetDirectoryName(main)!, "active-linked");
        Cli(main, "worktree", "add", "--quiet", "-b", "side", linked);
        using var harness = new HeaderHarness();
        harness.Open(linked);
        var row = harness.Rows(harness.Title.Worktrees).Single(item => item.IsCurrent);
        var run = harness.Execute(RepositoryCommands.DeleteWorktree, row);
        harness.Accept(harness.Dialog<ConfirmationDialog>());
        harness.Finish(run);
        harness.WaitForCheckout(main);
        Assert.False(Directory.Exists(linked));
    }

    // ------------------------------------------------------------------ branches

    [Fact]
    public void Switch_new_merge_and_delete_branches_with_real_git()
    {
        var main = GitSandbox.Init("branches");
        Cli(main, "branch", "merged");
        Cli(main, "switch", "--quiet", "-c", "unmerged");
        GitSandbox.Commit(main, "u.txt", "u", "Unmerged work");
        Cli(main, "switch", "--quiet", "main");
        using var harness = new HeaderHarness();
        harness.Open(main);

        var run = harness.Execute(RepositoryCommands.NewBranch);
        var create = harness.Dialog<NewBranchDialog>();
        create.Name.Text = "main";
        Assert.False(create.CanAccept);
        create.Name.Text = "topic";
        harness.Accept(create);
        harness.Finish(run);
        Assert.Equal("topic", Cli(main, "branch", "--show-current"));
        Assert.Equal("Switched to topic", harness.Shell.Operations.Notice);

        var rows = harness.Rows(harness.Title.Branches);
        harness.Finish(harness.Execute(RepositoryCommands.SwitchBranch, rows.Single(row => row.Title == "main")));
        Assert.Equal("main", Cli(main, "branch", "--show-current"));

        // Merge fast-forwards main to the unmerged branch.
        rows = harness.Rows(harness.Title.Branches);
        run = harness.Execute(RepositoryCommands.MergeBranch, rows.Single(row => row.Title == "unmerged"));
        var merge = harness.Dialog<ConfirmationDialog>();
        Assert.Equal("unmerged → main", merge.Target);
        harness.Accept(merge);
        harness.Finish(run);
        Assert.Equal(Cli(main, "rev-parse", "unmerged"), Cli(main, "rev-parse", "HEAD"));

        // Delete: a merged branch goes; an unmerged one is refused by Git and stays.
        Cli(main, "branch", "lonely", "HEAD~1");
        GitSandbox.Commit(main, "m.txt", "m", "Main moves on");
        Cli(main, "switch", "--quiet", "-c", "ahead");
        GitSandbox.Commit(main, "a.txt", "a", "Ahead work");
        Cli(main, "switch", "--quiet", "main");
        harness.Shell.Workspace.Refresh();
        harness.Settle();
        rows = harness.Rows(harness.Title.Branches);
        run = harness.Execute(RepositoryCommands.DeleteBranch, rows.Single(row => row.Title == "merged"));
        harness.Accept(harness.Dialog<ConfirmationDialog>());
        harness.Finish(run);
        Assert.DoesNotContain("merged", Cli(main, "branch", "--format=%(refname:short)").Split('\n'));
        run = harness.Execute(RepositoryCommands.DeleteBranch, harness.Rows(harness.Title.Branches).Single(row => row.Title == "ahead"));
        harness.Accept(harness.Dialog<ConfirmationDialog>());
        harness.Finish(run);
        Assert.Contains("ahead", Cli(main, "branch", "--format=%(refname:short)").Split('\n'));
        Assert.Contains("not fully merged", harness.Shell.Operations.Error?.Details ?? "", StringComparison.Ordinal);
    }

    // ------------------------------------------------------------------ sync

    [Fact]
    public void The_first_push_publishes_and_sets_the_upstream()
    {
        var (origin, clone) = GitSandbox.Published("publish");
        Cli(clone, "switch", "--quiet", "-c", "feature");
        GitSandbox.Commit(clone, "f.txt", "f", "Feature");
        using var harness = new HeaderHarness();
        harness.Open(clone);
        Assert.Equal(SyncVerb.Publish, harness.Title.Sync.Verb);
        Assert.Equal("Publish…", harness.Shell.Commands[RepositoryCommands.Push].Label);
        var run = harness.Execute(RepositoryCommands.SyncPrimary);
        var dialog = harness.Dialog<PublishDialog>();
        Assert.Equal("origin", dialog.Remote.Selected);
        harness.Accept(dialog);
        harness.Finish(run);
        Assert.Equal("origin/feature", Cli(clone, "rev-parse", "--abbrev-ref", "feature@{upstream}"));
        Assert.Equal(Cli(clone, "rev-parse", "HEAD"), Cli(origin, "rev-parse", "feature"));
        Assert.Equal("Published feature to origin", harness.Shell.Operations.Notice);
        // Published and level with its upstream: the button offers Fetch.
        Assert.Equal(SyncVerb.Fetch, harness.Title.Sync.Verb);
    }

    [Fact]
    public void Pull_fast_forwards_and_a_diverged_pull_is_rejected_leaving_head_unchanged()
    {
        var (origin, clone) = GitSandbox.Published("pull");
        var other = GitSandbox.CloneOf(origin, "pull-other");
        var remoteTip = GitSandbox.Commit(other, "r.txt", "r", "Remote work");
        Cli(other, "push", "--quiet", "origin", "main");

        using var harness = new HeaderHarness();
        harness.Open(clone);
        // Not fetched yet, so level with origin/main as far as this checkout knows: Fetch is the verb, Pull is in the menu.
        Assert.Equal(SyncVerb.Fetch, harness.Title.Sync.Verb);
        harness.Finish(harness.Execute(RepositoryCommands.Pull));
        Assert.Null(harness.Shell.Operations.Error);
        Assert.Equal(remoteTip, Cli(clone, "rev-parse", "HEAD"));
        Assert.Equal("Pull completed", harness.Shell.Operations.Notice);

        // Diverge: a local commit, and a remote one this checkout has not fetched yet.
        var localTip = GitSandbox.Commit(clone, "l.txt", "l", "Local work");
        Cli(other, "pull", "--quiet", "--ff-only");
        GitSandbox.Commit(other, "r2.txt", "r2", "More remote work");
        Cli(other, "push", "--quiet", "origin", "main");
        harness.Shell.Workspace.Refresh();
        harness.Settle();
        Assert.Equal(SyncVerb.Push, harness.Title.Sync.Verb);
        harness.Finish(harness.Execute(RepositoryCommands.Pull));
        Assert.NotNull(harness.Shell.Operations.Error);
        Assert.Equal(localTip, Cli(clone, "rev-parse", "HEAD"));
        Assert.Equal("", Cli(clone, "status", "--porcelain"));
        // After the failed pull the refreshed status knows it diverged: Resolve, with Rewrite offered (1 ahead, 1 behind).
        Assert.Equal(SyncVerb.Resolve, harness.Title.Sync.Verb);
        Assert.True(harness.Shell.Commands[RepositoryCommands.RewriteRemote].IsEnabled);
        Assert.False(harness.Shell.Commands[RepositoryCommands.Pull].IsEnabled);
    }

    [Fact]
    public void Rewrite_pins_the_lease_to_the_last_fetch_and_a_stale_lease_is_rejected()
    {
        var (origin, clone) = GitSandbox.Published("lease");
        var other = GitSandbox.CloneOf(origin, "lease-other");
        GitSandbox.Commit(other, "r.txt", "r", "Remote work");
        Cli(other, "push", "--quiet", "origin", "main");
        Cli(clone, "fetch", "--quiet");
        var localTip = GitSandbox.Commit(clone, "l.txt", "l", "Local replacement");

        using var harness = new HeaderHarness();
        harness.Open(clone);
        Assert.True(harness.Title.Sync.CanRewriteRemote);

        // Prepared and confirmed while the remote moves on: the push must be refused.
        var run = harness.Execute(RepositoryCommands.RewriteRemote);
        var dialog = harness.Dialog<RewriteRemoteDialog>();
        Assert.True(dialog.IsDestructive);
        Assert.Equal("main", dialog.RemoteBranch);
        dialog.Confirmation.Text = "Main";
        Assert.False(dialog.CanAccept);
        dialog.Confirmation.Text = "main";
        GitSandbox.Commit(other, "r2.txt", "r2", "Remote moved after the fetch");
        Cli(other, "push", "--quiet", "origin", "main");
        var movedTip = Cli(origin, "rev-parse", "main");
        harness.Accept(dialog);
        harness.Finish(run);
        Assert.Equal(movedTip, Cli(origin, "rev-parse", "main"));
        Assert.Contains("moved after your last fetch", harness.Shell.Operations.Error?.Summary ?? "", StringComparison.Ordinal);
        Assert.Contains("stale info", harness.Shell.Operations.Error?.Details ?? "", StringComparison.Ordinal);

        // After fetching, the lease matches and the rewrite goes through.
        harness.Finish(harness.Execute(RepositoryCommands.Fetch));
        run = harness.Execute(RepositoryCommands.RewriteRemote);
        dialog = harness.Dialog<RewriteRemoteDialog>();
        dialog.Confirmation.Text = "main";
        harness.Accept(dialog);
        harness.Finish(run);
        Assert.Null(harness.Shell.Operations.Error);
        Assert.Equal(localTip, Cli(origin, "rev-parse", "main"));
    }

    [Fact]
    public void Cancelling_a_fetch_mid_transfer_leaves_the_repository_consistent()
    {
        var (_, clone) = GitSandbox.Published("cancel");
        // A transport that never answers: the fetch waits until it is cancelled.
        Cli(clone, "remote", "set-url", "origin", "ext::sh -c sleep% 120");
        var refsBefore = Cli(clone, "for-each-ref");
        using var harness = new HeaderHarness();
        harness.Open(clone);
        var run = harness.Execute(RepositoryCommands.Fetch);
        Assert.True(harness.Ui.RunUntil(() => harness.Shell.Operations.Current?.Text == "Fetching…", 5_000));
        harness.Ui.RunUntil(() => false, 700);
        Assert.True(harness.Shell.Operations.Current!.CanCancel);
        var clock = Stopwatch.StartNew();
        Assert.True(harness.Shell.Operations.Cancel());
        harness.Finish(run, 30_000);
        Assert.True(clock.Elapsed < TimeSpan.FromSeconds(15), $"cancel took {clock.Elapsed}");
        Assert.Equal("Cancelled", harness.Shell.Operations.Notice);
        Assert.Null(harness.Shell.Operations.Error);
        Assert.Equal(refsBefore, Cli(clone, "for-each-ref"));
        Assert.Equal(0, GitSandbox.TryRun(clone, "fsck", "--no-progress", "--no-dangling").Code);
        Assert.Empty(Directory.EnumerateFiles(Path.Combine(clone, ".git"), "*.lock", SearchOption.AllDirectories));
    }

    [Fact]
    public void Pull_can_be_cancelled_during_its_network_phase()
    {
        var (_, clone) = GitSandbox.Published("pullcancel");
        Cli(clone, "remote", "set-url", "origin", "ext::sh -c sleep% 120");
        var head = Cli(clone, "rev-parse", "HEAD");
        using var harness = new HeaderHarness();
        harness.Open(clone);
        var run = harness.Execute(RepositoryCommands.Pull);
        Assert.True(harness.Ui.RunUntil(() => harness.Shell.Operations.Current?.CanCancel == true, 5_000));
        harness.Ui.RunUntil(() => false, 500);
        Assert.True(harness.Shell.Operations.Cancel());
        harness.Finish(run, 30_000);
        Assert.Equal("Cancelled", harness.Shell.Operations.Notice);
        Assert.Equal(head, Cli(clone, "rev-parse", "HEAD"));
    }

    [Fact]
    public void Rewrite_can_be_cancelled_while_it_sends()
    {
        var (origin, clone) = GitSandbox.Published("rewritecancel");
        var other = GitSandbox.CloneOf(origin, "rewritecancel-other");
        GitSandbox.Commit(other, "r.txt", "r", "Remote work");
        Cli(other, "push", "--quiet", "origin", "main");
        Cli(clone, "fetch", "--quiet");
        GitSandbox.Commit(clone, "l.txt", "l", "Local replacement");
        // The push goes to a transport that never answers; the lease and the checks are unchanged.
        Cli(clone, "remote", "set-url", "--push", "origin", "ext::sh -c sleep% 120");
        var remoteTip = Cli(origin, "rev-parse", "main");

        using var harness = new HeaderHarness();
        harness.Open(clone);
        Assert.True(harness.Title.Sync.CanRewriteRemote);
        var run = harness.Execute(RepositoryCommands.RewriteRemote);
        var dialog = harness.Dialog<RewriteRemoteDialog>();
        dialog.Confirmation.Text = "main";
        harness.Accept(dialog);
        Assert.True(harness.Ui.RunUntil(() => harness.Shell.Operations.Current?.CanCancel == true &&
                                              harness.Shell.Operations.IsWriting, 10_000));
        harness.Ui.RunUntil(() => false, 700);
        Assert.True(harness.Shell.Operations.Cancel());
        harness.Finish(run, 30_000);
        Assert.Equal("Cancelled", harness.Shell.Operations.Notice);
        Assert.Equal(remoteTip, Cli(origin, "rev-parse", "main"));
    }

    // ------------------------------------------------------------------ registry

    [Fact]
    public void Clone_runs_in_the_dialog_opens_the_clone_and_a_cancelled_clone_leaves_nothing()
    {
        var (origin, _) = GitSandbox.Published("cloneme");
        var parent = GitSandbox.NewDirectory("clones");
        using var harness = new HeaderHarness();

        // Cancelled: the transport waits, Cancel stops Git and removes the folder.
        var run = harness.Execute(RepositoryCommands.Clone);
        var dialog = harness.Dialog<CloneDialog>();
        dialog.Url.Text = "ext::sh -c sleep% 120";
        dialog.Destination.Text = Path.Combine(parent, "slow");
        dialog.Accept();
        Assert.True(harness.Ui.RunUntil(() => dialog.IsBusy && harness.Shell.Operations.IsWriting, 10_000));
        harness.Ui.RunUntil(() => false, 800);
        dialog.Cancel();
        harness.Finish(run, 30_000);
        Assert.Equal("Cancelled", harness.Shell.Operations.Notice);
        Assert.False(Directory.Exists(Path.Combine(parent, "slow")));

        // A real clone from a local origin opens and is registered.
        run = harness.Execute(RepositoryCommands.Clone);
        dialog = harness.Dialog<CloneDialog>();
        dialog.Url.Text = origin;
        dialog.Destination.Text = Path.Combine(parent, "copy");
        harness.Accept(dialog);
        harness.Finish(run);
        var copy = Path.Combine(parent, "copy");
        harness.WaitForCheckout(copy);
        Assert.Equal("Repository cloned", harness.Shell.Operations.Notice);
        Assert.Equal(Cli(origin, "rev-parse", "main"), Cli(copy, "rev-parse", "HEAD"));
        Assert.Contains(harness.Settings.Current.Recent, entry => PathKeys.Same(entry.MainPath, copy));
    }

    [Fact]
    public void Initialize_creates_a_repository_or_opens_an_existing_one()
    {
        var folder = Path.Combine(GitSandbox.NewDirectory("init"), "fresh");
        Directory.CreateDirectory(folder);
        using var harness = new HeaderHarness();
        harness.Files.Folders.Enqueue(folder);
        harness.Finish(harness.Execute(RepositoryCommands.Initialize));
        harness.WaitForCheckout(folder);
        Assert.True(Directory.Exists(Path.Combine(folder, ".git")));
        Assert.Equal("Repository initialized", harness.Shell.Operations.Notice);
    }

    [Fact]
    public void Removing_the_open_repository_closes_it_and_forgets_what_was_saved_for_it()
    {
        var (_, clone) = GitSandbox.Published("remove");
        using var harness = new HeaderHarness();
        harness.Open(clone);
        var common = harness.Shell.Workspace.Session!.Location.CommonDirectory;
        Assert.True(harness.Ui.RunUntil(() => harness.Settings.Current.Recent.Count == 1));
        harness.Settings.Update(settings =>
        {
            settings.AuthorByRepository[common] = new GitIdentity("A", "a@example.invalid");
            RemoteAuthenticationStore.Set(settings, common, "origin", new GitAuthentication(GitAuthenticationKind.HttpsGcm));
        });
        string? removed = null;
        harness.Title.RepositoryRemoved += directory => removed = directory;

        var run = harness.Execute(RepositoryCommands.RemoveRepository);
        var confirm = harness.Dialog<ConfirmationDialog>();
        Assert.True(confirm.IsDestructive);
        Assert.Equal(Path.GetFullPath(clone), confirm.Target);
        harness.Accept(confirm);
        harness.Finish(run);
        Assert.Null(harness.Shell.Workspace.Session);
        Assert.True(harness.Shell.ShowWelcome);
        Assert.Empty(harness.Settings.Current.Recent);
        Assert.Empty(harness.Settings.Current.AuthorByRepository);
        Assert.Empty(harness.Settings.Current.RemoteAuthentications);
        Assert.Equal(common, removed);
        Assert.StartsWith("Removed remove", harness.Shell.Operations.Notice, StringComparison.Ordinal);
        Assert.True(Directory.Exists(clone));
    }

    [Fact]
    public void A_new_repository_shows_pending_never_add_remote_and_worktree_switches_keep_the_verb()
    {
        var (_, clone) = GitSandbox.Published("flicker");
        var linked = Path.Combine(Path.GetDirectoryName(clone)!, "flicker-linked");
        Cli(clone, "worktree", "add", "--quiet", "-b", "side", linked);
        GitSandbox.Commit(clone, "x.txt", "x", "Ahead");
        using var harness = new HeaderHarness();
        var verbs = new List<SyncVerb>();
        harness.Title.Sync.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(harness.Title.Sync.Verb))
                verbs.Add(harness.Title.Sync.Verb);
        };
        harness.Open(clone);
        Assert.DoesNotContain(SyncVerb.Configure, verbs);
        Assert.Equal(SyncVerb.Push, verbs[^1]);
        verbs.Clear();
        harness.Shell.Workspace.Open(linked);
        harness.WaitForCheckout(linked);
        // side has no upstream: Publish at once, from the cached remotes.
        Assert.Equal([SyncVerb.Publish], verbs);
    }
}

[CollectionDefinition("HeaderGit", DisableParallelization = true)]
public sealed class HeaderGitCollection;
