namespace SimpleGit.Core.Tests;

/// <summary>
/// Cherry-pick against Git: start (oldest first, -x by default), the stops Git makes (conflicts, an empty commit, a merge
/// without a parent, local changes in the way), continue, skip and abort, the state read from Git's files (also for a run
/// started in a terminal), the commits HEAD lacks (patch IDs count), and the branch tips.
/// </summary>
public sealed class CherryPickTests
{
    private static async Task<(GitRepository Core, RepositoryLocation Location)> OpenAsync(string repo)
    {
        var core = await TestEnvironment.CoreAsync();
        return (core, await core.OpenAsync(repo));
    }

    private static string Git(string repo, params string[] args) => Sandbox.Run(repo, args).Trim();

    private static string Status(string repo) => Sandbox.Run(repo, "status", "--porcelain=v1", "--untracked-files=all").Trim();

    private static bool InProgress(string repo) =>
        File.Exists(Path.Combine(repo, ".git", "CHERRY_PICK_HEAD")) || Directory.Exists(Path.Combine(repo, ".git", "sequencer"));

    private const string Lines = "a\nb\nc\nd\ne\nf\n";

    /// <summary>
    /// main: base (f.txt, lines a to f), then "Main edits line a". feature (from base): "Add line d" appends a line (clean
    /// on main, and far enough from line a that a copy has the same patch ID), "Edit line a" (conflicts with main),
    /// "Add g.txt" (clean). Returns the three feature commits, oldest first.
    /// </summary>
    private static (string AddD, string EditA, string AddG) Diverged(Sandbox sandbox, string repo)
    {
        sandbox.Write(repo, "f.txt", Lines);
        sandbox.Commit(repo, "Base");
        Git(repo, "switch", "--quiet", "-c", "feature");
        sandbox.Write(repo, "f.txt", Lines + "z\n");
        var addD = sandbox.Commit(repo, "Add line d");
        sandbox.Write(repo, "f.txt", "a feature\n" + Lines[2..] + "z\n");
        var editA = sandbox.Commit(repo, "Edit line a");
        sandbox.Write(repo, "g.txt", "g\n");
        var addG = sandbox.Commit(repo, "Add g.txt");
        Git(repo, "switch", "--quiet", "main");
        sandbox.Write(repo, "f.txt", "a main\n" + Lines[2..]);
        sandbox.Commit(repo, "Main edits line a");
        return (addD, editA, addG);
    }

    [Fact]
    public void Options_become_Git_arguments_in_the_order_the_dialog_shows()
    {
        Assert.Equal(["-x"], CherryPickOptions.Default.Arguments);
        Assert.Equal(["-x", "-m", "1", "--no-commit"], new CherryPickOptions(NoCommit: true, Mainline: 1).Arguments);
        Assert.Empty(new CherryPickOptions(RecordOrigin: false).Arguments);
    }

    [Fact]
    public async Task Commits_are_applied_in_the_order_given_each_recording_where_it_came_from()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        var (addD, _, addG) = Diverged(sandbox, repo);
        var (core, location) = await OpenAsync(repo);
        using var _ = core;

        var result = await core.CherryPickAsync(location, [addD, addG], CherryPickOptions.Default);

