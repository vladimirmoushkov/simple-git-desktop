using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Comparison;

namespace GitWorktreeClient.Workspace.Tests;

/// <summary>
/// "No newline at end of file" (PARITY §8) against real Git: the side whose changed last line has no terminator carries
/// the tag, exactly where <c>git diff</c> prints its "\ No newline at end of file" marker; an unchanged last line
/// without one shows nothing; a CRLF line that loses its terminator is not called "CRLF → LF".
/// </summary>
[Collection("real git")]
public sealed class ComparisonNewlineGitTests : IDisposable
{
    private readonly string _root = TestGit.NewRoot();

    public void Dispose() => TestGit.Delete(_root);

    [Theory]
    [InlineData("crlf-to-none.txt", "keep\r\nlast\r\n", "keep\r\nlast", false, true)]
    [InlineData("lf-to-none.txt", "keep\nlast\n", "keep\nlast", false, true)]
    [InlineData("none-to-lf.txt", "keep\nlast", "keep\nlast\n", true, false)]
    [InlineData("none-both-changed.txt", "keep\nold last", "keep\nnew last", true, true)]
    [InlineData("none-both-unchanged.txt", "first\nlast", "changed\nlast", false, false)]
    public async Task The_side_without_a_final_newline_is_tagged_where_git_marks_it(string file, string committed, string working,
        bool beforeTagged, bool afterTagged)
    {
        var repo = TestGit.NewRepository(_root, Path.GetFileNameWithoutExtension(file));
        TestGit.Run(repo, "config", "core.autocrlf", "false");
        await File.WriteAllTextAsync(Path.Combine(repo, file), committed, TestContext.Current.CancellationToken);
        TestGit.Run(repo, "add", file);
        TestGit.Run(repo, "commit", "-q", "-m", "base");
        await File.WriteAllTextAsync(Path.Combine(repo, file), working, TestContext.Current.CancellationToken);

        // Git's own patch: which side's line the marker follows.
        var patch = TestGit.Run(repo, "diff", "--no-color", "--", file).Split('\n');
        var marked = patch.Select((line, index) => (line, index))
            .Where(entry => entry.line.StartsWith("\\ No newline", StringComparison.Ordinal))
            .Select(entry => patch[entry.index - 1][0]).ToArray();
        Assert.Equal(beforeTagged, marked.Contains('-'));
        Assert.Equal(afterTagged, marked.Contains('+'));

        var git = new GitRepository(TestGit.Executable);
        var location = await git.OpenAsync(repo);
        var request = new DiffRequest(repo, file, null, DiffKind.Worktree);
        foreach (var lines in new[]
                 {
                     git.ReadPreviewDiffLinesAsync(location, request, PatchReadOptions.Complete, TestContext.Current.CancellationToken),
                     git.ReadDiffLinesAsync(request, PatchReadOptions.Complete, TestContext.Current.CancellationToken)
                 })
        {
            var document = new ComparisonDocument(ComparisonKey.ForTest(), request);
            await ComparisonBuilder.BuildAsync(lines, document, TestContext.Current.CancellationToken);
            Assert.Equal(ComparisonStatus.Complete, document.Status);
            var before = document.Before.Where(row => row.InvisibleChange == ComparisonBuilder.NoNewlineNote).ToArray();
            var after = document.After.Where(row => row.InvisibleChange == ComparisonBuilder.NoNewlineNote).ToArray();
            Assert.Equal(beforeTagged ? 1 : 0, before.Length);
            Assert.Equal(afterTagged ? 1 : 0, after.Length);
            Assert.All(before, row => Assert.Equal(PatchLineKind.Removed, row.Kind));
            Assert.All(after, row => Assert.Equal(PatchLineKind.Added, row.Kind));
            Assert.All(before.Concat(after), row => Assert.Equal("last", row.Text.Split(' ')[^1]));
            Assert.DoesNotContain(document.Before.Concat(document.After), row => row.InvisibleChange is "CRLF → LF" or "LF → CRLF");
            Assert.DoesNotContain(document.Unified, row => row.IsNote && row.HiddenLines == 0);
        }
    }
}
