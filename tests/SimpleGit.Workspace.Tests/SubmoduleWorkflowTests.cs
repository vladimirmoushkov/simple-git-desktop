using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Workspace.Tests;

/// <summary>
/// Submodules as sub-repositories, against real Git: the Changes rows (what can be staged), the detail shown instead of
/// Git's "Subproject commit" diff, the Submodules list and its on-demand reads, opening a submodule and going back, and
/// the writes (initialize, check out the recorded or the latest commit, stage the new commit), each checked with the CLI.
/// </summary>
public sealed class SubmoduleWorkflowTests
{
    /// <summary>
    /// "platform" with four submodules cloned from local upstreams by <c>git submodule add</c>: libs/web three commits
    /// ahead on main (not pushed), libs/api with a modified and an untracked file, libs/infra at its recorded commit, and
    /// tools/lint not initialized. README.md is modified in the superproject.
    /// </summary>
    private sealed record Fixture(string Super, string Upstreams)
    {
        public string Web => Path.Combine(Super, "libs", "web");
        public string Api => Path.Combine(Super, "libs", "api");
        public string Lint => Path.Combine(Super, "tools", "lint");
    }

    private static Fixture Create()
    {
        var root = GitSandbox.NewDirectory("submodules");
        var upstreams = Path.Combine(root, "upstreams");
        foreach (var name in new[] { "web", "api", "infra", "lint" })
        {
            var upstream = Path.Combine(upstreams, name);
            Directory.CreateDirectory(upstream);
            GitSandbox.Run(upstream, "init", "--quiet", "--initial-branch=main");
            GitSandbox.Commit(upstream, "README.md", $"# {name}\n", $"Start {name}");
            GitSandbox.Commit(upstream, "src/main.txt", $"{name}\n", $"Add the {name} source");
        }
        var super = Path.Combine(root, "platform");
        Directory.CreateDirectory(super);
        GitSandbox.Run(super, "init", "--quiet", "--initial-branch=main");
        GitSandbox.Commit(super, "README.md", "# Platform\n", "Start the platform");
        foreach (var (name, path) in new[] { ("web", "libs/web"), ("api", "libs/api"), ("infra", "libs/infra"), ("lint", "tools/lint") })
            GitSandbox.Run(super, "submodule", "add", "--quiet", Path.Combine(upstreams, name), path);
        GitSandbox.Run(super, "config", "--file", ".gitmodules", "submodule.libs/web.branch", "main");
        GitSandbox.Run(super, "add", "-A");
        GitSandbox.Run(super, "commit", "--quiet", "-m", "Add the submodules");
        GitSandbox.Run(super, "submodule", "deinit", "--quiet", "--", "tools/lint");
        var fixture = new Fixture(super, upstreams);
        for (var index = 1; index <= 3; index++)
            GitSandbox.Commit(fixture.Web, $"src/new{index}.txt", $"{index}\n", $"New web commit {index}");
        // infra detached at the recorded commit, as `git submodule update` leaves it (add leaves the clone on main).
        GitSandbox.Run(Path.Combine(super, "libs", "infra"), "checkout", "--quiet", "--detach");
        File.WriteAllText(Path.Combine(fixture.Api, "src", "main.txt"), "edited inside\n");
        File.WriteAllText(Path.Combine(fixture.Api, "notes.txt"), "untracked inside\n");
        File.WriteAllText(Path.Combine(super, "README.md"), "# Platform\n\nEdited.\n");
        return fixture;
    }

    private static void OpenSettled(HeaderHarness harness, string path)
    {
        harness.Open(path);
        Assert.True(harness.Ui.RunUntil(() => !harness.Shell.Workspace.Submodules.IsBusy && !harness.Shell.Operations.IsBusy, 60_000));
    }

    private static FileItem Row(HeaderHarness harness, string path) => harness.Shell.Changes.Unstaged.Single(item => item.Path == path);

