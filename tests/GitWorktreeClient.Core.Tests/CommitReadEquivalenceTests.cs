using System.Text;

namespace GitWorktreeClient.Core.Tests;

/// <summary>Commit file lists and syntax sources: every route must return what Git's command line returns.</summary>
public sealed class CommitReadEquivalenceTests
{
    /// <summary>A history with every kind of change a file list can show.</summary>
    private static (string Repo, List<Commit> Commits) BuildHistory(Sandbox sandbox)
    {
        var repo = sandbox.Init();
        sandbox.Write(repo, "a.txt", "alpha\n");
        sandbox.Write(repo, "docs/old name.md", string.Join("\n", Enumerable.Range(0, 40).Select(i => $"line {i} of the renamed file")) + "\n");
        sandbox.Write(repo, "copy-source.txt", string.Join("\n", Enumerable.Range(0, 40).Select(i => $"copy {i}")) + "\n");
        sandbox.Write(repo, "unicode/Ünïcødé ファイル.txt", "u\n");
        sandbox.Write(repo, "with space/file name.txt", "s\n");
        sandbox.Write(repo, "type.txt", "becomes a link\n");
        sandbox.WriteBytes(repo, "binary.bin", [0, 1, 2, 3, 0, 255]);
        sandbox.Commit(repo, "root");

        sandbox.Write(repo, "a.txt", "alpha\nbeta\n");
        sandbox.Commit(repo, "modify");

        Sandbox.Run(repo, "mv", "docs/old name.md", "docs/renamed file.md");
        sandbox.Write(repo, "docs/renamed file.md", File.ReadAllText(Path.Combine(repo, "docs/renamed file.md")) + "edited\n");
        sandbox.Commit(repo, "rename with edit");

        File.Copy(Path.Combine(repo, "copy-source.txt"), Path.Combine(repo, "copied.txt"));
        File.Delete(Path.Combine(repo, "a.txt"));
        sandbox.Write(repo, "unicode/Ünïcødé ファイル.txt", "u2\n");
        sandbox.Write(repo, "with space/file name.txt", "s2\n");
        sandbox.WriteBytes(repo, "binary.bin", [0, 9, 9, 9]);
        sandbox.Commit(repo, "copy, delete, unicode, binary");

        // Type change (file -> symbolic link) and a gitlink, written through the index so no file system support is needed.
        var blob = Sandbox.RunInput(repo, "a.txt", "hash-object", "-w", "--stdin").Trim();
        Sandbox.Run(repo, "update-index", "--cacheinfo", $"120000,{blob},type.txt");
        var head = Sandbox.Run(repo, "rev-parse", "HEAD").Trim();
        Sandbox.Run(repo, "update-index", "--add", "--cacheinfo", $"160000,{head},vendor/submodule");
        Sandbox.Run(repo, "update-index", "--chmod=+x", "copied.txt");
        Sandbox.Run(repo, "commit", "--quiet", "-m", "type change, gitlink, mode change");
        Sandbox.Run(repo, "reset", "--quiet", "--hard");

        Sandbox.Run(repo, "checkout", "--quiet", "-b", "side", "main~1");
        sandbox.Write(repo, "side.txt", "side\n");
        sandbox.Commit(repo, "side");
        Sandbox.Run(repo, "checkout", "--quiet", "-b", "third", "main~1");
        sandbox.Write(repo, "third.txt", "third\n");
        sandbox.Commit(repo, "third");
        Sandbox.Run(repo, "checkout", "--quiet", "-b", "topic", "main");
        sandbox.Write(repo, "topic.txt", "topic\n");
        sandbox.Commit(repo, "topic");
        Sandbox.Run(repo, "checkout", "--quiet", "main");
        Sandbox.Run(repo, "merge", "--quiet", "--no-edit", "side", "third"); // octopus: three parents
        Sandbox.Run(repo, "merge", "--quiet", "--no-edit", "--no-ff", "topic");
        sandbox.Write(repo, "after-merge.txt", "x\n");
        sandbox.Commit(repo, "after merges");

        var log = Sandbox.Run(repo, "log", "--all", "--format=%H %P");
        var commits = log.Split('\n', StringSplitOptions.RemoveEmptyEntries).Select(line => line.Split(' ', StringSplitOptions.RemoveEmptyEntries))
            .Select(fields => new Commit(fields[0], fields[1..], "a", "d", "s")).ToList();
        return (repo, commits);
    }

    private static string Describe(IReadOnlyList<CommitFile> files) => string.Join("\n", files);

