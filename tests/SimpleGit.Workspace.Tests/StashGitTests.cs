using SimpleGit.Core;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Header;
using SimpleGit.Workspace.Selectors;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Workspace.Tests;

/// <summary>
/// Stashes through the real shell view-model and commands over real Git on disposable repositories: the row under the
/// Changes lists, the list and a stash, stash, apply, apply and delete, delete, the disabled states, and switching
/// branches with uncommitted changes.
/// </summary>
[Collection("HeaderGit")]
public sealed class StashGitTests
{
    private static string Cli(string directory, params string[] args) => GitSandbox.Run(directory, args);

    private static void Write(string checkout, string path, string text)
    {
        var full = Path.Combine(checkout, path);
        Directory.CreateDirectory(Path.GetDirectoryName(full)!);
        File.WriteAllText(full, text);
    }

    private static string Read(string checkout, string path) => File.ReadAllText(Path.Combine(checkout, path)).ReplaceLineEndings("\n");

    /// <summary>main with README.md; a stash made on feature/x and an automatic one made on main (newest first: main's).</summary>
    private static string Repository(string name)
    {
        var main = GitSandbox.Init(name);
        Cli(main, "switch", "--quiet", "-c", "feature/x");
        Write(main, "README.md", "# feature work\n");
        Cli(main, "stash", "push", "--quiet", "-m", "Feature work");
        Cli(main, "switch", "--quiet", "main");
        Write(main, "README.md", "# main work\n");
        Cli(main, "stash", "push", "--quiet");
        return main;
    }

    private static StashWorkflow Stashes(HeaderHarness harness) => harness.Shell.Stashes;

    private static void Refresh(HeaderHarness harness)
    {
        harness.Shell.Workspace.Refresh();
        harness.Settle();
    }

    [Fact]
    public void The_row_counts_the_stashes_and_names_those_from_this_branch()
    {
        var main = Repository("row");
        using var harness = new HeaderHarness();
        harness.Open(main);
        var stashes = Stashes(harness);
        Assert.True(harness.Ui.RunUntil(() => stashes.Count == 2), "the stash list was not read");
        Assert.Equal((true, 1, "1 from this branch", "Stashes, 2, 1 from this branch"),
            (stashes.HasStashes, stashes.FromCurrentBranch, stashes.RowCaption, stashes.RowAccessibleName));

        var newest = stashes.Items[0];
        Assert.Equal((StashItem.WorkInProgress, "main", true, "stash@{0}"), (newest.Title, newest.BranchText, newest.IsCurrentBranch, newest.Name));
        Assert.StartsWith("Work in progress, main, this branch, ", newest.AccessibleName, StringComparison.Ordinal);
        var older = stashes.Items[1];
        Assert.Equal(("Feature work", "feature/x", false), (older.Title, older.BranchText, older.IsCurrentBranch));

        // On a branch with no stashes the row has no caption; switching (in a terminal) and refreshing updates it.
        Cli(main, "switch", "--quiet", "-c", "other");
        Refresh(harness);
        Assert.Equal((2, 0, false, "Stashes, 2"), (stashes.Count, stashes.FromCurrentBranch, stashes.HasRowCaption, stashes.RowAccessibleName));
        Cli(main, "switch", "--quiet", "feature/x");
        Refresh(harness);
        Assert.Equal("1 from this branch", stashes.RowCaption);
        Assert.True(stashes.Items[1].IsCurrentBranch);
    }

    [Fact]
    public void A_stash_row_shows_the_relative_time_and_its_tooltip_the_absolute_local_date()
    {
        var created = new DateTimeOffset(2026, 12, 7, 14, 5, 0, TimeSpan.FromHours(1));
        var entry = new StashEntry(0, new string('a', 40), "On feature/login: Fix the login form", "Fix the login form", "feature/login",
            false, created, [new string('b', 40)]);
        var item = new StashItem(entry, "main", created.AddHours(2));
        var absolute = Formatting.RelativeTimeFormatter.Absolute(created, System.Globalization.CultureInfo.CurrentCulture);

        Assert.Equal(("2 hours ago", absolute), (item.RelativeDate, item.AbsoluteDate));
        Assert.Contains("2026", absolute, StringComparison.Ordinal);
        Assert.Equal($"Fix the login form\n{absolute}\nOn feature/login · stash@{{0}}", item.Tooltip);
        // The screen reader's name keeps the relative time; the absolute date is the row's help text (StashView.axaml).
        Assert.Equal("Fix the login form, feature/login, 2 hours ago", item.AccessibleName);

        var detached = new StashItem(entry with { Branch = null }, "main", created.AddHours(2));
        Assert.Equal($"Fix the login form\n{absolute}\nOn a detached HEAD · stash@{{0}}", detached.Tooltip);
    }