    [Fact]
    public void Rows_say_what_changed_and_only_what_git_can_stage_is_staged()
    {
        var fixture = Create();
        using var harness = new HeaderHarness();
        OpenSettled(harness, fixture.Super);
        Assert.True(harness.Ui.RunUntil(() => harness.Shell.Changes.Unstaged.Any(item => item is { Path: "libs/api", InsideCount: 2 })));

        var web = Row(harness, "libs/web");
        var api = Row(harness, "libs/api");
        Assert.True(web is { IsSubmodule: true, CanStage: true, SubmoduleTag: FileItem.MovedCaption });
        Assert.True(api is { IsSubmodule: true, CanStage: false, SubmoduleTag: "2 changed inside" });
        Assert.Contains("submodule, 2 changed inside", api.AccessibleName, StringComparison.Ordinal);
        Assert.Contains(FileItem.ChangedInsideTooltip, api.Tooltip, StringComparison.Ordinal);
        Assert.DoesNotContain(harness.Shell.Changes.Unstaged, item => item.Path is "libs/infra" or "tools/lint");

        // The row button, Stage selected and the keyboard's path: nothing to stage, with the reason.
        var commands = harness.Shell.Commands;
        Assert.False(commands[ChangesCommands.StageFile].CanExecute(api));
        Assert.True(commands[ChangesCommands.StageFile].CanExecute(web));
        harness.Shell.Changes.Select(api);
        harness.Ui.Drain();
        Assert.False(commands[ChangesCommands.StageSelected].IsEnabled);
        Assert.Equal(api.StageBlockedReason, commands[ChangesCommands.StageSelected].Tooltip);
        Assert.Equal("Stage selected files", commands[ChangesCommands.StageSelected].Label);
        harness.Shell.Changes.ExplainNothingToStage(api);
        Assert.Equal(api.StageBlockedReason, harness.Shell.Operations.Notice);

        // Stage all: the file and the moved submodule, as `git add` would; the one changed only inside stays.
        harness.Finish(harness.Execute(ChangesCommands.StageAll));
        Assert.Equal(["README.md", "libs/web"], GitSandbox.Run(fixture.Super, "diff", "--cached", "--name-only").Split('\n'));
        Assert.Equal(GitSandbox.Run(fixture.Web, "rev-parse", "HEAD"), GitSandbox.Run(fixture.Super, "rev-parse", ":libs/web"));
        Assert.True(harness.Ui.RunUntil(() => harness.Shell.Changes.Unstaged.Count == 1));
        Assert.Equal("libs/api", harness.Shell.Changes.Unstaged.Single().Path);
        // With only that row left, Stage all is disabled and says why.
        Assert.False(commands[ChangesCommands.StageAll].IsEnabled);
        Assert.Equal(api.StageBlockedReason, commands[ChangesCommands.StageAll].Tooltip);
    }

