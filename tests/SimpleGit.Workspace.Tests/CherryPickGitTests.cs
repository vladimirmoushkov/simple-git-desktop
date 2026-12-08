using SimpleGit.Core;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Workspace.Tests;

/// <summary>
/// Cherry-pick through the real shell view-model and commands over real Git on disposable repositories: History of
/// another branch and its marks, the dialog (order, the left-out commits, -x and its warning, a merge commit's parent,
/// uncommitted changes), and the banner's flows (conflict then continue, skip, abort, an empty commit, a state found at
/// start).
/// </summary>
[Collection("HeaderGit")]
public sealed class CherryPickGitTests
{
    private const string Lines = "a\nb\nc\nd\ne\nf\n";

    private static string Cli(string directory, params string[] args) => GitSandbox.Run(directory, args);

    private static void Write(string checkout, string path, string text) => File.WriteAllText(Path.Combine(checkout, path), text);

    /// <summary>
    /// main: Initial commit, Base (f.txt), then "Log the sensor that timed out" (log.txt), "Retry sensor reads after a
    /// timeout" (edits f.txt line a) and "Add g.txt". feature (checked out, from Base): "Feature edits line a" (conflicts
    /// with the retry).
    /// </summary>
    private static string Repository(string name)
    {
        var checkout = GitSandbox.Init(name);
        GitSandbox.Commit(checkout, "f.txt", Lines, "Base");
        Cli(checkout, "branch", "feature");
        GitSandbox.Commit(checkout, "log.txt", "log the sensor\n", "Log the sensor that timed out");
        GitSandbox.Commit(checkout, "f.txt", "a retry\n" + Lines[2..], "Retry sensor reads after a timeout");
        GitSandbox.Commit(checkout, "g.txt", "g\n", "Add g.txt");
        Cli(checkout, "switch", "--quiet", "feature");
        GitSandbox.Commit(checkout, "f.txt", "a feature\n" + Lines[2..], "Feature edits line a");
        return checkout;
    }

    private static string Id(string checkout, string revision) => Cli(checkout, "rev-parse", revision);

    private static string[] Subjects(string checkout, int count) => Cli(checkout, "log", "--format=%s", $"-{count}").Split('\n');

    private static HistoryWorkflow History(HeaderHarness harness) => harness.Shell.History;

    /// <summary>Shows History of <paramref name="branch"/> and waits for its rows and their marks.</summary>
    private static void ShowBranch(HeaderHarness harness, string branch)
    {
        var history = History(harness);
        harness.Shell.Workspace.SetView(WorkspaceView.History);
        Assert.True(harness.Ui.RunUntil(() => history.Branches.Any(item => item.Name == branch) && !history.IsLoadingCommits),
            "the branches were not read");
        history.ShownBranch = history.Branches.Single(item => item.Name == branch);
        WaitMarks(harness);
    }

    private static void WaitMarks(HeaderHarness harness)
    {
        var history = History(harness);
        Assert.True(harness.Ui.RunUntil(() => !history.IsLoadingCommits && history.Commits.Count > 0 &&
                                               history.Commits.All(row => row.IsMissing || row.IsPresent)), "the marks were not read");
    }

    private static CommitItem Row(HeaderHarness harness, string subject) => History(harness).Commits.Single(row => row.Subject == subject);

    private static void Select(HeaderHarness harness, params string[] subjects)
    {
        var rows = subjects.Select(subject => Row(harness, subject)).ToArray();
        History(harness).SetSelection(rows, rows[^1]);
    }

