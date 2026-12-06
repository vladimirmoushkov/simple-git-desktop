using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Comparison;
using GitWorktreeClient.Workspace.Threading;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Workspace.Tests;

/// <summary>
/// Conflicted files (QA D7) against real Git: the comparison shows this side (HEAD) against the working file, line for
/// line what <c>git diff HEAD -- path</c> prints, so the conflict markers are added lines; the row and the header name
/// the unmerged state; a conflict without a textual difference says what it is and what to do.
/// </summary>
[Collection("real git")]
public sealed class ConflictComparisonGitTests : IDisposable
{
    private readonly string _root = TestGit.NewRoot();

    public void Dispose() => TestGit.Delete(_root);

    [Fact]
    public async Task Conflicts_compare_this_side_with_the_working_file_as_git_diff_HEAD_does()
    {
        var repo = TestGit.NewRepository(_root, "conflicts",
            ("both.txt", "base\n"), ("deleted-there.txt", "keep me\n"), ("deleted-here.txt", "keep me too\n"), ("common.txt", "common\n"));
        var main = TestGit.Run(repo, "branch", "--show-current").Trim();
        TestGit.Run(repo, "checkout", "-q", "-b", "theirs");
        TestGit.Write(repo, "both.txt", "theirs\n");
        File.Delete(Path.Combine(repo, "deleted-there.txt"));
        TestGit.Write(repo, "deleted-here.txt", "changed by theirs\n");
        TestGit.Write(repo, "added.txt", "added by theirs\n");
        TestGit.Run(repo, "add", "-A");
        TestGit.Run(repo, "commit", "-q", "-m", "Theirs");
        TestGit.Run(repo, "checkout", "-q", main);
        TestGit.Write(repo, "both.txt", "ours\n");
        TestGit.Write(repo, "deleted-there.txt", "modified by ours\n");
        File.Delete(Path.Combine(repo, "deleted-here.txt"));
        TestGit.Write(repo, "added.txt", "added by ours\n");
        TestGit.Run(repo, "add", "-A");
        TestGit.Run(repo, "commit", "-q", "-m", "Ours");
        try { TestGit.Run(repo, "merge", "theirs"); } catch (InvalidOperationException) { }

        var git = new GitRepository(TestGit.Executable);
        var location = await git.OpenAsync(repo);
        var status = await git.GetStatusAsync(location, TestContext.Current.CancellationToken);
        var expected = new Dictionary<string, (string Codes, string Label)>
        {
            ["both.txt"] = ("UU", "Conflict · both modified"),
            ["added.txt"] = ("AA", "Conflict · added by both"),
            ["deleted-there.txt"] = ("UD", "Conflict · deleted on the other side"),
            ["deleted-here.txt"] = ("DU", "Conflict · deleted here")
        };
        var cli = TestGit.Status(repo).ToDictionary(entry => entry.Path, entry => entry.Code);
        foreach (var (path, (codes, label)) in expected)
        {
            Assert.Equal(codes, cli[path]);
            var change = Assert.Single(status.Changes, change => change.Path == path);
            Assert.True(change.IsUnmerged);
            var item = FileItem.FromChange(change, staged: false);
            Assert.Equal(label, item.Conflict?.Label);
            Assert.Equal($"{label}: {path}", item.Tooltip);
            Assert.Equal($"{path}, {label.Replace(" · ", ", ", StringComparison.Ordinal)}", item.AccessibleName);

            var request = ChangesWorkflow.RequestFor(item, location)!;
            Assert.Equal(DiffKind.Conflict, request.Kind);
            var workflow = new ComparisonWorkflow(InlineDispatcher.Instance, new ComparisonService(), "Select a file");
            var completed = new TaskCompletionSource<ComparisonDocument>(TaskCreationOptions.RunContinuationsAsynchronously);
            workflow.DocumentCompleted += document => completed.TrySetResult(document);
            workflow.Show(git, location, request, status.Head, item.Conflict);
            var shown = await completed.Task.WaitAsync(TimeSpan.FromSeconds(30), TestContext.Current.CancellationToken);
            Assert.Equal(label, workflow.Conflict?.Label);

            // Line for line what `git diff HEAD -- path` prints.
            var patch = TestGit.Run(repo, "diff", "--no-color", "HEAD", "--", path).Split('\n');
            var added = patch.Where(line => line.StartsWith('+') && !line.StartsWith("+++", StringComparison.Ordinal)).Select(line => line[1..]).ToArray();
            var removed = patch.Where(line => line.StartsWith('-') && !line.StartsWith("---", StringComparison.Ordinal)).Select(line => line[1..]).ToArray();
            Assert.Equal(added, shown.After.Where(row => row.Kind == PatchLineKind.Added).Select(row => row.Text));
            Assert.Equal(removed, shown.Before.Where(row => row.Kind == PatchLineKind.Removed).Select(row => row.Text));
            if (path is "both.txt" or "added.txt")
            {
                Assert.Contains("<<<<<<< HEAD", added);
                Assert.Contains("=======", added);
            }
            if (added.Length + removed.Length == 0)
                Assert.Equal(item.Conflict!.EmptyText, workflow.State.Message);
            else
                Assert.NotEqual("No textual changes", workflow.State.Message);
        }
        Assert.StartsWith("Deleted on the other side. This checkout still has the file.",
            ConflictKind.For('U', 'D').EmptyText, StringComparison.Ordinal);
    }
}