    [Fact]
    public void A_stash_made_elsewhere_appears_after_a_refresh_and_a_detached_one_has_no_branch()
    {
        var main = GitSandbox.Init("elsewhere");
        var linked = Path.Combine(Path.GetDirectoryName(main)!, "elsewhere-linked");
        Cli(main, "worktree", "add", "--quiet", "-b", "linked", linked);
        using var harness = new HeaderHarness();
        harness.Open(main);
        var stashes = Stashes(harness);
        Assert.False(stashes.HasStashes);

        Write(linked, "README.md", "# from the linked worktree\n");
        Cli(linked, "stash", "push", "--quiet", "-m", "Made in the linked worktree");
        Refresh(harness);
        Assert.Equal(("Made in the linked worktree", "linked", false), (stashes.Items.Single().Title, stashes.Items.Single().BranchText,
            stashes.Items.Single().IsCurrentBranch));

        Cli(linked, "switch", "--quiet", "--detach");
        Write(linked, "README.md", "# detached\n");
        Cli(linked, "stash", "push", "--quiet", "-m", "Detached work");
        Refresh(harness);
        Assert.Equal(("Detached work", "detached HEAD", false), (stashes.Items[0].Title, stashes.Items[0].BranchText, stashes.Items[0].IsCurrentBranch));
    }

    [Fact]
    public void The_list_opens_a_stash_with_its_files_and_goes_back()
    {
        var main = Repository("navigate");
        Write(main, "notes.txt", "untracked\n");
        Write(main, "README.md", "# with notes\n");
        Cli(main, "stash", "push", "--quiet", "--include-untracked", "-m", "With notes");
        using var harness = new HeaderHarness();
        harness.Open(main);
        var stashes = Stashes(harness);
        Assert.True(harness.Ui.RunUntil(() => stashes.Count == 3));

        stashes.OpenList();
        Assert.Equal((StashPage.List, true, false), (stashes.Page, stashes.IsListShown, stashes.IsDetailShown));
        Assert.Same(stashes.Items[0], stashes.ListSelection);
        Assert.Equal(StashWorkflow.ListPlaceholder, stashes.Comparison.Placeholder);
        Assert.Same(stashes.Comparison, harness.Shell.Workspace.ActiveComparison);

        stashes.OpenStash(stashes.Items[0]);
        Assert.True(harness.Ui.RunUntil(() => stashes.Files.Count == 2 && stashes.Comparison.Request != null), "the stash's files were not read");
        Assert.Equal(StashPage.Detail, stashes.Page);
        Assert.Equal([("README.md", "M"), ("notes.txt", "A")], stashes.Files.Select(file => (file.Path, file.Letter)));
        Assert.Equal("2 changed files", stashes.FilesSummary);
        Assert.Same(stashes.Files[0], stashes.SelectedFile);
        var request = stashes.Comparison.Request!;
        Assert.Equal((DiffKind.Commit, stashes.Shown!.Entry.Id, stashes.Shown.Entry.BaseId), (request.Kind, request.Commit, request.Parent));
        stashes.SelectFile(stashes.Files[1]);
        Assert.Equal((stashes.Shown.Entry.UntrackedId, (string?)null), (stashes.Comparison.Request!.Commit, stashes.Comparison.Request.Parent));
        Assert.True(harness.Ui.RunUntil(() => stashes.Comparison.Document is { IsComplete: true }));
        Assert.Equal(1, stashes.Comparison.Document!.Additions);

        stashes.Back();
        Assert.Equal((StashPage.List, StashNavigation.Back), (stashes.Page, stashes.LastNavigation));
        Assert.Same(stashes.Items[0], stashes.ListSelection);
        Assert.Null(stashes.Shown);
        stashes.Back();
        Assert.Equal((StashPage.None, StashNavigation.Back), (stashes.Page, stashes.LastNavigation));
        Assert.Same(harness.Shell.Changes.Comparison, harness.Shell.Workspace.ActiveComparison);
    }