    [Fact]
    public void History_of_another_branch_marks_what_the_checkout_lacks_and_an_earlier_copy_counts_as_present()
    {
        var checkout = Repository("marks");
        Cli(checkout, "cherry-pick", Id(checkout, "main"));
        using var harness = new HeaderHarness();
        harness.Open(checkout);
        var history = History(harness);
        harness.Shell.Workspace.SetView(WorkspaceView.History);
        Assert.True(harness.Ui.RunUntil(() => history.Branches.Count == 2 && !history.IsLoadingCommits));
        Assert.Equal([("feature", true, "checked out here"), ("main", false, "")],
            history.Branches.Select(branch => (branch.Name, branch.IsCurrent, branch.Caption)));
        Assert.Equal(("feature", false, ""), (history.ShownBranch!.Name, history.IsOtherBranch, history.MarksNote));
        Assert.False(history.CherryPick.Allowed);
        Assert.Equal("Choose another branch in History of… to cherry-pick its commits", history.CherryPick.Reason);

        ShowBranch(harness, "main");

        Assert.Equal(("main", true, "not checked out here", "marks commits that feature does not have"),
            (history.ShownBranch!.Name, history.IsOtherBranch, history.OtherBranchNote, history.MarksNote));
        Assert.Equal([("Add g.txt", false), ("Retry sensor reads after a timeout", true), ("Log the sensor that timed out", true),
            ("Base", false), ("Initial commit", false)], history.Commits.Select(row => (row.Subject, row.IsMissing)));
        Assert.True(Row(harness, "Add g.txt").IsPresent);
        Assert.EndsWith(", not on the checked-out branch", Row(harness, "Log the sensor that timed out").AccessibleName, StringComparison.Ordinal);
        Assert.StartsWith("1–5", history.Summary, StringComparison.Ordinal);

        // Undo and squash need this checkout's own history (and leave the menu); going back clears the marks.
        Assert.Equal("Show this checkout's history to undo a commit", history.Undo.Reason);
        Select(harness, "Retry sensor reads after a timeout", "Log the sensor that timed out");
        Assert.False(harness.Shell.Commands[HistoryCommands.SquashCommits].IsVisible);
        Select(harness, "Log the sensor that timed out");
        Assert.False(harness.Shell.Commands[HistoryCommands.UndoCommit].IsVisible);
        history.ShownBranch = history.Branches[0];
        Assert.True(harness.Ui.RunUntil(() => !history.IsLoadingCommits && history.Commits[0].Subject == "Add g.txt" && !history.IsOtherBranch));
        Assert.All(history.Commits, row => Assert.False(row.IsMissing || row.IsPresent));
    }

    [Fact]
    public void The_dialog_applies_oldest_first_with_x_and_leaves_out_what_is_there()
    {
        var checkout = Repository("happy");
        Cli(checkout, "cherry-pick", Id(checkout, "main"));
        using var harness = new HeaderHarness();
        harness.Open(checkout);
        ShowBranch(harness, "main");
        var history = History(harness);
        // Clicked newest last, an already present commit among them.
        Select(harness, "Log the sensor that timed out", "Add g.txt");
        Assert.True(history.CherryPick.Allowed, history.CherryPick.Reason);
        Assert.Equal("Cherry-pick 1 commit to feature…", harness.Shell.Commands[CherryPickCommands.Start].Label);
        Select(harness, "Add g.txt");
        Assert.Equal((false, "This commit is already on feature"), (history.CherryPick.Allowed, history.CherryPick.Reason));

        Cli(checkout, "reset", "--quiet", "--hard", "HEAD~1");
        harness.Shell.Workspace.Refresh();
        harness.Settle();
        WaitMarks(harness);
        Select(harness, "Add g.txt", "Log the sensor that timed out");
        Assert.Equal("Cherry-pick 2 commits to feature…", harness.Shell.Commands[CherryPickCommands.Start].Label);
        Assert.Equal("Ctrl+Shift+C", harness.Shell.Commands[CherryPickCommands.Start].GestureText?.Replace("⇧⌘", "Ctrl+Shift+", StringComparison.Ordinal));

        var run = harness.Execute(CherryPickCommands.Start);
        var dialog = harness.Dialog<CherryPickDialog>();
        var log = Id(checkout, "main~2");
        var add = Id(checkout, "main");
        Assert.Equal(("Cherry-pick 2 commits to feature", "From main · applied oldest first, each as a new commit"), (dialog.Title, dialog.Subtitle));
        Assert.Equal([(1, "Log the sensor that timed out", log[..8]), (2, "Add g.txt", add[..8])],
            dialog.Commits.Select(commit => (commit.Number, commit.Subject, commit.ShortId)));
        Assert.Equal($"Each new commit ends with “(cherry picked from commit {log[..8]}…)”, so it can be traced back.", dialog.TraceText);
        Assert.Equal(($"git cherry-pick -x {log[..8]} {add[..8]}", "Cherry-pick 2 commits", null, false, "Options"),
            (dialog.CommandLine, dialog.PrimaryText, dialog.SecondaryText, dialog.OptionsExpanded, dialog.OptionsLabel));
        Assert.Equal((false, null), (dialog.HasMerge, dialog.AlreadyThereNote));
        harness.Accept(dialog);
        harness.Finish(run);

        Assert.Equal(["Add g.txt", "Log the sensor that timed out", "Feature edits line a"], Subjects(checkout, 3));
        Assert.EndsWith($"(cherry picked from commit {add})", Cli(checkout, "log", "-1", "--format=%B"));
        Assert.Equal("Cherry-picked 2 commits to feature", harness.Shell.Operations.Notice);
        Assert.False(harness.Shell.CherryPick.IsVisible);
        Assert.Equal("", Cli(checkout, "status", "--porcelain"));

        // The notice's quiet Show button selects the new commits in this checkout's history (History of main is shown now).
        var show = Assert.Single(harness.Shell.Operations.NoticeActions);
        Assert.Equal(("Show", "Select the 2 new commits in History"), (show.Label, show.Tooltip));
        Assert.True(history.IsOtherBranch);
        harness.Shell.Operations.RunNoticeAction(show);
        Assert.Null(harness.Shell.Operations.Notice);
        Assert.True(harness.Ui.RunUntil(() => !history.IsOtherBranch && history.SelectionCount == 2 && !history.IsLoadingCommits));
        Assert.Equal(["Add g.txt", "Log the sensor that timed out"], history.SelectedInListOrder.Select(row => row.Subject));
        Assert.Equal(WorkspaceView.History, harness.Shell.Workspace.View);
    }

