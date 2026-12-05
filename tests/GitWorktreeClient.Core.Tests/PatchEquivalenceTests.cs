using System.Text;

namespace GitWorktreeClient.Core.Tests;

/// <summary>In-process patches must be byte-identical to <c>git diff</c> with the same options.</summary>
public sealed class PatchEquivalenceTests
{
    private static string GitPatch(DiffRequest request)
    {
        var args = new List<string> { "--no-pager", "-c", "color.ui=false", "-c", "core.quotepath=false", "--literal-pathspecs" };
        args.AddRange(GitRepository.PatchArguments(request));
        return Sandbox.Run(request.Directory, [.. args]);
    }

    private static async Task<int> CompareCommitPatchesAsync(GitRepository core, string repo, int maxCommits = 200, int filesPerCommit = 12)
    {
        var location = await core.OpenAsync(repo);
        var native = 0;
        var log = Sandbox.Run(repo, "log", $"-{maxCommits}", "--first-parent", "--format=%H %P")
            .Split('\n', StringSplitOptions.RemoveEmptyEntries).Select(line => line.Split(' ', StringSplitOptions.RemoveEmptyEntries));
        foreach (var fields in log)
        {
            var commit = fields[0];
            var parent = fields.Length > 1 ? fields[1] : null;
            var files = Sandbox.Run(repo, parent == null
                    ? ["diff-tree", "--root", "--no-commit-id", "-r", "--name-only", "-z", commit]
                    : ["diff-tree", "-r", "--name-only", "-z", parent, commit])
                .Split('\0', StringSplitOptions.RemoveEmptyEntries).Take(filesPerCommit);
            foreach (var file in files)
            {
                var request = new DiffRequest(repo, file, null, DiffKind.Commit, commit, parent);
                if (core.TryReadSmallCommitPatch(location, request, CancellationToken.None) is not { } patch)
                    continue;
                native++;
                Assert.Equal(GitPatch(request), patch);
            }
        }
        return native;
    }

    private static string Lines(int count, Func<int, string> line) =>
        string.Concat(Enumerable.Range(0, count).Select(index => line(index) + "\n"));

    [Fact]
    public async Task Commit_and_worktree_patches_match_git_for_special_cases()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        var random = new Random(12345);
        string Word() => new(Enumerable.Range(0, random.Next(2, 9)).Select(_ => (char)('a' + random.Next(26))).ToArray());
        var functions = Lines(400, index => index % 17 == 0
            ? $"function_{index}(int value)   {new string(' ', index % 5)}" // trailing spaces after the cut
            : index % 23 == 0 ? $"$variable{index} = {string.Join(' ', Enumerable.Range(0, 20).Select(_ => Word()))}"
            : index % 29 == 0 ? $"_private{index} ünïcødé {new string('é', 60)} tail" // multibyte character at byte 80
            : $"\tbody {index} {Word()} {Word()}");
        sandbox.Write(repo, "src/functions.c", functions);
        sandbox.Write(repo, "eol/crlf.txt", Lines(50, index => $"line {index}\r").Replace("\r\n", "\r\n"));
        sandbox.Write(repo, "eol/no-newline.txt", "first\nsecond\nlast without newline");
        sandbox.Write(repo, "with space/file name.txt", Lines(30, index => $"space {index}"));
        sandbox.Write(repo, "unicode/Ünïcødé ファイル.txt", Lines(30, index => $"ユニコード {index}"));
        sandbox.Write(repo, "long/lines.txt", Lines(40, index => new string((char)('a' + index % 26), 10_000 + index * 7)));
        sandbox.Write(repo, "deleted.txt", Lines(10, index => $"deleted {index}"));
        sandbox.Write(repo, "big/rewrite.txt", Lines(30_000, index => $"original line {index} {Word()}"));
        sandbox.Commit(repo, "base");