    [Fact]
    public void A_selected_submodule_shows_its_commits_instead_of_a_diff()
    {
        var fixture = Create();
        using var harness = new HeaderHarness();
        OpenSettled(harness, fixture.Super);
        var list = harness.Shell.Submodules;
        var changes = harness.Shell.Changes;

        changes.Select(Row(harness, "README.md"));
        harness.Ui.Drain();
        Assert.False(list.DetailVisible);

        changes.Select(Row(harness, "libs/web"));
        Assert.True(list.DetailVisible);
        Assert.True(harness.Ui.RunUntil(() => list.Detail.HasCommits));
        var recorded = GitSandbox.Run(fixture.Super, "rev-parse", ":libs/web");
        var head = GitSandbox.Run(fixture.Web, "rev-parse", "HEAD");
        Assert.Equal(GitSandbox.Run(fixture.Web, "log", "--format=%s", $"{recorded}..{head}").Split('\n'),
            list.Detail.Commits.Select(commit => commit.Subject));
        Assert.Equal($"{recorded[..8]} → {head[..8]}", list.Detail.RangeText);
        Assert.Equal(("Recorded", recorded[..8], "Add the web source"), (list.Detail.From!.Label, list.Detail.From.ShortId, list.Detail.From.Subject));
        Assert.Equal(("Checked out", head[..8], "New web commit 3"), (list.Detail.To!.Label, list.Detail.To.ShortId, list.Detail.To.Subject));
        Assert.StartsWith("3 commits checked out", list.Detail.DistanceText, StringComparison.Ordinal);
        Assert.Contains("on main", list.Detail.Summary, StringComparison.Ordinal);
        Assert.Equal("No changes inside.", list.Detail.InsideText);
        // Never pushed: others could not check it out.
        Assert.Contains("on no remote branch", list.Detail.Warning, StringComparison.Ordinal);
        Assert.True(list.Detail is { ShowStagePointer: true, StagePointerIsPrimary: true, ShowOpen: true, OpenIsPrimary: false, ShowCheckOutRecorded: true, ShowPullLatest: true });
        Assert.Equal("Check out the recorded " + recorded[..8], list.Detail.CheckOutRecordedText);
        // The branch Pull latest follows comes from .gitmodules, read when a submodule's detail shows.
        Assert.True(harness.Ui.RunUntil(() => list.Detail.PullLatestText == "Pull latest from main"));
        Assert.Null(harness.Shell.Workspace.Changes.Comparison.Request);

        // The same pair of commits again reads nothing; an unchanged refresh neither.
        var reads = list.DetailReads;
        changes.Select(Row(harness, "README.md"));
        changes.Select(Row(harness, "libs/web"));
        harness.Shell.Workspace.Refresh(background: true);
        harness.Settle();
        Assert.Equal(reads, list.DetailReads);

        // Staged, the detail compares what the last commit records with what is staged.
        harness.Finish(harness.Execute(SubmoduleCommands.StagePointer));
        Assert.Equal(head, GitSandbox.Run(fixture.Super, "rev-parse", ":libs/web"));
        changes.Select(harness.Shell.Changes.Staged.Single(item => item.Path == "libs/web"));
        Assert.True(harness.Ui.RunUntil(() => list.Detail.From?.Label == "Last commit records" && list.Detail.HasCommits));
        Assert.Equal("Staged", list.Detail.To!.Label);
        Assert.False(list.Detail.ShowCheckOutRecorded);

        // A submodule changed only inside: what it holds, Open as the primary action.
        changes.Select(Row(harness, "libs/api"));
        Assert.True(harness.Ui.RunUntil(() => list.Detail.HasFrom));
        Assert.StartsWith("2 changes inside", list.Detail.InsideText, StringComparison.Ordinal);
        Assert.True(list.Detail is { ShowStagePointer: false, OpenIsPrimary: true, ShowCheckOutRecorded: false });
    }