    [Fact]
    public void A_commit_already_there_is_named_in_the_dialog_and_left_out()
    {
        var checkout = Repository("leftout");
        Cli(checkout, "cherry-pick", Id(checkout, "main"));
        using var harness = new HeaderHarness();
        harness.Open(checkout);
        ShowBranch(harness, "main");
        Select(harness, "Add g.txt", "Log the sensor that timed out");

        var run = harness.Execute(CherryPickCommands.Start);
        var dialog = harness.Dialog<CherryPickDialog>();
        Assert.Equal(("Cherry-pick 1 commit to feature", "From main · applied as a new commit"), (dialog.Title, dialog.Subtitle));
        Assert.Equal("1 selected commit is already on feature and is left out: “Add g.txt”.", dialog.AlreadyThereNote);
        Assert.Equal(["Log the sensor that timed out"], dialog.Commits.Select(commit => commit.Subject));
        dialog.Cancel();
        harness.Finish(run);
        Assert.Equal("Add g.txt", Subjects(checkout, 1)[0]);
    }

    [Fact]
    public void Turning_x_off_warns_shows_in_the_collapsed_link_and_is_not_remembered()
    {
        var checkout = Repository("nox");
        using var harness = new HeaderHarness();
        harness.Open(checkout);
        ShowBranch(harness, "main");
        Select(harness, "Log the sensor that timed out");

        var run = harness.Execute(CherryPickCommands.Start);
        var dialog = harness.Dialog<CherryPickDialog>();
        Assert.True(dialog.RecordOrigin);
        dialog.OptionsExpanded = true;
        dialog.RecordOrigin = false;
        Assert.True(dialog.ShowRecordWarning);
        Assert.StartsWith("Nothing will link the copies to the originals, so a later merge of main can bring the same change twice",
            dialog.RecordWarning, StringComparison.Ordinal);
        Assert.Equal(("Options", "The new commits will not say where they came from."), (dialog.OptionsLabel, dialog.TraceText));
        dialog.OptionsExpanded = false;
        Assert.Equal("Options (source not recorded)", dialog.OptionsLabel);
        Assert.Equal($"git cherry-pick {Id(checkout, "main~2")[..8]}", dialog.CommandLine);
        harness.Accept(dialog);
        harness.Finish(run);
        Assert.Equal("Log the sensor that timed out", Cli(checkout, "log", "-1", "--format=%B"));

        // The next dialog opens with -x on again.
        WaitMarks(harness);
        Select(harness, "Add g.txt");
        run = harness.Execute(CherryPickCommands.Start);
        var next = harness.Dialog<CherryPickDialog>();
        Assert.Equal((true, false, "Options"), (next.RecordOrigin, next.ShowRecordWarning, next.OptionsLabel));
        Assert.StartsWith("git cherry-pick -x ", next.CommandLine, StringComparison.Ordinal);
        next.Cancel();
        harness.Finish(run);
    }

