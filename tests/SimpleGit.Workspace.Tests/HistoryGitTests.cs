using System.Text;
using SimpleGit.Core;
using SimpleGit.Workspace.Comparison;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Workspace.Tests;

/// <summary>History against real Git in disposable repositories, compared with the Git command line.</summary>
public sealed class HistoryGitTests
{
    [Fact]
    public void Pages_follow_core_with_the_total_and_are_reused()
    {
        using var git = new HistorySandbox();
        git.Import(450);
        using var harness = new WorkspaceHarness(git.Root);
        harness.EnterHistory();
        var history = harness.History;
        Assert.True(harness.Ui.Pump(() => history.Summary == "1–200 of 450"), history.Summary);
        Assert.Equal(200, history.PageSize);
        Assert.Equal(git.Head(), history.SelectedCommit!.Commit.Id);
        Assert.False(history.CanGoNewer);

        history.OlderPage();
        harness.WaitCommits();
        Assert.Equal("201–400 of 450", history.Summary);
        Assert.Equal("Commit 250", history.Commits[0].Commit.Subject);
        history.OlderPage();
        harness.WaitCommits();
        Assert.Equal("401–450 of 450", history.Summary);
        Assert.False(history.CanGoOlder);

        var page1 = history.Commits;
        history.NewerPage();
        Assert.False(history.IsLoadingCommits); // cached: applied in the same call, no read
        Assert.Equal("201–400 of 450", history.Summary);
        history.OlderPage();
        Assert.Same(page1, history.Commits);
    }

    [Fact]
    public void Leaving_and_returning_reuses_the_page_files_and_comparison_and_a_moved_tip_reloads()
    {
        using var git = new HistorySandbox();
        git.Write("a.txt", "one\n");
        git.Commit("first");
        git.Write("a.txt", "one\ntwo\n");
        git.Commit("second");
        using var harness = new WorkspaceHarness(git.Root);
        harness.EnterHistory();
        var history = harness.History;
        Assert.True(harness.Ui.Pump(() => history.Comparison.Document is { IsComplete: true }));
        var rows = history.Commits;
        var document = history.Comparison.Document;

        harness.Controller.SetView(WorkspaceView.Changes);
        harness.Controller.SetView(WorkspaceView.History);
        Assert.Same(rows, history.Commits);
        Assert.Same(document, history.Comparison.Document);
        Assert.False(history.IsLoadingCommits);

        harness.Refresh();
        Assert.Same(rows, history.Commits); // the tip did not move: nothing re-read

        git.Write("a.txt", "one\ntwo\nthree\n");
        var third = git.Commit("third");
        harness.Refresh();
        Assert.True(harness.Ui.Pump(() => history.Commits.Count == 3));
        Assert.Equal(third, history.Commits[0].Commit.Id);
        Assert.Equal(third, history.SelectedCommit!.Commit.Id);
    }

    [Fact]
    public void A_search_without_the_selected_commit_shows_no_commit_until_one_is_selected()
    {
        using var git = new HistorySandbox();
        git.Write("a.txt", "1\n");
        git.Commit("Add the parser");
        git.Write("a.txt", "2\n");
        git.Commit("Update docs");
        using var harness = new WorkspaceHarness(git.Root);
        harness.EnterHistory();
        var history = harness.History;
        Assert.True(harness.Ui.Pump(() => history.SelectedCommit != null && history.Files.Count > 0));

        // No match: the files pane and the comparison no longer show the commit that left the list (QA Linux obs).
        history.SearchText = "no-such-words-anywhere-in-history";
        history.Search();
        harness.WaitCommits();
        Assert.Empty(history.Commits);
        Assert.Null(history.SelectedCommit);
        Assert.Empty(history.Files);
        Assert.Null(history.Comparison.Document);
        Assert.Null(history.Comparison.Request);

        // Matches without the previously selected commit: nothing is selected either (a search selects no first row).
        history.SearchText = "parser";
        history.Search();
        harness.WaitCommits();
        Assert.Single(history.Commits);
        Assert.Null(history.SelectedCommit);
        Assert.Empty(history.Files);

        // Selecting a row shows it again.
        history.SelectCommit(history.Commits[0]);
        Assert.True(harness.Ui.Pump(() => history.Files.Count > 0));
    }