    [Fact]
    public void The_list_reads_on_demand_and_orders_by_attention()
    {
        var fixture = Create();
        using var harness = new HeaderHarness();
        OpenSettled(harness, fixture.Super);
        var list = harness.Shell.Submodules;
        Assert.Equal((4, "1 not initialized"), (list.Count, list.RowCaption));
        // Closed, the list starts no Git process of its own.
        Assert.Equal((0, 0), (list.DistanceReads, list.DetailReads));

        list.OpenList();
        Assert.True(list.IsOpen);
        Assert.True(harness.Ui.RunUntil(() => list.Items.Any(item => item.StateText == "moved +3") && !harness.Shell.Operations.IsBusy));
        Assert.Equal(["libs/api", "libs/web", "libs/infra", "tools/lint"], list.Items.Select(item => item.Path));
        Assert.Equal(["2 changed inside", "moved +3", "up to date", "not initialized"], list.Items.Select(item => item.StateText));
        Assert.Equal(1, list.DistanceReads);
        Assert.StartsWith("main · ", list.Items[1].DetailText, StringComparison.Ordinal);
        Assert.StartsWith("detached · ", list.Items[2].DetailText, StringComparison.Ordinal);
        Assert.Equal($"recorded {GitSandbox.Run(fixture.Super, "rev-parse", ":tools/lint")[..8]}", list.Items[3].DetailText);

        // The selected row's detail; the URL and branch come from .gitmodules.
        list.SelectInList("libs/web");
        Assert.True(harness.Ui.RunUntil(() => list.Detail.HasCommits && list.Detail.PullLatestText == "Pull latest from main"));
        Assert.Contains(fixture.Upstreams, list.Detail.Subtitle, StringComparison.OrdinalIgnoreCase);
        Assert.True(list.Detail is { OpenIsPrimary: true, StagePointerIsPrimary: false, ShowPullLatest: true, ShowStagePointer: true, ShowCheckOutRecorded: true, ShowOpen: true });

        // An unchanged refresh with the list open counts nothing again.
        var distances = list.DistanceReads;
        harness.Shell.Workspace.Refresh(background: true);
        harness.Settle();
        Assert.Equal(distances, list.DistanceReads);

        list.Close();
        Assert.False(list.IsOpen);
        Assert.False(list.DetailVisible);
    }

    [Fact]
    public void Initialize_open_and_back()
    {
        var fixture = Create();
        using var harness = new HeaderHarness();
        OpenSettled(harness, fixture.Super);
        var list = harness.Shell.Submodules;
        list.OpenList();
        list.SelectInList("tools/lint");
        Assert.True(list.Detail.ShowInitialize);
        Assert.False(harness.Shell.Commands[SubmoduleCommands.Open].IsEnabled);

        harness.Finish(harness.Execute(SubmoduleCommands.Initialize));
        Assert.Null(harness.Shell.Operations.Error);
        Assert.Equal(GitSandbox.Run(fixture.Super, "rev-parse", "HEAD:tools/lint"), GitSandbox.Run(fixture.Lint, "rev-parse", "HEAD"));
        Assert.True(harness.Ui.RunUntil(() => list.Items.Single(item => item.Path == "tools/lint").IsInitialized));

        var recent = harness.Settings.Current.Recent.Count;
        list.SelectInList("libs/web");
        harness.Finish(harness.Execute(SubmoduleCommands.Open));
        harness.WaitForCheckout(fixture.Web);
        var session = harness.Shell.Workspace.Session!;
        Assert.Equal(("web", "libs/web", "platform"), (session.RepositoryName, session.Superproject?.Path, session.Superproject?.Name));
        Assert.True(PathKeys.Same(fixture.Web, session.MainPath));
        Assert.Equal(("platform ›", "web"), (harness.Title.RepositoryParentText, harness.Title.RepositoryText));
        Assert.True(harness.Shell.Status.ShowBack);
        Assert.Equal("Back to platform", harness.Shell.Status.BackText);
        Assert.Equal("Back to platform", harness.Shell.Commands[SubmoduleCommands.BackToSuperproject].Label);
        // Listed under its superproject, not as a repository of its own.
        Assert.Equal(recent, harness.Settings.Current.Recent.Count);
        var rows = harness.Rows(harness.Title.Repositories);
        var current = rows.Single(row => row.IsCurrent);
        Assert.True(current is { IsSubmodule: true, IsNested: true, Title: "libs/web" });
        Assert.Equal(4, rows.Count(row => row.IsSubmodule));

        harness.Finish(harness.Execute(SubmoduleCommands.BackToSuperproject));
        harness.WaitForCheckout(fixture.Super);
        Assert.Null(harness.Shell.Workspace.Session!.Superproject);
        Assert.False(harness.Shell.Status.ShowBack);
        // Back where Open was: the list, the submodule selected.
        Assert.True(list.IsOpen);
        Assert.Equal("libs/web", list.ListSelection?.Path);
    }