    [Fact]
    public void Stash_changes_asks_for_a_message_and_names_the_stash()
    {
        var main = GitSandbox.Init("stash");
        Write(main, "README.md", "# edited\n");
        Write(main, "new.txt", "new\n");
        using var harness = new HeaderHarness();
        harness.Open(main);
        var command = harness.Shell.Commands[StashCommands.Stash];
        Assert.True(command.IsEnabled);
        Assert.Equal("Put this checkout's changes aside in a stash (Ctrl+Shift+S)",
            command.Tooltip.Replace("⇧⌘S", "Ctrl+Shift+S", StringComparison.Ordinal));

        var run = harness.Execute(StashCommands.Stash);
        var dialog = harness.Dialog<StashDialog>();
        Assert.Equal(("Stash changes", "2 changed files on main", "Stash", true), (dialog.Title, dialog.Subtitle, dialog.PrimaryText,
            dialog.IncludeUntracked.IsChecked));
        Assert.Equal("Describe the work in progress", dialog.Message.Placeholder);
        Assert.True(dialog.CanAccept); // the message is optional
        dialog.Message.Text = "  Rename the readme  ";
        harness.Accept(dialog);
        harness.Finish(run);
        Assert.Equal("Stashed “Rename the readme”", harness.Shell.Operations.Notice);
        Assert.Equal("", Cli(main, "status", "--porcelain"));
        Assert.Equal("stash@{0}: On main: Rename the readme", Cli(main, "stash", "list"));
        var stashes = Stashes(harness);
        Assert.Equal(("Rename the readme", 1), (stashes.Items.Single().Title, stashes.FromCurrentBranch));
        Assert.False(command.IsEnabled);
        Assert.Equal("No changes to stash", command.Tooltip);

        // Without a message, and keeping the untracked file out.
        Write(main, "README.md", "# edited again\n");
        Write(main, "keep.txt", "keep\n");
        Refresh(harness);
        run = harness.Execute(StashCommands.Stash);
        dialog = harness.Dialog<StashDialog>();
        dialog.IncludeUntracked.IsChecked = false;
        harness.Accept(dialog);
        harness.Finish(run);
        Assert.Equal($"Stashed “{StashItem.WorkInProgress}”", harness.Shell.Operations.Notice);
        Assert.Equal("?? keep.txt", Cli(main, "status", "--porcelain"));
        Assert.Equal(StashItem.WorkInProgress, stashes.Items[0].Title);
    }

    [Fact]
    public void Apply_returns_to_Changes_with_the_files_and_keeps_the_stash()
    {
        var main = Repository("apply");
        using var harness = new HeaderHarness();
        harness.Open(main);
        var stashes = Stashes(harness);
        Assert.True(harness.Ui.RunUntil(() => stashes.Count == 2));
        Assert.False(harness.Shell.Commands[StashCommands.Apply].IsEnabled);
        Assert.Equal("Open a stash", harness.Shell.Commands[StashCommands.Apply].Tooltip);

        stashes.OpenList();
        stashes.OpenStash(stashes.Items[1]);
        Assert.True(harness.Shell.Commands[StashCommands.Apply].IsEnabled);
        harness.Finish(harness.Execute(StashCommands.Apply));
        Assert.Equal(StashPage.None, stashes.Page);
        Assert.Equal("Applied “Feature work”", harness.Shell.Operations.Notice);
        Assert.Equal("# feature work\n", Read(main, "README.md"));
        Assert.Contains(harness.Shell.Changes.Unstaged, file => file.Path == "README.md");
        Assert.Equal("README.md", harness.Shell.Changes.Selected?.Path);
        Assert.Equal(2, stashes.Count);
    }

    [Fact]
    public void Apply_and_delete_drops_the_stash_after_a_clean_apply()
    {
        var main = Repository("applydrop");
        using var harness = new HeaderHarness();
        harness.Open(main);
        var stashes = Stashes(harness);
        Assert.True(harness.Ui.RunUntil(() => stashes.Count == 2));
        stashes.OpenList();
        stashes.OpenStash(stashes.Items[0]);
        harness.Finish(harness.Execute(StashCommands.ApplyAndDelete));
        Assert.Equal("Applied and deleted “Work in progress”", harness.Shell.Operations.Notice);
        Assert.Equal("# main work\n", Read(main, "README.md"));
        Assert.Equal(("Feature work", StashPage.None), (stashes.Items.Single().Title, stashes.Page));
    }