    [Fact]
    public void Search_finds_messages_and_ids_and_clearing_returns_to_the_cached_history()
    {
        using var git = new HistorySandbox();
        git.Write("a.txt", "1\n");
        var first = git.Commit("Add the parser");
        git.Write("a.txt", "2\n");
        git.Commit("Fix the parser crash");
        git.Write("a.txt", "3\n");
        git.Commit("Update docs");
        using var harness = new WorkspaceHarness(git.Root);
        harness.EnterHistory();
        var history = harness.History;
        var full = history.Commits;

        history.SearchText = "parser";
        history.Search();
        harness.WaitCommits();
        Assert.Equal(["Fix the parser crash", "Add the parser"], history.Commits.Select(c => c.Commit.Subject));
        Assert.Equal("2 matches", history.Summary);
        Assert.Contains("parser", history.SummaryTooltip);

        history.SearchText = first[..10];
        history.Search();
        harness.WaitCommits();
        Assert.Equal([first], history.Commits.Select(c => c.Commit.Id));

        history.ClearSearch();
        Assert.False(history.IsLoadingCommits); // the full page is cached
        Assert.Same(full, history.Commits);
        Assert.Equal("", history.SearchText);
    }

    [Fact]
    public void Cancelling_a_search_is_acknowledged_at_once_and_no_late_result_appears()
    {
        using var git = new HistorySandbox();
        git.Import(3000);
        using var harness = new WorkspaceHarness(git.Root);
        harness.EnterHistory();
        var history = harness.History;

        history.SearchText = "no-such-words-anywhere-in-history";
        history.Search();
        Assert.True(history.IsSearching);
        var operation = harness.Operations.Current!;
        Assert.True(harness.Operations.Cancel());
        // Acknowledged synchronously: the operation says so in the same call.
        Assert.Equal("Cancelling…", operation.Text);
        Assert.True(operation.Token.IsCancellationRequested);
        Assert.True(harness.Ui.Pump(() => !history.IsSearching));
        Assert.StartsWith("Search cancelled", history.Summary);
        var shown = history.Commits;
        harness.Ui.Drain(1_000);
        Assert.Same(shown, history.Commits);
        Assert.StartsWith("Search cancelled", history.Summary);

        // Switching away cancels a running search; returning resumes it.
        history.Search();
        Assert.True(history.IsSearching);
        harness.Controller.SetView(WorkspaceView.Changes);
        Assert.False(history.IsSearching);
        harness.Ui.Drain(300);
        Assert.False(history.IsLoadingCommits);
        harness.Controller.SetView(WorkspaceView.History);
        Assert.True(history.IsSearching || history.Page?.Query != null);
        harness.WaitCommits();
        Assert.Equal("No matching commits", history.Summary);
    }

    [Fact]
    public void Merge_parents_compare_with_each_parent_like_git_diff()
    {
        using var git = new HistorySandbox();
        git.Write("base.txt", "base\n");
        git.Commit("base");
        git.Run("checkout", "--quiet", "-b", "b");
        git.Write("b.txt", "b\n");
        git.Commit("b");
        git.Run("checkout", "--quiet", "main");
        git.Run("checkout", "--quiet", "-b", "c");
        git.Write("c.txt", "c\n");
        git.Commit("c");
        git.Run("checkout", "--quiet", "main");
        git.Write("main.txt", "main\n");
        git.Commit("main");
        git.Run("merge", "--quiet", "--no-ff", "-m", "octopus", "b", "c");
        var merge = git.Head();
        var parents = git.Run("rev-list", "--parents", "-n", "1", merge).Trim().Split(' ')[1..];
        Assert.Equal(3, parents.Length);

        using var harness = new WorkspaceHarness(git.Root);
        harness.EnterHistory();
        var history = harness.History;
        Assert.Equal(merge, history.SelectedCommit!.Commit.Id);
        Assert.True(history.IsMerge);
        Assert.Equal(parents, history.ParentChoices.Select(p => p.Id));
        foreach (var parent in history.ParentChoices)
        {
            history.SelectedParent = parent;
            Assert.True(harness.Ui.Pump(() => !history.IsLoadingFiles));
            var expected = git.Run("diff", "--name-only", parent.Id, merge).Split('\n', StringSplitOptions.RemoveEmptyEntries).Order();
            Assert.Equal(expected, history.Files.Select(f => f.Path).Order());
            Assert.Equal(parent.Id, history.Comparison.Request?.Parent);
        }
    }