    [Fact]
    public void Check_out_recorded_asks_first_when_there_are_changes_inside_and_pull_latest_moves_it()
    {
        var fixture = Create();
        using var harness = new HeaderHarness();
        OpenSettled(harness, fixture.Super);
        var list = harness.Shell.Submodules;
        var apiRecorded = GitSandbox.Run(fixture.Super, "rev-parse", ":libs/api");
        // A local commit (the edit) moves api; the untracked file stays inside.
        GitSandbox.Run(fixture.Api, "commit", "--quiet", "-am", "Local api work");
        harness.Shell.Workspace.Refresh();
        harness.Settle();
        Assert.True(harness.Ui.RunUntil(() => !harness.Shell.Workspace.Submodules.IsBusy));
        list.OpenList();
        list.SelectInList("libs/api");
        Assert.True(harness.Ui.RunUntil(() => list.Detail.HasCommits && !harness.Shell.Operations.IsBusy));
        Assert.Equal((1, 0), (list.TargetCommits!.Ahead, list.TargetCommits.Behind));

        var run = harness.Execute(SubmoduleCommands.CheckOutRecorded);
        var question = harness.Dialog<ConfirmationDialog>();
        Assert.Contains("api has 1 change inside", question.Message, StringComparison.Ordinal);
        Assert.Equal("libs/api", question.Target);
        question.Cancel();
        harness.Finish(run);
        Assert.NotEqual(apiRecorded, GitSandbox.Run(fixture.Api, "rev-parse", "HEAD"));

        run = harness.Execute(SubmoduleCommands.CheckOutRecorded);
        harness.Accept(harness.Dialog<ConfirmationDialog>());
        harness.Finish(run);
        Assert.Equal(apiRecorded, GitSandbox.Run(fixture.Api, "rev-parse", "HEAD"));
        // The untracked file inside stays, as Git keeps it.
        Assert.True(File.Exists(Path.Combine(fixture.Api, "notes.txt")));

        // web is on a branch with nothing inside: Check out recorded runs at once; its commits stay on main.
        var webHead = GitSandbox.Run(fixture.Web, "rev-parse", "HEAD");
        list.SelectInList("libs/web");
        Assert.True(harness.Ui.RunUntil(() => list.Detail.HasCommits && list.TargetUnreferenced == null));
        harness.Finish(harness.Execute(SubmoduleCommands.CheckOutRecorded));
        Assert.Null(harness.Shell.Dialogs.Current);
        Assert.Equal(GitSandbox.Run(fixture.Super, "rev-parse", ":libs/web"), GitSandbox.Run(fixture.Web, "rev-parse", "HEAD"));
        Assert.Equal(webHead, GitSandbox.Run(fixture.Web, "rev-parse", "main"));

        // The upstream moves on: Pull latest checks out its tip, and the submodule shows as moved.
        var latest = GitSandbox.Commit(Path.Combine(fixture.Upstreams, "web"), "src/upstream.txt", "upstream\n", "Upstream work");
        list.SelectInList("libs/web");
        harness.Finish(harness.Execute(SubmoduleCommands.PullLatest));
        Assert.Null(harness.Shell.Operations.Error);
        Assert.Equal(latest, GitSandbox.Run(fixture.Web, "rev-parse", "HEAD"));
        Assert.True(harness.Ui.RunUntil(() => harness.Shell.Changes.Unstaged.Any(item => item is { Path: "libs/web", CanStage: true, Change.CommitMoved: true })));
    }