    [Fact]
    public void A_conflict_keeps_the_stash_and_selects_the_conflicted_file()
    {
        var main = Repository("conflict");
        GitSandbox.Commit(main, "README.md", "# committed meanwhile\n", "Edit the readme");
        using var harness = new HeaderHarness();
        harness.Open(main);
        var stashes = Stashes(harness);
        Assert.True(harness.Ui.RunUntil(() => stashes.Count == 2));
        stashes.OpenList();
        stashes.OpenStash(stashes.Items[0]);
        harness.Finish(harness.Execute(StashCommands.ApplyAndDelete));
        Assert.Equal("Applied with conflicts in 1 file · the stash is kept", harness.Shell.Operations.Notice);
        Assert.Equal(2, stashes.Count);
        Assert.True(harness.Shell.Changes.Selected is { Path: "README.md", IsConflict: true });

        // Unmerged files block another apply, and stashing, with a reason.
        stashes.OpenList();
        stashes.OpenStash(stashes.Items[1]);
        Assert.False(harness.Shell.Commands[StashCommands.Apply].IsEnabled);
        Assert.Equal("Resolve the conflicts in this checkout first", harness.Shell.Commands[StashCommands.Apply].Tooltip);
        Assert.Equal("Resolve the conflicts first", harness.Shell.Commands[StashCommands.Stash].Tooltip);
        Assert.True(harness.Shell.Commands[StashCommands.Delete].IsEnabled);
    }

    [Fact]
    public void Delete_confirms_naming_the_stash_and_returns_to_the_list_then_to_Changes()
    {
        var main = Repository("delete");
        using var harness = new HeaderHarness();
        harness.Open(main);
        var stashes = Stashes(harness);
        Assert.True(harness.Ui.RunUntil(() => stashes.Count == 2));
        stashes.OpenList();
        stashes.OpenStash(stashes.Items[1]);

        var run = harness.Execute(StashCommands.Delete);
        var confirm = harness.Dialog<ConfirmationDialog>();
        Assert.Equal(("Delete this stash?", "Delete", true, DialogDefault.Cancel), (confirm.Title, confirm.PrimaryText, confirm.IsDestructive,
            confirm.Default));
        Assert.Equal("“Feature work” on feature/x.\nThis can't be undone.", confirm.Message);
        confirm.Cancel();
        harness.Finish(run);
        Assert.Equal(2, Cli(main, "stash", "list").Split('\n').Length);

        run = harness.Execute(StashCommands.Delete);
        harness.Accept(harness.Dialog<ConfirmationDialog>());
        harness.Finish(run);
        Assert.Equal("Stash deleted", harness.Shell.Operations.Notice);
        Assert.Equal((StashPage.List, 1), (stashes.Page, stashes.Count));

        stashes.OpenStash(stashes.Items[0]);
        run = harness.Execute(StashCommands.Delete);
        harness.Accept(harness.Dialog<ConfirmationDialog>());
        harness.Finish(run);
        // The last one: back to Changes.
        Assert.Equal((StashPage.None, false), (stashes.Page, stashes.HasStashes));
        Assert.Equal("", Cli(main, "stash", "list"));
    }

    [Fact]
    public void A_stash_list_changed_elsewhere_is_refused_and_the_open_stash_follows_its_commit()
    {
        var main = Repository("changed");
        using var harness = new HeaderHarness();
        harness.Open(main);
        var stashes = Stashes(harness);
        Assert.True(harness.Ui.RunUntil(() => stashes.Count == 2));
        stashes.OpenList();
        stashes.OpenStash(stashes.Items[0]);
        var id = stashes.Shown!.Entry.Id;

        // A stash made in a terminal moves the open one to stash@{1}: the write is refused by commit ID.
        Write(main, "other.txt", "other\n");
        Cli(main, "stash", "push", "--quiet", "--include-untracked", "-m", "From a terminal");
        harness.Finish(harness.Execute(StashCommands.Apply));
        Assert.Equal(GitRepository.StashListChanged, harness.Shell.Operations.Error?.Summary);
        // The refresh after the write re-read the list: the open stash follows its commit and applies now.
        Assert.Equal((StashPage.Detail, id, 1), (stashes.Page, stashes.Shown?.Entry.Id, stashes.Shown?.Entry.Index));
        harness.Finish(harness.Execute(StashCommands.Apply));
        Assert.Equal("Applied “Work in progress”", harness.Shell.Operations.Notice);
    }