    [Fact]
    public void Root_commit_renames_binary_crlf_unicode_and_long_lines_match_the_command_line()
    {
        using var git = new HistorySandbox();
        git.Write("docs/old name.md", "# Notes\nline\n");
        git.WriteBytes("crlf.txt", Encoding.UTF8.GetBytes("a\r\nb\r\n"));
        git.Write("ünï 文件.txt", "Grüße\n");
        git.WriteBytes("image.bin", [0, 1, 2, 3, 0, 5]);
        git.Write("long.js", new string('x', 7_000) + "\n");
        var root = git.Commit("root");
        git.Run("mv", "docs/old name.md", "docs/new name.md");
        git.WriteBytes("crlf.txt", Encoding.UTF8.GetBytes("a\r\nB\r\nc\r\n"));
        git.Write("ünï 文件.txt", "Grüße aus Zürich\n");
        git.WriteBytes("image.bin", [0, 1, 2, 4, 0, 5]);
        git.Write("long.js", new string('x', 3_500) + "y" + new string('x', 3_499) + "\n");
        var second = git.Commit("second");

        using var harness = new WorkspaceHarness(git.Root);
        harness.EnterHistory();
        var history = harness.History;

        // Root commit: every file is added, against git diff-tree --root.
        history.SelectCommit(history.Commits.Single(c => c.Commit.Id == root));
        Assert.True(harness.Ui.Pump(() => !history.IsLoadingFiles));
        var rootFiles = git.Run("diff-tree", "--root", "--no-commit-id", "-r", "--name-only", "-z", root).Split('\0', StringSplitOptions.RemoveEmptyEntries);
        Assert.Equal(rootFiles.Order(), history.Files.Select(f => f.Path).Order());
        Assert.All(history.Files, file => Assert.Equal("A", file.Letter));
        Assert.Contains("root commit", history.FilesSummary);
        Assert.Empty(history.ParentChoices);

        history.SelectCommit(history.Commits.Single(c => c.Commit.Id == second));
        Assert.True(harness.Ui.Pump(() => !history.IsLoadingFiles));
        var rename = history.Files.Single(f => f.Path == "docs/new name.md");
        Assert.Equal("docs/old name.md", rename.OldPath);
        Assert.Equal("docs/old name.md → docs/new name.md", rename.RenameText);

        // numstat gives the line counts the comparison must show ("-" for binary).
        var numstat = git.Run("-c", "core.quotepath=false", "diff", "--numstat", "-M", root, second).Split('\n', StringSplitOptions.RemoveEmptyEntries)
            .Select(line => line.Split('\t')).ToDictionary(parts => parts[2], parts => (parts[0], parts[1]));
        foreach (var (path, expected) in new[] { ("crlf.txt", numstat["crlf.txt"]), ("ünï 文件.txt", numstat["ünï 文件.txt"]), ("long.js", numstat["long.js"]) })
        {
            history.SelectFile(history.Files.Single(f => f.Path == path));
            Assert.True(harness.Ui.Pump(() => history.Comparison.Document is { Status: not ComparisonStatus.Loading }), path);
            var document = history.Comparison.Document!;
            Assert.Equal((expected.Item1, expected.Item2), (document.Additions.ToString(), document.Removals.ToString()));
            Assert.All(document.Sources, row => Assert.DoesNotContain('\r', row.Text));
        }
        Assert.Equal(7_000, history.Comparison.Document!.MaxColumns);
        Assert.Equal([new ChangedSpan(3_500, 1)], history.Comparison.Document.After.First(r => r.IsChange).Inline!);

        history.SelectFile(history.Files.Single(f => f.Path == "image.bin"));
        Assert.True(harness.Ui.Pump(() => history.Comparison.Document is { Status: not ComparisonStatus.Loading }));
        Assert.Equal(("-", "-"), numstat["image.bin"]);
        Assert.Equal("Binary file changed", history.Comparison.Document!.Notice);
        Assert.Equal("Binary file changed", history.Comparison.State.Message);

        history.SelectFile(history.Files.Single(f => f.Path == "docs/new name.md"));
        Assert.True(harness.Ui.Pump(() => history.Comparison.Document is { Status: not ComparisonStatus.Loading }));
        Assert.Equal("File renamed without changes", history.Comparison.State.Message);
    }