    [Fact]
    public void Staging_without_a_commit_says_so_on_the_button_and_stages_the_changes()
    {
        var checkout = Repository("nocommit");
        var head = Id(checkout, "HEAD");
        using var harness = new HeaderHarness();
        harness.Open(checkout);
        ShowBranch(harness, "main");
        Select(harness, "Add g.txt", "Log the sensor that timed out");

        var run = harness.Execute(CherryPickCommands.Start);
        var dialog = harness.Dialog<CherryPickDialog>();
        dialog.NoCommit = true;
        Assert.Equal("Stage 2 commits", dialog.PrimaryText);
        Assert.Contains(" --no-commit ", dialog.CommandLine, StringComparison.Ordinal);
        harness.Accept(dialog);
        harness.Finish(run);
        Assert.Equal((head, "A  g.txt\nA  log.txt"), (Id(checkout, "HEAD"), Cli(checkout, "status", "--porcelain")));
        Assert.Equal("Staged the changes to commit", harness.Shell.Operations.Notice);
        Assert.Empty(harness.Shell.Operations.NoticeActions);   // nothing new to show in History
        Assert.False(harness.Shell.CherryPick.IsVisible);
    }

    [Fact]
    public void A_conflict_shows_the_banner_and_the_tools_and_continue_finishes_with_the_original_message()
    {
        var checkout = Repository("conflict");
        using var harness = new HeaderHarness();
        harness.Open(checkout);
        ShowBranch(harness, "main");
        Select(harness, "Add g.txt", "Retry sensor reads after a timeout", "Log the sensor that timed out");
        var retry = Id(checkout, "main~1");

        var run = harness.Execute(CherryPickCommands.Start);
        harness.Accept(harness.Dialog<CherryPickDialog>());
        harness.Finish(run);
        var banner = harness.Shell.CherryPick;
        Assert.True(harness.Ui.RunUntil(() => banner.IsVisible && banner.Conflicts.Count == 1), "the banner did not appear");

        Assert.Equal("Cherry-picking 2 of 3 stopped: 1 file has conflicts", banner.Headline);
        Assert.Equal([(CherryPickStepKind.Applied, $"Log the sensor that timed out · applied as {Id(checkout, "HEAD")[..8]}"),
            (CherryPickStepKind.Stopped, $"Retry sensor reads after a timeout ({retry[..8]})"),
            (CherryPickStepKind.Remaining, "1 more after it")], banner.Steps.Select(step => (step.Kind, step.Text)));
        Assert.Equal((false, "Resolve and stage f.txt first", false), (banner.CanContinue, banner.ContinueReason, banner.SkipIsDefault));
        Assert.Equal($"Commit message: the original's, ending with “(cherry picked from commit {retry[..8]}…)”. Continue commits it.",
            banner.MessageNote);
        Assert.Equal("Cherry-pick stopped: 1 file has conflicts", harness.Shell.Operations.Notice);
        Assert.Equal(WorkspaceView.Changes, harness.Shell.Workspace.View);
        var commands = harness.Shell.Commands;
        Assert.False(commands[CherryPickCommands.Continue].IsEnabled);
        Assert.Equal("Resolve and stage f.txt first", commands[CherryPickCommands.Continue].Tooltip);

        harness.Shell.Changes.Select(harness.Shell.Changes.Unstaged.Single(file => file.IsConflict));
        Assert.Equal(("Use feature's version", $"Use {retry[..8]}'s version", true),
            (commands[CherryPickCommands.UseOurs].Label, commands[CherryPickCommands.UseTheirs].Label, commands[CherryPickCommands.UseTheirs].IsEnabled));
        harness.Finish(harness.Execute(CherryPickCommands.UseTheirs));
        Assert.True(harness.Ui.RunUntil(() => banner.CanContinue), banner.ContinueReason);
        Assert.Equal(("Cherry-picking 2 of 3 stopped: conflicts resolved", "M  f.txt"), (banner.Headline, Cli(checkout, "status", "--porcelain")));
        // Continue commits it: the composer steps aside, so a message typed there cannot replace the original's.
        var composer = harness.Shell.Composer;
        composer.Message = "My own message";
        Assert.Equal((true, false, "Continue the cherry-pick instead: it commits with the original message"),
            (banner.OwnsCommit, composer.CanCommit, composer.CommitBlockedReason));
        Assert.Equal("a retry\n" + Lines[2..], File.ReadAllText(Path.Combine(checkout, "f.txt")).ReplaceLineEndings("\n"));

        harness.Finish(harness.Execute(CherryPickCommands.Continue));
        Assert.True(harness.Ui.RunUntil(() => !banner.IsVisible));
        Assert.Equal(["Add g.txt", "Retry sensor reads after a timeout", "Log the sensor that timed out", "Feature edits line a"],
            Subjects(checkout, 4));
        Assert.Equal($"Retry sensor reads after a timeout\n\n(cherry picked from commit {retry})", Cli(checkout, "log", "-1", "--format=%B", "HEAD~1"));
        Assert.Equal("Cherry-picked 3 commits to feature", harness.Shell.Operations.Notice);
        // Continue counts every commit the sequence made, so Show selects all three.
        Assert.Equal(("Show", "Select the 3 new commits in History"),
            (harness.Shell.Operations.NoticeActions.Single().Label, harness.Shell.Operations.NoticeActions.Single().Tooltip));
        Assert.Equal("", Cli(checkout, "status", "--porcelain"));
        Assert.False(banner.OwnsCommit);
    }