        var edited = functions.Split('\n').ToList();
        for (var index = 3; index < edited.Count - 1; index += 31)
            edited[index] = edited[index] + " changed";
        edited.Insert(0, "inserted at the top");
        edited.RemoveRange(200, 3);
        sandbox.Write(repo, "src/functions.c", string.Join('\n', edited));
        sandbox.Write(repo, "eol/crlf.txt", Lines(52, index => $"line {(index == 7 ? "seven" : index)}\r"));
        sandbox.Write(repo, "eol/no-newline.txt", "first\nchanged\nlast without newline\n");
        sandbox.Write(repo, "with space/file name.txt", Lines(31, index => $"space {index * 2}"));
        sandbox.Write(repo, "unicode/Ünïcødé ファイル.txt", Lines(30, index => $"ユニコード {index} 変更"));
        sandbox.Write(repo, "long/lines.txt", Lines(40, index => new string((char)('a' + index % 26), 10_000 + index * 7 + (index % 3))));
        File.Delete(Path.Combine(repo, "deleted.txt"));
        sandbox.Write(repo, "added.txt", Lines(12, index => $"added {index}"));
        sandbox.Write(repo, "big/rewrite.txt", Lines(30_000, index => $"rewritten line {index} {Word()}"));
        sandbox.Commit(repo, "edits");

        sandbox.Write(repo, "eol/no-newline.txt", "first\nchanged\nnow without newline again");
        sandbox.Write(repo, "src/functions.c", string.Join('\n', edited.Select((line, index) => index % 97 == 5 ? "" : line)));
        sandbox.Commit(repo, "more edits");

        using var core = await TestEnvironment.CoreAsync(options => options.NativePatchByteLimit = 4 * 1024 * 1024);
        var native = await CompareCommitPatchesAsync(core, repo);
        Assert.True(native >= 15, $"native patches compared: {native}");