        Assert.True(result.Completed);
        Assert.Equal(["Add g.txt", "Add line d", "Main edits line a"], Git(repo, "log", "--format=%s", "-3").Split('\n'));
        Assert.Equal(Git(repo, "rev-list", "--reverse", "HEAD~2..HEAD").Split('\n'), result.Created);
        Assert.EndsWith($"(cherry picked from commit {addG})", Git(repo, "log", "-1", "--format=%B"));
        Assert.EndsWith($"(cherry picked from commit {addD})", Git(repo, "log", "-1", "--format=%B", "HEAD~1"));
        Assert.Equal("", Status(repo));
        Assert.False(InProgress(repo));
        Assert.Null(await core.ReadCherryPickStateAsync(location));
    }

    [Fact]
    public async Task Without_record_origin_the_message_is_the_original()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        var (addD, _, _) = Diverged(sandbox, repo);
        var (core, location) = await OpenAsync(repo);
        using var _ = core;

        Assert.True((await core.CherryPickAsync(location, [addD], new CherryPickOptions(RecordOrigin: false))).Completed);
        Assert.Equal("Add line d", Git(repo, "log", "-1", "--format=%B"));
    }

    [Fact]
    public async Task No_commit_stages_the_changes_of_every_commit_and_leaves_nothing_in_progress()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        var (addD, _, addG) = Diverged(sandbox, repo);
        var (core, location) = await OpenAsync(repo);
        using var _ = core;
        var head = Git(repo, "rev-parse", "HEAD");

        Assert.True((await core.CherryPickAsync(location, [addD, addG], new CherryPickOptions(NoCommit: true))).Completed);
        Assert.Equal(head, Git(repo, "rev-parse", "HEAD"));
        Assert.Equal("M  f.txt\nA  g.txt", Status(repo));
        Assert.False(InProgress(repo));
    }

    [Fact]
    public async Task A_conflict_stops_on_its_commit_and_continue_commits_the_resolution_with_the_original_message()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        var (addD, editA, addG) = Diverged(sandbox, repo);
        var original = Git(repo, "rev-parse", "HEAD");
        var (core, location) = await OpenAsync(repo);
        using var _ = core;

        var result = await core.CherryPickAsync(location, [addD, editA, addG], CherryPickOptions.Default);

        Assert.False(result.Completed);
        Assert.Equal(CherryPickStop.Conflicts, result.Stop);
        Assert.Equal(["f.txt"], result.ConflictedPaths);
        Assert.Contains("could not apply", result.Message, StringComparison.Ordinal);
        var state = result.State!;
        Assert.Equal((editA, editA, "Edit line a"), (state.PickHead, state.Current!.Id, state.Current!.Subject));
        Assert.Equal((original, true, 2, 3), (state.OriginalHead, state.RecordOrigin, state.Position, state.Total));
        Assert.Equal(["Add line d"], state.Applied.Select(commit => commit.Subject));
        Assert.Equal([("Add g.txt", true)], state.Remaining.Select(step => (step.Subject, addG.StartsWith(step.Id, StringComparison.Ordinal))));
        Assert.Equal(GitRepository.CherryPickInProgress, (await core.GetStatusAsync(location)).Operation);
        var read = (await core.ReadCherryPickStateAsync(location))!;
        Assert.Equal((editA, 2, 3, original), (read.PickHead, read.Position, read.Total, read.OriginalHead));

        sandbox.Write(repo, "f.txt", "a main and feature\n" + Lines[2..] + "z\n");
        Git(repo, "add", "f.txt");
        var continued = await core.ContinueCherryPickAsync(location);

        Assert.True(continued.Completed, continued.Message);
        Assert.Equal(Git(repo, "rev-list", "--reverse", $"{original}..HEAD").Split('\n'), continued.Created);
        Assert.Equal(3, continued.Created.Count);
        Assert.Equal(["Add g.txt", "Edit line a", "Add line d", "Main edits line a"], Git(repo, "log", "--format=%s", "-4").Split('\n'));
        Assert.Equal($"Edit line a\n\n(cherry picked from commit {editA})", Git(repo, "log", "-1", "--format=%B", "HEAD~1"));
        Assert.Equal("a main and feature\n" + Lines[2..] + "z\n", File.ReadAllText(Path.Combine(repo, "f.txt")).ReplaceLineEndings("\n"));
        Assert.Equal("", Status(repo));
        Assert.False(InProgress(repo));
    }

    [Fact]
    public async Task Continue_with_conflicts_left_fails_and_keeps_the_state()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        var (_, editA, _) = Diverged(sandbox, repo);
        var (core, location) = await OpenAsync(repo);
        using var _ = core;
        Assert.Equal(CherryPickStop.Conflicts, (await core.CherryPickAsync(location, [editA], CherryPickOptions.Default)).Stop);

        await Assert.ThrowsAsync<GitException>(() => core.ContinueCherryPickAsync(location));
        Assert.Equal(editA, (await core.ReadCherryPickStateAsync(location))!.PickHead);
    }

    [Fact]
    public async Task Skip_drops_the_stopped_commit_and_picks_the_rest()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        var (addD, editA, addG) = Diverged(sandbox, repo);
        var (core, location) = await OpenAsync(repo);
        using var _ = core;
        Assert.Equal(CherryPickStop.Conflicts, (await core.CherryPickAsync(location, [addD, editA, addG], CherryPickOptions.Default)).Stop);

        var skipped = await core.SkipCherryPickAsync(location);

        Assert.True(skipped.Completed, skipped.Message);
        Assert.Equal(["Add g.txt", "Add line d", "Main edits line a"], Git(repo, "log", "--format=%s", "-3").Split('\n'));
        Assert.Equal("", Status(repo));
        Assert.False(InProgress(repo));
    }

    [Fact]
    public async Task Abort_returns_the_branch_to_where_it_was()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        var (addD, editA, addG) = Diverged(sandbox, repo);
        var original = Git(repo, "rev-parse", "HEAD");
        var (core, location) = await OpenAsync(repo);
        using var _ = core;
        Assert.Equal(CherryPickStop.Conflicts, (await core.CherryPickAsync(location, [addD, editA, addG], CherryPickOptions.Default)).Stop);

        await core.AbortCherryPickAsync(location);

        Assert.Equal(original, Git(repo, "rev-parse", "HEAD"));
        Assert.Equal("", Status(repo));
        Assert.False(InProgress(repo));
        await Assert.ThrowsAsync<GitException>(() => core.SkipCherryPickAsync(location));
    }

    [Fact]
    public async Task A_commit_whose_change_is_already_there_stops_as_empty_and_skip_goes_on()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        var (addD, _, addG) = Diverged(sandbox, repo);
        var (core, location) = await OpenAsync(repo);
        using var _ = core;
        Assert.True((await core.CherryPickAsync(location, [addD], CherryPickOptions.Default)).Completed);

        // The same change again, then one that still applies: Git stops on the first ("is now empty").
        var result = await core.CherryPickAsync(location, [addD, addG], CherryPickOptions.Default);

        Assert.Equal(CherryPickStop.Empty, result.Stop);
        Assert.Contains("The previous cherry-pick is now empty", result.Message, StringComparison.Ordinal);
        Assert.Equal((addD, 1, 2), (result.State!.PickHead, result.State.Position, result.State.Total));
        Assert.True((await core.SkipCherryPickAsync(location)).Completed);
        Assert.Equal(["Add g.txt", "Add line d", "Main edits line a"], Git(repo, "log", "--format=%s", "-3").Split('\n'));
        Assert.False(InProgress(repo));
    }

    /// <summary>other: "Other work", then a merge of side ("Side work"), then "Add y.txt".</summary>
    private static (string Merge, string AddY) WithMerge(Sandbox sandbox, string repo)
    {
        sandbox.Write(repo, "base.txt", "base\n");
        sandbox.Commit(repo, "Base");
        Git(repo, "switch", "--quiet", "-c", "side");
        sandbox.Write(repo, "side.txt", "side\n");
        sandbox.Commit(repo, "Side work");
        Git(repo, "switch", "--quiet", "-c", "other", "main");
        sandbox.Write(repo, "other.txt", "other\n");
        sandbox.Commit(repo, "Other work");
        Git(repo, "merge", "--quiet", "--no-ff", "-m", "Merge side", "side");
        var merge = Git(repo, "rev-parse", "HEAD");
        sandbox.Write(repo, "y.txt", "y\n");
        var addY = sandbox.Commit(repo, "Add y.txt");
        Git(repo, "switch", "--quiet", "main");
        return (merge, addY);
    }

    [Fact]
    public async Task A_merge_commit_is_applied_against_the_chosen_parent_also_beside_an_ordinary_commit()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        var (merge, addY) = WithMerge(sandbox, repo);
        var (core, location) = await OpenAsync(repo);
        using var _ = core;

        var result = await core.CherryPickAsync(location, [merge, addY], new CherryPickOptions(Mainline: 1));

        Assert.True(result.Completed, result.Message);
        Assert.Equal(["Add y.txt", "Merge side", "Base"], Git(repo, "log", "--format=%s", "-3").Split('\n'));
        // Against parent 1 the merge brings side's change; the copy is an ordinary commit.
        Assert.True(File.Exists(Path.Combine(repo, "side.txt")));
        Assert.Single(Git(repo, "log", "-1", "--format=%P", "HEAD~1").Split(' '));
    }

    [Fact]
    public async Task A_merge_commit_without_a_parent_is_refused_and_leaves_nothing_in_progress()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        var (merge, addY) = WithMerge(sandbox, repo);
        var head = Git(repo, "rev-parse", "HEAD");
        var (core, location) = await OpenAsync(repo);
        using var _ = core;

        var single = await Assert.ThrowsAsync<GitException>(() => core.CherryPickAsync(location, [merge], CherryPickOptions.Default));
        Assert.Contains("is a merge but no -m option was given", single.Message, StringComparison.Ordinal);
        // First in a sequence: Git refuses before the first commit and leaves an empty sequence, which Core removes.
        var first = await Assert.ThrowsAsync<GitException>(() => core.CherryPickAsync(location, [merge, addY], CherryPickOptions.Default));
        Assert.Contains("is a merge but no -m option was given", first.Message, StringComparison.Ordinal);
        Assert.Equal((head, false), (Git(repo, "rev-parse", "HEAD"), InProgress(repo)));
        Assert.Null((await core.GetStatusAsync(location)).Operation);
    }

    [Fact]
    public async Task A_sequence_that_stops_before_a_merge_without_a_parent_is_read_as_in_progress_and_skip_goes_on()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        var (merge, addY) = WithMerge(sandbox, repo);
        var head = Git(repo, "rev-parse", "HEAD");
        var (core, location) = await OpenAsync(repo);
        using var _ = core;
        var otherWork = Git(repo, "rev-parse", "other~2");

        var result = await core.CherryPickAsync(location, [otherWork, merge, addY], CherryPickOptions.Default);

        Assert.Equal(CherryPickStop.Other, result.Stop);
        Assert.Contains("is a merge but no -m option was given", result.Message, StringComparison.Ordinal);
        var state = result.State!;
        Assert.Equal((null, merge, head), (state.PickHead, state.Current!.Id, state.OriginalHead));
        Assert.Equal("Other work", Assert.Single(state.Applied).Subject);
        Assert.Equal((2, 3), (state.Position, state.Total));
        Assert.Equal(GitRepository.CherryPickInProgress, (await core.GetStatusAsync(location)).Operation);

        Assert.True((await core.SkipCherryPickAsync(location)).Completed);
        Assert.Equal(["Add y.txt", "Other work", "Base"], Git(repo, "log", "--format=%s", "-3").Split('\n'));
    }

    [Fact]
    public async Task Staged_changes_refuse_the_start_and_stay_as_they_were()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        var (addD, _, addG) = Diverged(sandbox, repo);
        sandbox.Write(repo, "staged.txt", "staged\n");
        Git(repo, "add", "staged.txt");
        var head = Git(repo, "rev-parse", "HEAD");
        var (core, location) = await OpenAsync(repo);
        using var _ = core;

        var refused = await Assert.ThrowsAsync<GitException>(() => core.CherryPickAsync(location, [addD, addG], CherryPickOptions.Default));

        Assert.Contains("your local changes would be overwritten by cherry-pick", refused.Message, StringComparison.Ordinal);
        Assert.Equal((head, "A  staged.txt", false), (Git(repo, "rev-parse", "HEAD"), Status(repo), InProgress(repo)));
    }

    [Fact]
    public async Task An_untracked_file_in_the_way_refuses_the_start_and_names_it()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        var (_, _, addG) = Diverged(sandbox, repo);
        sandbox.Write(repo, "g.txt", "mine\n");
        var (core, location) = await OpenAsync(repo);
        using var _ = core;

        var refused = await Assert.ThrowsAsync<GitException>(() => core.CherryPickAsync(location, [addG], CherryPickOptions.Default));

        Assert.Contains("would be overwritten", refused.Message, StringComparison.Ordinal);
        Assert.Contains("\tg.txt", refused.Message, StringComparison.Ordinal);
        Assert.Equal(("?? g.txt", "mine\n"), (Status(repo), File.ReadAllText(Path.Combine(repo, "g.txt")).ReplaceLineEndings("\n")));
        Assert.False(InProgress(repo));
    }

    [Fact]
    public async Task A_cherry_pick_started_in_a_terminal_is_read_from_its_state_files()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        var (addD, editA, addG) = Diverged(sandbox, repo);
        var (core, location) = await OpenAsync(repo);
        using var _ = core;
        Assert.Null(await core.ReadCherryPickStateAsync(location));

        // Single commit: no sequencer, only CHERRY_PICK_HEAD (and MERGE_MSG with the -x line).
        Assert.ThrowsAny<InvalidOperationException>(() => Sandbox.Run(repo, "cherry-pick", "-x", editA));
        var single = (await core.ReadCherryPickStateAsync(location))!;
        Assert.Equal((editA, "Edit line a", false, true, 1, 1), (single.PickHead, single.Current!.Subject, single.IsSequence,
            single.RecordOrigin, single.Position, single.Total));
        Git(repo, "cherry-pick", "--abort");

        // Without -x, a sequence: the options file says so.
        Assert.ThrowsAny<InvalidOperationException>(() => Sandbox.Run(repo, "cherry-pick", addD, editA, addG));
        var sequence = (await core.ReadCherryPickStateAsync(location))!;
        Assert.Equal((editA, true, false, 2, 3), (sequence.PickHead, sequence.IsSequence, sequence.RecordOrigin, sequence.Position, sequence.Total));
        await core.AbortCherryPickAsync(location);
        Assert.Null(await core.ReadCherryPickStateAsync(location));
    }

    [Fact]
    public async Task A_revert_is_not_a_cherry_pick()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "f.txt", "one\n");
        sandbox.Commit(repo, "One");
        sandbox.Write(repo, "f.txt", "two\n");
        var two = sandbox.Commit(repo, "Two");
        sandbox.Write(repo, "f.txt", "three\n");
        var three = sandbox.Commit(repo, "Three");
        var (core, location) = await OpenAsync(repo);
        using var _ = core;

        // Reverting "Two" under "Three" conflicts and leaves REVERT_HEAD and a revert sequence.
        Assert.ThrowsAny<InvalidOperationException>(() => Sandbox.Run(repo, "revert", "--no-edit", two, three));
        Assert.Null(await core.ReadCherryPickStateAsync(location));
        Assert.Equal("Revert in progress", (await core.GetStatusAsync(location)).Operation);
        Git(repo, "revert", "--abort");
    }

    [Fact]
    public async Task Missing_commits_leave_out_those_HEAD_has_also_as_an_earlier_cherry_pick()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        var (addD, editA, addG) = Diverged(sandbox, repo);
        var (core, location) = await OpenAsync(repo);
        using var _ = core;
        Assert.True((await core.CherryPickAsync(location, [addD], CherryPickOptions.Default)).Completed);
        var head = Git(repo, "rev-parse", "HEAD");
        var tip = Git(repo, "rev-parse", "feature");

        var missing = await core.ListMissingCommitsAsync(location, head, tip);

        Assert.True(missing.Complete);
        Assert.Equal(new HashSet<string> { editA, addG }, missing.Missing.ToHashSet());
        Assert.Empty((await core.ListMissingCommitsAsync(location, head, head)).Missing);
        // Without a HEAD every commit of the tip is missing (the base included).
        Assert.Equal(4, (await core.ListMissingCommitsAsync(location, null, tip)).Missing.Count);
    }

    [Fact]
    public async Task Taking_a_side_resolves_and_stages_the_path_and_a_deleted_side_stages_the_deletion()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        var (_, editA, _) = Diverged(sandbox, repo);
        Git(repo, "switch", "--quiet", "-c", "remover", "feature~2");
        Git(repo, "rm", "--quiet", "f.txt");
        var removal = sandbox.Commit(repo, "Remove f.txt");
        Git(repo, "switch", "--quiet", "main");
        var (core, location) = await OpenAsync(repo);
        using var _ = core;

        Assert.Equal(CherryPickStop.Conflicts, (await core.CherryPickAsync(location, [editA], CherryPickOptions.Default)).Stop);
        await core.TakeConflictSideAsync(location, "f.txt", ConflictSide.Theirs);
        Assert.Equal(("M  f.txt", "a feature\n" + Lines[2..] + "z\n"), (Status(repo),
            File.ReadAllText(Path.Combine(repo, "f.txt")).ReplaceLineEndings("\n")));
        await core.AbortCherryPickAsync(location);

        // Deleted on the picked side, modified here: keeping this side keeps main's file (the commit becomes empty) and
        // taking the picked side's version deletes it.
        Assert.Equal(CherryPickStop.Conflicts, (await core.CherryPickAsync(location, [removal], CherryPickOptions.Default)).Stop);
        await core.TakeConflictSideAsync(location, "f.txt", ConflictSide.Ours);
        Assert.Equal(("", true), (Status(repo), File.Exists(Path.Combine(repo, "f.txt"))));
        await core.AbortCherryPickAsync(location);
        Assert.Equal(CherryPickStop.Conflicts, (await core.CherryPickAsync(location, [removal], CherryPickOptions.Default)).Stop);
        await core.TakeConflictSideAsync(location, "f.txt", ConflictSide.Theirs);
        Assert.Equal(("D  f.txt", false), (Status(repo), File.Exists(Path.Combine(repo, "f.txt"))));
        await Assert.ThrowsAsync<GitException>(() => core.TakeConflictSideAsync(location, "f.txt", ConflictSide.Ours));
    }

    [Fact]
    public async Task Branch_tips_list_local_branches_first_and_leave_out_symbolic_references()
    {
        using var sandbox = new Sandbox();
        var origin = sandbox.Init("origin");
        sandbox.Write(origin, "a.txt", "a\n");
        var first = sandbox.Commit(origin, "First");
        Git(origin, "branch", "release");
        var clone = sandbox.Path("clone");
        Git(sandbox.Root, "clone", "--quiet", origin, clone);
        Git(clone, "switch", "--quiet", "-c", "topic");
        var (core, location) = await OpenAsync(clone);
        using var _ = core;

        var tips = await core.ListBranchTipsAsync(location);

        Assert.Equal([("main", false), ("topic", false), ("origin/main", true), ("origin/release", true)],
            tips.Select(tip => (tip.Name, tip.IsRemote)));
        Assert.All(tips, tip => Assert.Equal(first, tip.Tip));
        Assert.Equal(Path.GetFullPath(clone), tips.Single(tip => tip.Name == "topic").WorktreePath);
        Assert.Equal("refs/remotes/origin/release", tips[^1].Reference);
    }
}