    [Fact]
    public void Skip_leaves_the_stopped_commit_out_and_abort_returns_the_branch_after_confirming()
    {
        var checkout = Repository("skipabort");
        var original = Id(checkout, "HEAD");
        using var harness = new HeaderHarness();
        harness.Open(checkout);
        ShowBranch(harness, "main");
        var banner = harness.Shell.CherryPick;

        Select(harness, "Retry sensor reads after a timeout", "Add g.txt");
        var run = harness.Execute(CherryPickCommands.Start);
        harness.Accept(harness.Dialog<CherryPickDialog>());
        harness.Finish(run);
        Assert.True(harness.Ui.RunUntil(() => banner.IsVisible && banner.Conflicts.Count == 1));
        harness.Finish(harness.Execute(CherryPickCommands.Skip));
        Assert.True(harness.Ui.RunUntil(() => !banner.IsVisible));
        Assert.Equal(["Add g.txt", "Feature edits line a"], Subjects(checkout, 2));
        Assert.Equal("Cherry-picked 1 commit to feature", harness.Shell.Operations.Notice);
        Assert.Equal("Select the new commit in History", harness.Shell.Operations.NoticeActions.Single().Tooltip);

        Cli(checkout, "reset", "--quiet", "--hard", original);
        harness.Shell.Workspace.Refresh();
        harness.Settle();
        ShowBranch(harness, "main");
        Select(harness, "Log the sensor that timed out", "Retry sensor reads after a timeout");
        run = harness.Execute(CherryPickCommands.Start);
        harness.Accept(harness.Dialog<CherryPickDialog>());
        harness.Finish(run);
        Assert.True(harness.Ui.RunUntil(() => banner.IsVisible && banner.Conflicts.Count == 1));
        run = harness.Execute(CherryPickCommands.Abort);
        var confirm = harness.Dialog<ConfirmationDialog>();
        Assert.Equal(("Abort the cherry-pick?", "Abort cherry-pick", true, DialogDefault.Cancel), (confirm.Title, confirm.PrimaryText,
            confirm.IsDestructive, confirm.Default));
        Assert.Equal("This returns feature to where it was before the cherry-pick: the 1 commit it applied and any conflict resolution are removed.",
            confirm.Message);
        harness.Accept(confirm);
        harness.Finish(run);
        Assert.True(harness.Ui.RunUntil(() => !banner.IsVisible));
        Assert.Equal((original, ""), (Id(checkout, "HEAD"), Cli(checkout, "status", "--porcelain")));
        Assert.Equal("Cherry-pick aborted · feature is back where it was", harness.Shell.Operations.Notice);
    }