    [Fact]
    public void Stash_apply_and_delete_are_disabled_during_a_merge_and_without_changes()
    {
        var main = Repository("blocked");
        Cli(main, "switch", "--quiet", "-c", "side");
        GitSandbox.Commit(main, "README.md", "# side\n", "Side edit");
        Cli(main, "switch", "--quiet", "main");
        GitSandbox.Commit(main, "README.md", "# main\n", "Main edit");
        GitSandbox.TryRun(main, "merge", "--quiet", "side");
        using var harness = new HeaderHarness();
        harness.Open(main);
        var stashes = Stashes(harness);
        Assert.True(harness.Ui.RunUntil(() => stashes.Count == 2));
        stashes.OpenList();
        stashes.OpenStash(stashes.Items[0]);
        foreach (var id in new[] { StashCommands.Stash, StashCommands.Apply, StashCommands.ApplyAndDelete, StashCommands.Delete })
        {
            Assert.False(harness.Shell.Commands[id].IsEnabled, id);
            Assert.Equal("Merge in progress. Finish it first", harness.Shell.Commands[id].Tooltip);
        }

        Cli(main, "merge", "--abort");
        Refresh(harness);
        Assert.True(harness.Shell.Commands[StashCommands.Apply].IsEnabled);
        Assert.True(harness.Shell.Commands[StashCommands.Delete].IsEnabled);
        Assert.Equal("No changes to stash", harness.Shell.Commands[StashCommands.Stash].Tooltip);

        // A write in progress: the usual reason.
        var write = harness.Shell.Operations.Start("Fetching…", Operations.OperationOptions.Write);
        Assert.Equal("Wait for the running Git operation to finish", harness.Shell.Commands[StashCommands.Apply].Tooltip);
        write.Complete();
    }

    // ------------------------------------------------------------------ switching with uncommitted changes

    private static BranchItem Branch(HeaderHarness harness, string name) =>
        harness.Rows(harness.Title.Branches).Single(row => row.Title == name);

    [Fact]
    public void Switching_with_changes_asks_and_Stash_and_switch_starts_the_branch_clean()
    {
        var main = GitSandbox.Init("switchstash");
        Cli(main, "branch", "feature/y");
        Write(main, "README.md", "# work on main\n");
        Write(main, "scratch.txt", "scratch\n");
        using var harness = new HeaderHarness();
        harness.Open(main);

        var run = harness.Execute(RepositoryCommands.SwitchBranch, Branch(harness, "feature/y"));
        var dialog = harness.Dialog<SwitchWithChangesDialog>();
        Assert.Equal("Switch to feature/y with uncommitted changes?", dialog.Title);
        Assert.Equal("2 changed files on main. Stash them so feature/y starts clean, or bring them along if they don't conflict.", dialog.Message);
        Assert.Equal(("Stash and switch", "Bring changes", "Cancel", DialogDefault.Primary), (dialog.PrimaryText, dialog.SecondaryText,
            dialog.CancelText, dialog.Default));
        harness.Accept(dialog);
        harness.Finish(run);
        Assert.Equal("feature/y", Cli(main, "branch", "--show-current"));
        Assert.Equal("", Cli(main, "status", "--porcelain"));
        Assert.Equal("stash@{0}: On main: Before switching to feature/y", Cli(main, "stash", "list"));
        Assert.Equal("Switched to feature/y · changes stashed", harness.Shell.Operations.Notice);
        var stashes = Stashes(harness);
        Assert.Equal((1, 0), (stashes.Count, stashes.FromCurrentBranch));

        // Switching back (a clean checkout: no prompt) shows the reminder; nothing is applied.
        harness.Finish(harness.Execute(RepositoryCommands.SwitchBranch, Branch(harness, "main")));
        Assert.Null(harness.Shell.Dialogs.Current);
        Assert.Equal("main", Cli(main, "branch", "--show-current"));
        Assert.Equal(("1 from this branch", ""), (stashes.RowCaption, Cli(main, "status", "--porcelain")));
    }

    [Fact]
    public void Bring_changes_switches_with_them_and_Cancel_changes_nothing()
    {
        var main = GitSandbox.Init("bring");
        Cli(main, "branch", "feature/z");
        Write(main, "notes.txt", "notes\n");
        using var harness = new HeaderHarness();
        harness.Open(main);

        var run = harness.Execute(RepositoryCommands.SwitchBranch, Branch(harness, "feature/z"));
        harness.Dialog<SwitchWithChangesDialog>().Cancel();
        harness.Finish(run);
        Assert.Equal(("main", "?? notes.txt", ""), (Cli(main, "branch", "--show-current"), Cli(main, "status", "--porcelain"),
            Cli(main, "stash", "list")));

        run = harness.Execute(RepositoryCommands.SwitchBranch, Branch(harness, "feature/z"));
        var dialog = harness.Dialog<SwitchWithChangesDialog>();
        dialog.AcceptSecondary();
        Assert.True(dialog.BringChanges);
        harness.Finish(run);
        Assert.Equal(("feature/z", "?? notes.txt", ""), (Cli(main, "branch", "--show-current"), Cli(main, "status", "--porcelain"),
            Cli(main, "stash", "list")));
        Assert.Equal("Switched to feature/z", harness.Shell.Operations.Notice);
    }