    [Fact]
    public void A_submodule_link_is_listed_and_compared()
    {
        using var git = new HistorySandbox();
        git.Write("a.txt", "a\n");
        git.Commit("base");
        git.Run("update-index", "--add", "--cacheinfo", $"160000,{new string('a', 40)},vendor/lib");
        var link = git.Commit("link", all: false);
        using var harness = new WorkspaceHarness(git.Root);
        harness.EnterHistory();
        var history = harness.History;
        Assert.Equal(link, history.SelectedCommit!.Commit.Id);
        var expected = git.Run("diff-tree", "--no-commit-id", "-r", "--name-only", link).Trim();
        Assert.Equal("vendor/lib", expected);
        Assert.Equal(["vendor/lib"], history.Files.Select(f => f.Path));
        // The state message follows the document: on a fast machine it can still say "Reading changes…" for a moment.
        Assert.True(harness.Ui.Pump(() => history.Comparison.Document is { Status: not ComparisonStatus.Loading } &&
                                          history.Comparison.State.Message == "Submodule added · aaaaaaa"), history.Comparison.State.Message);
    }

    [Fact]
    public async Task Squashing_three_commits_keeps_later_commits_and_staged_work()
    {
        using var git = new HistorySandbox();
        var ids = new List<string>();
        for (var index = 1; index <= 6; index++)
        {
            git.Write($"f{index}.txt", $"{index}\n");
            ids.Add(git.Commit($"commit {index}"));
        }
        var tipTree = git.Run("rev-parse", "HEAD^{tree}").Trim();
        git.Write("staged.txt", "staged work\n");
        git.Run("add", "staged.txt");

        using var harness = new WorkspaceHarness(git.Root);
        harness.EnterHistory();
        var history = harness.History;
        var selection = history.Commits.Where(c => c.Commit.Id == ids[2] || c.Commit.Id == ids[3] || c.Commit.Id == ids[4]).ToArray();
        history.SetSelection(selection, selection[0]);
        Assert.True(history.Squash.Allowed, history.Squash.Reason);
        var plan = history.SquashPlan!;
        Assert.Equal([ids[2], ids[3], ids[4]], plan.Ids);

        var session = harness.Controller.Session!;
        await session.Git.SquashCommitsAsync(session.Location, plan.Branch, plan.ExpectedHead, plan.Ids, "squashed 3-5");

        var log = git.Run("log", "--format=%s", "main").Split('\n', StringSplitOptions.RemoveEmptyEntries);
        Assert.Equal(["commit 6", "squashed 3-5", "commit 2", "commit 1"], log);
        Assert.Equal(tipTree, git.Run("rev-parse", "HEAD^{tree}").Trim());
        Assert.Equal(ids[1], git.Run("rev-parse", "HEAD~2").Trim());
        Assert.Equal("staged.txt", git.Run("diff", "--cached", "--name-only").Trim());

        harness.Refresh();
        Assert.True(harness.Ui.Pump(() => history.Commits.Count == 4));
        Assert.Equal(git.Head(), history.SelectedCommit!.Commit.Id);
    }

    [Fact]
    public async Task Undo_moves_the_branch_back_and_keeps_the_changes()
    {
        using var git = new HistorySandbox();
        git.Write("a.txt", "1\n");
        var first = git.Commit("first");
        git.Write("a.txt", "2\n");
        var second = git.Commit("second message");
        using var harness = new WorkspaceHarness(git.Root);
        harness.EnterHistory();
        var history = harness.History;
        Assert.True(history.Undo.Allowed, history.Undo.Reason);
        var session = harness.Controller.Session!;
        var result = await session.Git.UndoCommitWithPlacementAsync(session.Location, "main", second);
        Assert.Equal("second message", result.Message);
        Assert.Equal(first, git.Head());
        Assert.Equal("2", File.ReadAllText(Path.Combine(git.Root, "a.txt")).Trim());
        Assert.False(result.Staged);
        Assert.Equal("a.txt", git.Run("diff", "--name-only").Trim());
    }