    [Fact]
    public void A_cherry_pick_found_at_start_shows_the_banner_and_an_empty_commit_offers_skip()
    {
        var checkout = Repository("found");
        var log = Id(checkout, "main~2");
        Cli(checkout, "cherry-pick", log);
        // Started in a terminal: the same change again stops as empty ("The previous cherry-pick is now empty").
        Assert.NotEqual(0, GitSandbox.TryRun(checkout, "cherry-pick", log, Id(checkout, "main")).Code);
        using var harness = new HeaderHarness();
        harness.Open(checkout);
        var banner = harness.Shell.CherryPick;
        Assert.True(harness.Ui.RunUntil(() => banner.IsVisible), "the banner did not appear for the state found at start");

        Assert.Equal(("Cherry-picking 1 of 2 stopped: feature already has this change", true, true, false), (banner.Headline, banner.IsEmpty,
            banner.SkipIsDefault, banner.CanContinue));
        Assert.Equal("Nothing is left to commit: feature already has this change, so the copy would be empty. Skip it to go on.", banner.Explanation);
        Assert.Equal("Nothing to commit: feature already has this change. Skip this commit instead", harness.Shell.Commands[CherryPickCommands.Continue].Tooltip);
        Assert.Null(banner.MessageNote);
        // History can't start another cherry-pick meanwhile.
        ShowBranchNoMarksWait(harness, "main");
        Select(harness, "Retry sensor reads after a timeout");
        Assert.Equal("Finish the cherry-pick in progress first", History(harness).CherryPick.Reason);

        harness.Finish(harness.Execute(CherryPickCommands.Skip));
        Assert.True(harness.Ui.RunUntil(() => !banner.IsVisible));
        Assert.Equal(["Add g.txt", "Log the sensor that timed out"], Subjects(checkout, 2));
    }

    private static void ShowBranchNoMarksWait(HeaderHarness harness, string branch)
    {
        var history = History(harness);
        harness.Shell.Workspace.SetView(WorkspaceView.History);
        Assert.True(harness.Ui.RunUntil(() => history.Branches.Any(item => item.Name == branch) && !history.IsLoadingCommits));
        history.ShownBranch = history.Branches.Single(item => item.Name == branch);
        Assert.True(harness.Ui.RunUntil(() => !history.IsLoadingCommits && history.IsOtherBranch && history.Commits.Count > 0));
    }

    [Fact]
    public void A_merge_commit_is_picked_against_the_parent_chosen_and_names_the_parents()
    {
        var checkout = Repository("merge");
        Cli(checkout, "switch", "--quiet", "-c", "side", "main~3");
        GitSandbox.Commit(checkout, "side.txt", "side\n", "Side work");
        Cli(checkout, "switch", "--quiet", "main");
        Cli(checkout, "merge", "--quiet", "--no-ff", "-m", "Merge side", "side");
        Cli(checkout, "switch", "--quiet", "feature");
        using var harness = new HeaderHarness();
        harness.Open(checkout);
        ShowBranch(harness, "main");
        Select(harness, "Merge side");

        var run = harness.Execute(CherryPickCommands.Start);
        var dialog = harness.Dialog<CherryPickDialog>();
        Assert.True(dialog.HasMerge);
        Assert.True(harness.Ui.RunUntil(() => dialog.ParentChoices.Count == 2 && dialog.ParentChoices[0].Label.EndsWith("Add g.txt", StringComparison.Ordinal)),
            string.Join(" | ", dialog.ParentChoices.Select(choice => choice.Label)));
        Assert.Equal(["Parent 1 (mainline) · Add g.txt", "Parent 2 · Side work"], dialog.ParentChoices.Select(choice => choice.Label));
        Assert.Equal(1, dialog.SelectedParent!.Number);
        Assert.Contains(" -x -m 1 ", dialog.CommandLine, StringComparison.Ordinal);
        harness.Accept(dialog);
        harness.Finish(run);
        Assert.Equal("Merge side", Subjects(checkout, 1)[0]);
        Assert.True(File.Exists(Path.Combine(checkout, "side.txt")));
        Assert.Single(Cli(checkout, "log", "-1", "--format=%P").Split(' '));
    }

    [Fact]
    public void Parent_two_with_ordinary_commits_is_refused_in_the_dialog()
    {
        var merge = new Commit(new string('a', 40), [new string('b', 40), new string('c', 40)], "Sam Lee", "2026-01-05T09:00:00+00:00", "Merge side");
        var plain = new Commit(new string('d', 40), [new string('b', 40)], "Sam Lee", "2026-01-05T09:00:00+00:00", "Plain");
        var dialog = new CherryPickDialog(new CherryPickPlan([plain, merge], [], "main", "feature", new string('e', 40)));
        Assert.True(dialog.CanAccept);
        dialog.SelectedParent = dialog.ParentChoices[1];
        Assert.False(dialog.CanAccept);
        Assert.Equal("Parent 2 applies to every commit, and not every selected commit has one. Cherry-pick the merge commit on its own.",
            dialog.ParentProblem);
        Assert.Equal($"git cherry-pick -x -m 2 dddddddd aaaaaaaa", dialog.CommandLine);
    }