    [Fact]
    public void Add_and_remove_stage_what_git_stages()
    {
        var fixture = Create();
        var docs = Path.Combine(fixture.Upstreams, "docs");
        Directory.CreateDirectory(docs);
        GitSandbox.Run(docs, "init", "--quiet", "--initial-branch=main");
        var tip = GitSandbox.Commit(docs, "README.md", "# docs\n", "Start docs");
        using var harness = new HeaderHarness();
        OpenSettled(harness, fixture.Super);
        var list = harness.Shell.Submodules;

        var run = harness.Execute(SubmoduleCommands.Add);
        var dialog = harness.Dialog<AddSubmoduleDialog>();
        Assert.Equal("Into platform: the submodule and .gitmodules are staged, ready to commit", dialog.Subtitle);
        dialog.Url.Text = docs;
        // The folder follows the URL until it is edited.
        Assert.Equal("docs", dialog.Path.Text);
        dialog.Path.Text = "libs/web";
        Assert.False(dialog.CanAccept);
        Assert.Equal("libs/web is already a submodule.", dialog.Path.ValidationError);
        dialog.Path.Text = "../outside";
        Assert.False(dialog.CanAccept);
        dialog.Path.Text = "docs/manual";
        dialog.Url.Text = docs + " ";
        Assert.Equal("docs/manual", dialog.Path.Text);
        harness.Accept(dialog);
        harness.Finish(run);
        Assert.Null(harness.Shell.Operations.Error);
        Assert.Equal("Added docs/manual · commit to record it", harness.Shell.Operations.Notice);
        Assert.Equal(tip, GitSandbox.Run(Path.Combine(fixture.Super, "docs", "manual"), "rev-parse", "HEAD"));
        Assert.Contains("docs/manual", GitSandbox.Run(fixture.Super, "diff", "--cached", "--name-only").Split('\n'));
        Assert.True(harness.Ui.RunUntil(() => list.IsOpen && list.ListSelection?.Path == "docs/manual"));

        // Remove asks first (destructive, Cancel by default, the path named), then stages the removal.
        list.SelectInList("libs/web");
        Assert.Equal("Remove web…", harness.Shell.Commands[SubmoduleCommands.Remove].Label);
        run = harness.Execute(SubmoduleCommands.Remove);
        var confirm = harness.Dialog<ConfirmationDialog>();
        Assert.Equal(("Remove the submodule web?", "libs/web", true, DialogDefault.Cancel),
            (confirm.Title, confirm.Target, confirm.IsDestructive, confirm.Default));
        harness.Accept(confirm);
        harness.Finish(run);
        Assert.Null(harness.Shell.Operations.Error);
        Assert.Equal("", GitSandbox.Run(fixture.Super, "ls-files", "--", "libs/web"));
        Assert.DoesNotContain("libs/web", GitSandbox.Run(fixture.Super, "show", ":.gitmodules"), StringComparison.Ordinal);
        Assert.True(harness.Ui.RunUntil(() => list.Items.All(item => item.Path != "libs/web")));
        Assert.Equal("web", AddSubmoduleDialog.DefaultPath("https://example.com/acme/web.git/"));
        Assert.Equal("tool", AddSubmoduleDialog.DefaultPath("git@example.com:acme/tool.git"));
    }

    [Fact]
    public void A_detached_checkout_with_commits_on_no_branch_names_them_before_it_moves()
    {
        var fixture = Create();
        var infra = Path.Combine(fixture.Super, "libs", "infra");
        GitSandbox.Run(infra, "checkout", "--quiet", "--detach");
        GitSandbox.Commit(infra, "loose.txt", "loose\n", "Loose work");
        using var harness = new HeaderHarness();
        OpenSettled(harness, fixture.Super);
        var list = harness.Shell.Submodules;
        list.OpenList();
        list.SelectInList("libs/infra");
        Assert.True(harness.Ui.RunUntil(() => list.TargetUnreferenced == 1));
        Assert.Contains("1 commit checked out in infra is on no branch", list.Detail.Warning, StringComparison.Ordinal);
        var run = harness.Execute(SubmoduleCommands.CheckOutRecorded);
        var question = harness.Dialog<ConfirmationDialog>();
        Assert.True(question.IsDestructive);
        Assert.Contains("left behind", question.Message, StringComparison.Ordinal);
        question.Cancel();
        harness.Finish(run);
    }
}