    [Fact]
    public async Task A_branch_that_moved_underneath_is_rejected_by_squash_and_undo()
    {
        using var git = new HistorySandbox();
        for (var index = 1; index <= 4; index++)
        {
            git.Write("a.txt", $"{index}\n");
            git.Commit($"commit {index}");
        }
        using var harness = new WorkspaceHarness(git.Root);
        harness.EnterHistory();
        var history = harness.History;
        var top = history.Commits.Take(3).ToArray();
        history.SetSelection(top, top[0]);
        var plan = history.SquashPlan!;
        var session = harness.Controller.Session!;

        git.Write("a.txt", "moved\n");
        var moved = git.Commit("moved underneath");

        await Assert.ThrowsAsync<GitException>(() =>
            session.Git.SquashCommitsAsync(session.Location, plan.Branch, plan.ExpectedHead, plan.Ids, "squash"));
        await Assert.ThrowsAsync<GitException>(() =>
            session.Git.UndoCommitWithPlacementAsync(session.Location, "main", plan.ExpectedHead));
        Assert.Equal(moved, git.Head());

        // After a refresh the workflow sees the new tip and offers undo on it, not on the old one.
        harness.Refresh();
        Assert.Equal(moved, history.SelectedCommit!.Commit.Id);
        Assert.True(history.Undo.Allowed);
    }

    /// <summary>The shared medium fixture, read-only: the first page, the total and changed files match the command line.</summary>
    [Fact]
    public void Medium_fixture_history_matches_the_command_line()
    {
        const string fixture = @"C:\dev\gwc-fixtures\medium\repo";
        if (!Directory.Exists(fixture))
        {
            Assert.Skip("The medium fixture is not on this machine.");
            return;
        }
        using var git = new HistorySandbox(); // only for the Git executable and the isolated configuration
        using var harness = new WorkspaceHarness(fixture);
        harness.EnterHistory();
        var history = harness.History;
        var tip = harness.Controller.Session!.Status.Head!;
        string Cli(params string[] args) => RunIn(git.Executable, fixture, args);

        var expected = Cli("log", "-z", "--format=%H", "-n", "200", tip, "--").Split('\0', StringSplitOptions.RemoveEmptyEntries)
            .Select(id => id.Trim()).ToArray();
        Assert.Equal(expected, history.Commits.Select(c => c.Commit.Id));
        var total = long.Parse(Cli("rev-list", "--count", tip, "--").Trim());
        Assert.True(harness.Ui.Pump(() => history.Summary.Contains(" of ", StringComparison.Ordinal) || total <= 200), history.Summary);
        Assert.EndsWith($" of {total:N0}", history.Summary);

        foreach (var item in history.Commits.Where(c => c.Commit.Parents.Count == 1).Take(3))
        {
            history.SelectCommit(item);
            Assert.True(harness.Ui.Pump(() => !history.IsLoadingFiles));
            var files = Cli("-c", "core.quotepath=false", "diff", "--name-only", "-z", "-M", item.Commit.Parents[0], item.Commit.Id, "--")
                .Split('\0', StringSplitOptions.RemoveEmptyEntries);
            Assert.Equal(files.Order(), history.Files.Select(f => f.Path).Order());
        }
    }

    private static string RunIn(string executable, string directory, string[] args)
    {
        var info = new System.Diagnostics.ProcessStartInfo(executable)
        {
            WorkingDirectory = directory, UseShellExecute = false, RedirectStandardOutput = true, RedirectStandardError = true,
            CreateNoWindow = true, StandardOutputEncoding = Encoding.UTF8
        };
        info.ArgumentList.Add("--no-optional-locks");
        foreach (var arg in args)
            info.ArgumentList.Add(arg);
        using var process = System.Diagnostics.Process.Start(info)!;
        var output = process.StandardOutput.ReadToEndAsync();
        process.StandardError.ReadToEnd();
        process.WaitForExit();
        Assert.Equal(0, process.ExitCode);
        return output.Result;
    }

    [Fact]
    public void Copy_messages_are_read_in_history_order()
    {
        using var git = new HistorySandbox();
        git.Write("a.txt", "1\n");
        git.Commit("first\n\nbody one");
        git.Write("a.txt", "2\n");
        git.Commit("second");
        using var harness = new WorkspaceHarness(git.Root);
        harness.EnterHistory();
        var history = harness.History;
        history.SetSelection([history.Commits[1], history.Commits[0]], history.Commits[1]);
        var ordered = history.SelectedInListOrder.Select(c => c.Commit).ToArray();
        Assert.Equal(["second", "first"], ordered.Select(c => c.Subject));
        var read = history.ReadMessagesAsync(ordered);
        Assert.True(harness.Ui.Pump(() => read.IsCompleted));
        Assert.Equal(["second", "first\n\nbody one"], read.Result!);
        Assert.False(history.IsReadingRevisions);
    }
}