    [Fact]
    public void Uncommitted_changes_are_stashed_first_or_kept_and_staged_ones_must_be_stashed()
    {
        var checkout = Repository("dirty");
        Write(checkout, "README.md", "# work in progress\n");
        using var harness = new HeaderHarness();
        harness.Open(checkout);
        ShowBranch(harness, "main");
        Select(harness, "Log the sensor that timed out");

        var run = harness.Execute(CherryPickCommands.Start);
        var dialog = harness.Dialog<CherryPickDialog>();
        Assert.Equal(("Stash and cherry-pick 1 commit", "Keep changes", DialogDefault.Primary), (dialog.PrimaryText, dialog.SecondaryText, dialog.Default));
        Assert.Equal("1 changed file uncommitted on feature. Stash it so the cherry-pick starts clean, or keep it if the commits don't touch it.",
            dialog.ChangesNote);
        harness.Accept(dialog);
        harness.Finish(run);
        Assert.Equal(("Log the sensor that timed out", "", "stash@{0}: On feature: Before cherry-picking 1 commit from main"),
            (Subjects(checkout, 1)[0], Cli(checkout, "status", "--porcelain"), Cli(checkout, "stash", "list")));
        Assert.Equal("Cherry-picked 1 commit to feature · changes stashed", harness.Shell.Operations.Notice);

        // Kept: a change the commit doesn't touch stays where it is.
        Write(checkout, "README.md", "# more work\n");
        harness.Shell.Workspace.Refresh();
        harness.Settle();
        WaitMarks(harness);
        Select(harness, "Add g.txt");
        run = harness.Execute(CherryPickCommands.Start);
        dialog = harness.Dialog<CherryPickDialog>();
        dialog.AcceptSecondary();
        Assert.False(dialog.StashFirst);
        harness.Finish(run);
        Assert.Equal(("Add g.txt", "M README.md"), (Subjects(checkout, 1)[0], Cli(checkout, "status", "--porcelain")));

        // Staged changes: Git refuses over them, so there is no "Keep changes".
        Cli(checkout, "add", "README.md");
        harness.Shell.Workspace.Refresh();
        harness.Settle();
        WaitMarks(harness);
        Select(harness, "Retry sensor reads after a timeout");
        run = harness.Execute(CherryPickCommands.Start);
        dialog = harness.Dialog<CherryPickDialog>();
        Assert.Equal((false, null), (dialog.CanKeepChanges, dialog.SecondaryText));
        Assert.Equal("1 changed file uncommitted on feature, staged. Git cherry-picks only over a clean index, so it is stashed first.",
            dialog.ChangesNote);
        dialog.NoCommit = true;
        Assert.Equal((true, "Keep changes"), (dialog.CanKeepChanges, dialog.SecondaryText));
        dialog.Cancel();
        harness.Finish(run);
    }

    [Fact]
    public void An_untracked_file_in_the_way_offers_the_stash()
    {
        var checkout = Repository("untracked");
        using var harness = new HeaderHarness();
        harness.Open(checkout);
        ShowBranch(harness, "main");
        Select(harness, "Add g.txt");
        // Created after the dialog read the status: Git finds it in the way.
        var run = harness.Execute(CherryPickCommands.Start);
        var dialog = harness.Dialog<CherryPickDialog>();
        Write(checkout, "g.txt", "mine\n");
        harness.Accept(dialog);
        var offer = harness.Dialog<ConfirmationDialog>();
        Assert.Equal(("Git did not cherry-pick to feature", "g.txt", "Stash and cherry-pick"), (offer.Title, offer.Target, offer.PrimaryText));
        harness.Accept(offer);
        harness.Finish(run);
        Assert.Equal(("Add g.txt", "g\n"), (Subjects(checkout, 1)[0], File.ReadAllText(Path.Combine(checkout, "g.txt")).ReplaceLineEndings("\n")));
        Assert.Equal("stash@{0}: On feature: Before cherry-picking 1 commit from main", Cli(checkout, "stash", "list"));
        Assert.False(harness.Shell.CherryPick.IsVisible);
    }
}