        // Worktree patches (index -> working file), including CRLF content and a no-newline end.
        var location = await core.OpenAsync(repo);
        sandbox.Write(repo, "src/functions.c", string.Join('\n', edited.Select((line, index) => index % 13 == 0 ? line + " worktree" : line)));
        sandbox.Write(repo, "eol/crlf.txt", Lines(53, index => $"line {(index == 9 ? "nine" : index)}\r"));
        sandbox.Write(repo, "eol/no-newline.txt", "first\nchanged in worktree");
        sandbox.Write(repo, "with space/file name.txt", Lines(31, index => $"space {index * 3}"));
        var worktreeNative = 0;
        foreach (var file in new[] { "src/functions.c", "eol/crlf.txt", "eol/no-newline.txt", "with space/file name.txt" })
        {
            var request = new DiffRequest(repo, file, null, DiffKind.Worktree);
            if (core.TryReadSmallWorkingPatch(location, request, CancellationToken.None) is not { } patch)
                continue;
            worktreeNative++;
            Assert.Equal(GitPatch(request), patch);
        }
        Assert.True(worktreeNative >= 3, $"native worktree patches compared: {worktreeNative}");
    }

    [Fact]
    public async Task Patch_read_options_deliver_complete_lines_and_carriage_returns_on_both_routes()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "long.txt", Lines(6, index => new string((char)('a' + index), 10_000 + index * 3_000)));
        sandbox.Write(repo, "eol.txt", "one\ntwo\nthree\n");
        var first = sandbox.Commit(repo, "base");
        sandbox.Write(repo, "long.txt", Lines(6, index => new string((char)('a' + index), 10_000 + index * 3_000) + (index == 2 ? "!" : "")));
        sandbox.Write(repo, "eol.txt", "one\r\ntwo\nthree\n");
        var second = sandbox.Commit(repo, "edit");
        using var core = await TestEnvironment.CoreAsync();
        var location = await core.OpenAsync(repo);

        async Task<string[]> Read(IAsyncEnumerable<PatchLine> lines)
        {
            var result = new List<string>();
            await foreach (var line in lines)
                result.Add($"{line.Kind}|{line.OldLine}|{line.NewLine}|{line.Text}");
            return [.. result];
        }

        foreach (var path in new[] { "long.txt", "eol.txt" })
        {
            var request = new DiffRequest(repo, path, null, DiffKind.Commit, second, first);
            Assert.NotNull(core.TryReadSmallCommitPatch(location, request, CancellationToken.None)); // in-process route available
            foreach (var options in new[] { PatchReadOptions.Default, PatchReadOptions.Complete, new PatchReadOptions(100) })
                Assert.Equal(await Read(core.ReadDiffLinesAsync(request, options)), await Read(core.ReadPreviewDiffLinesAsync(location, request, options)));
        }

        var longRequest = new DiffRequest(repo, "long.txt", null, DiffKind.Commit, second, first);
        var complete = await Read(core.ReadPreviewDiffLinesAsync(location, longRequest, PatchReadOptions.Complete));
        Assert.Contains(complete, line => line.EndsWith(new string('c', 16_000) + "!", StringComparison.Ordinal));
        Assert.DoesNotContain(complete, line => line.EndsWith("[line shortened]", StringComparison.Ordinal));
        Assert.Contains(await Read(core.ReadPreviewDiffLinesAsync(location, longRequest)), line => line.EndsWith("  [line shortened]", StringComparison.Ordinal));

        var eolRequest = new DiffRequest(repo, "eol.txt", null, DiffKind.Commit, second, first);
        var kept = await Read(core.ReadPreviewDiffLinesAsync(location, eolRequest, PatchReadOptions.Complete));
        Assert.Contains("Added||1|+one\r", kept);
        Assert.Contains("Removed|1||-one", kept);
        Assert.DoesNotContain(await Read(core.ReadPreviewDiffLinesAsync(location, eolRequest)), line => line.Contains('\r'));
    }

    [Fact]
    public async Task Index_abbreviations_follow_the_object_count_and_stay_unique()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        // Enough packed objects for Git's automatic abbreviation to exceed seven digits (2^16 objects -> 9).
        var stream = new StringBuilder();
        stream.Append("commit refs/heads/main\ncommitter T <t@example.invalid> 1600000000 +0000\ndata 4\nmany\n");
        for (var index = 0; index < 70_000; index++)
        {
            var content = $"{index}\n";
            stream.Append($"M 100644 inline objects/{index / 1000}/{index}.txt\ndata {Encoding.UTF8.GetByteCount(content)}\n{content}\n");
        }
        stream.Append('\n');
        Sandbox.RunInput(repo, stream.ToString(), "fast-import", "--quiet");
        Sandbox.Run(repo, "reset", "--quiet", "--hard", "main");
        sandbox.Write(repo, "objects/0/5.txt", "five changed\n");
        sandbox.Write(repo, "loose.txt", "a loose object\n");
        sandbox.Commit(repo, "loose objects next to packed ones");

        using var core = await TestEnvironment.CoreAsync(options => options.NativePatchByteLimit = 4 * 1024 * 1024);
        Assert.True(await CompareCommitPatchesAsync(core, repo, 2) >= 2);
        Assert.Equal(9, GitAbbreviation.Cached(Path.Combine(repo, ".git"))!.Value.MinimumLength);
    }

    [Theory]
    [InlineData("C:\\dev\\gwc-fixtures\\medium\\repo", 40)]
    [InlineData("C:\\dev\\gwc-fixtures\\large\\repo", 16)]
    public async Task Fixture_history_patches_match_git(string fixture, int commits)
    {
        if (!Directory.Exists(fixture))
            Assert.Skip($"fixture {fixture} is not present");
        using var core = await TestEnvironment.CoreAsync(options => options.NativePatchByteLimit = 4 * 1024 * 1024);
        Assert.True(await CompareCommitPatchesAsync(core, fixture, commits) > 0);
    }
}