    [Fact]
    public async Task File_lists_match_git_for_every_commit_and_parent()
    {
        using var sandbox = new Sandbox();
        var (repo, commits) = BuildHistory(sandbox);
        using var command = await TestEnvironment.CoreAsync(options => options.CommitFiles = ReadRoute.Command);
        using var native = await TestEnvironment.CoreAsync(options => options.CommitFiles = ReadRoute.Native);
        using var helper = await TestEnvironment.CoreAsync(options => options.CommitFiles = ReadRoute.Helper);
        using var auto = await TestEnvironment.CoreAsync();
        var location = await command.OpenAsync(repo);
        var helperAnswers = 0;
        foreach (var commit in commits)
        {
            foreach (var parent in commit.Parents.Count == 0 ? new string?[] { null } : commit.Parents.Cast<string?>())
            {
                var expected = Describe(await command.ListCommitFilesAsync(location, commit, parent));
                Assert.Equal(expected, Describe(await native.ListCommitFilesAsync(location, commit, parent)));
                Assert.Equal(expected, Describe(await helper.ListCommitFilesAsync(location, commit, parent)));
                Assert.Equal(expected, Describe(await auto.ListCommitFilesAsync(location, commit, parent)));
                if (await helper.TryListCommitFilesWithHelperAsync(location, commit.Id, parent, CancellationToken.None) is { } direct)
                {
                    Assert.Equal(expected, Describe(direct));
                    helperAnswers++;
                }
            }
        }
        Assert.True(helperAnswers >= commits.Count, "the helper answered (not only the fallback)");
        Assert.Contains(commits, commit => commit.Parents.Count == 3);
    }

    [Fact]
    public async Task Porcelain_only_settings_send_parent_comparisons_to_the_command_line()
    {
        using var sandbox = new Sandbox();
        var (repo, commits) = BuildHistory(sandbox);
        Sandbox.Run(repo, "config", "diff.relative", "true");
        using var helper = await TestEnvironment.CoreAsync(options => options.CommitFiles = ReadRoute.Helper);
        var location = await helper.OpenAsync(repo);
        var withParent = commits.First(commit => commit.Parents.Count == 1);
        Assert.Null(await helper.TryListCommitFilesWithHelperAsync(location, withParent.Id, withParent.Parents[0], CancellationToken.None));
    }

    [Fact]
    public async Task Syntax_sources_match_cat_file_for_every_kind_and_side()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "plain.cs", "class A {}\n");
        sandbox.WriteBytes(repo, "bom.txt", [0xEF, 0xBB, 0xBF, (byte)'h', (byte)'i', (byte)'\n']);
        sandbox.WriteBytes(repo, "utf16.txt", [0xFF, 0xFE, (byte)'h', 0, (byte)'i', 0]);
        sandbox.WriteBytes(repo, "zero.bin", [1, 0, 2]);
        sandbox.Write(repo, "Ünïcødé dir/fïle ✓.txt", "ü\n");
        sandbox.Write(repo, "big.txt", new string('x', 2 * 1024 * 1024 + 10));
        sandbox.Write(repo, "conflict.txt", "base\n");
        var first = sandbox.Commit(repo, "first");
        sandbox.Write(repo, "plain.cs", "class A { int x; }\n");
        sandbox.Write(repo, "added.txt", "added\n");
        var second = sandbox.Commit(repo, "second");
        sandbox.Write(repo, "plain.cs", "class A { int y; }\n");
        Sandbox.Run(repo, "add", "plain.cs");
        sandbox.Write(repo, "plain.cs", "class A { int z; }\n");

        using var command = await TestEnvironment.CoreAsync(options => options.ObjectContent = ReadRoute.Command);
        using var helper = await TestEnvironment.CoreAsync(options => options.ObjectContent = ReadRoute.Helper);
        var paths = new[] { "plain.cs", "bom.txt", "utf16.txt", "zero.bin", "Ünïcødé dir/fïle ✓.txt", "big.txt", "missing.txt", "added.txt", "conflict.txt" };
        var requests = paths.SelectMany(path => new[]
        {
            new DiffRequest(repo, path, null, DiffKind.Worktree),
            new DiffRequest(repo, path, null, DiffKind.Index),
            new DiffRequest(repo, path, null, DiffKind.Commit, second, first),
            new DiffRequest(repo, path, null, DiffKind.Commit, first),
            new DiffRequest(repo, path, "plain.cs", DiffKind.Worktree)
        }).ToArray();

        async Task CompareAll()
        {
            foreach (var request in requests)
                foreach (var old in new[] { true, false })
                    Assert.Equal(await command.ReadDiffSideAsync(request, old), await helper.ReadDiffSideAsync(request, old));
        }

        await CompareAll();
        Assert.True(helper.HelpersStarted > 0);

        // HEAD and the index move between requests; a long-lived helper must not answer from old state.
        Sandbox.Run(repo, "commit", "--quiet", "-m", "third");
        sandbox.Write(repo, "plain.cs", "class A { int w; }\n");
        Sandbox.Run(repo, "add", "plain.cs");
        await CompareAll();

        // A conflicted path has no stage-0 entry: Git's ":path" fails, so both answer null.
        sandbox.Commit(repo, "clean before branching");
        Sandbox.Run(repo, "checkout", "--quiet", "-b", "other", second);
        sandbox.Write(repo, "conflict.txt", "other\n");
        sandbox.Commit(repo, "other");
        Sandbox.Run(repo, "checkout", "--quiet", "main");
        sandbox.Write(repo, "conflict.txt", "main\n");
        sandbox.Commit(repo, "main side");
        try { Sandbox.Run(repo, "merge", "--quiet", "other"); } catch (InvalidOperationException) { }
        await CompareAll();
    }
}
