namespace GitWorktreeClient.Workspace.Tests;

/// <summary>Unpushed marks in History equal `git rev-list @{upstream}..HEAD`, including commits a merge brought in.</summary>
public sealed class HistoryUnpushedTests
{
    [Fact]
    public void Marks_follow_rev_list_including_the_side_commits_of_a_merge_and_arrive_after_the_rows()
    {
        using var git = new HistorySandbox();
        var remote = Path.Combine(Path.GetTempPath(), "gwc-hist-remote-" + Guid.NewGuid().ToString("N")[..12] + ".git");
        try
        {
            git.Run("init", "--quiet", "--bare", remote);
            git.Write("a.txt", "one\n");
            git.Commit("Pushed 1");
            git.Write("a.txt", "two\n");
            var pushed = git.Commit("Pushed 2");
            git.Run("remote", "add", "origin", remote);
            git.Run("push", "--quiet", "-u", "origin", "main");

            // Two commits on a side branch, merged with a merge commit, then one more commit on main.
            git.Run("checkout", "--quiet", "-b", "side");
            git.Write("side.txt", "s1\n");
            var side1 = git.Commit("Side 1");
            git.Write("side.txt", "s2\n");
            var side2 = git.Commit("Side 2");
            git.Run("checkout", "--quiet", "main");
            git.Write("a.txt", "three\n");
            var main1 = git.Commit("Main 1");
            git.Run("merge", "--quiet", "--no-ff", "--no-edit", "side");
            var merge = git.Head();
            git.Write("a.txt", "four\n");
            var tip = git.Commit("After the merge");

            var expected = git.Run("rev-list", "@{upstream}..HEAD").Split('\n', StringSplitOptions.RemoveEmptyEntries).ToHashSet();
            Assert.Equal(new HashSet<string> { side1, side2, main1, merge, tip }, expected);

            using var harness = new WorkspaceHarness(git.Root);
            var history = harness.History;
            var applied = 0;
            history.UnpushedApplied += () => applied++;
            harness.EnterHistory();
            Assert.True(harness.Ui.Pump(() => applied > 0), "The exact unpushed marks did not arrive.");

            var marked = history.Commits.Where(item => item.IsUnpushed).Select(item => item.Commit.Id).ToHashSet();
            Assert.Equal(expected, marked);
            Assert.False(history.Commits.Single(item => item.Commit.Id == pushed).IsUnpushed);
            // The first-parent chain alone stops at the merge: the side commits come from the exact read.
            Assert.Contains(side1, marked);
            Assert.Contains(side2, marked);

            // Unchanged refresh: the same marks (Core answers from its stamp cache).
            harness.Refresh();
            Assert.True(harness.Ui.Pump(() => applied > 1), "The refresh did not re-apply the marks.");
            Assert.Equal(expected, history.Commits.Where(item => item.IsUnpushed).Select(item => item.Commit.Id).ToHashSet());

            // Pushing clears them on the next refresh.
            git.Run("push", "--quiet", "origin", "main");
            harness.Refresh();
            Assert.True(harness.Ui.Pump(() => history.Commits.Count > 0 && history.Commits.All(item => !item.IsUnpushed)),
                "Marks stayed after the push.");
        }
        finally
        {
            try
            {
                foreach (var file in Directory.EnumerateFiles(remote, "*", SearchOption.AllDirectories))
                    File.SetAttributes(file, FileAttributes.Normal);
                Directory.Delete(remote, recursive: true);
            }
            catch (IOException) { }
            catch (UnauthorizedAccessException) { }
        }
    }
}