    [Fact]
    public void Bring_changes_that_would_be_overwritten_shows_Git_s_files_and_offers_to_stash()
    {
        var main = GitSandbox.Init("overwrite");
        Cli(main, "switch", "--quiet", "-c", "other");
        GitSandbox.Commit(main, "README.md", "# other\n", "Other readme");
        Cli(main, "switch", "--quiet", "main");
        Write(main, "README.md", "# local edit\n");
        using var harness = new HeaderHarness();
        harness.Open(main);

        var run = harness.Execute(RepositoryCommands.SwitchBranch, Branch(harness, "other"));
        harness.Dialog<SwitchWithChangesDialog>().AcceptSecondary();
        var offer = harness.Dialog<ConfirmationDialog>();
        Assert.Equal(("Git did not switch to other", "README.md", "Stash and switch", false),
            (offer.Title, offer.Target, offer.PrimaryText, offer.IsDestructive));
        Assert.Contains("other would overwrite", offer.Message, StringComparison.Ordinal);
        Assert.Equal("main", Cli(main, "branch", "--show-current"));
        harness.Accept(offer);
        harness.Finish(run);
        Assert.Equal(("other", ""), (Cli(main, "branch", "--show-current"), Cli(main, "status", "--porcelain")));
        Assert.Equal("stash@{0}: On main: Before switching to other", Cli(main, "stash", "list"));
    }

    [Fact]
    public void A_failed_switch_after_stashing_says_the_changes_are_safe_in_the_stash()
    {
        var main = GitSandbox.Init("failswitch");
        Cli(main, "branch", "target");
        Write(main, "README.md", "# local edit\n");
        using var harness = new HeaderHarness();
        harness.Open(main);
        var run = harness.Execute(RepositoryCommands.SwitchBranch, Branch(harness, "target"));
        var dialog = harness.Dialog<SwitchWithChangesDialog>();
        // The branch disappears after the dialog opened: the stash is made, the switch fails.
        Cli(main, "branch", "-D", "target");
        harness.Accept(dialog);
        harness.Finish(run);
        Assert.Equal("main", Cli(main, "branch", "--show-current"));
        Assert.Equal("Git did not switch to target. Your changes are safe in the stash “Before switching to target”.",
            harness.Shell.Operations.Error?.Summary);
        Assert.Equal("stash@{0}: On main: Before switching to target", Cli(main, "stash", "list"));
    }

    [Fact]
    public void A_new_branch_keeps_the_changes_without_asking()
    {
        var main = GitSandbox.Init("newbranch");
        Write(main, "README.md", "# local edit\n");
        using var harness = new HeaderHarness();
        harness.Open(main);
        var run = harness.Execute(RepositoryCommands.NewBranch);
        var create = harness.Dialog<NewBranchDialog>();
        create.Name.Text = "topic";
        harness.Accept(create);
        harness.Finish(run);
        // (The CLI helper trims its output: " M README.md" reads "M README.md".)
        Assert.Equal(("topic", "M README.md", ""), (Cli(main, "branch", "--show-current"), Cli(main, "status", "--porcelain"),
            Cli(main, "stash", "list")));
    }

    // ------------------------------------------------------------------ texts

    [Theory]
    [InlineData(false, true, new string[0], false, "Applied “Fix it”")]
    [InlineData(true, true, new string[0], true, "Applied and deleted “Fix it”")]
    [InlineData(true, false, new string[0], true, "Applied and deleted “Fix it” (staged state not restored)")]
    [InlineData(true, false, new[] { "a.txt", "b.txt" }, false, "Applied with conflicts in 2 files · the stash is kept (staged state not restored)")]
    [InlineData(false, true, new[] { "a.txt" }, false, "Applied with conflicts in 1 file · the stash is kept")]
    [InlineData(true, true, new string[0], false, "Applied “Fix it” · the stash list changed, so the stash was kept")]
    public void Apply_notices_say_what_happened(bool drop, bool indexRestored, string[] conflicts, bool dropped, string expected)
    {
        Assert.Equal(expected, StashActions.ApplyNotice("Fix it", drop, new StashApplyResult(indexRestored, conflicts, dropped)));
    }
}
