using System.Diagnostics;
using System.Text;
using System.Text.Json.Nodes;

namespace GitWorktreeClient.Bench.Fixtures;

/// <summary>
/// Small repository for write scenarios. Layout under the output directory:
/// remote.git (bare, upstream), work (main checkout), wt-feature (linked), wt-locked (linked, locked).
/// work has staged, unstaged and untracked changes; main is one commit ahead of origin/main;
/// bench/other is a local branch without a worktree that differs only by one added file.
/// </summary>
internal static class DisposableFixture
{
    private static readonly UTF8Encoding Utf8 = new(false);

    public static JsonObject Create(string outDir, bool quiet = false)
    {
        var watch = Stopwatch.StartNew();
        outDir = Path.GetFullPath(outDir);
        ScaleFixture.PrepareOutput(outDir, force: true);
        var remote = Path.Combine(outDir, "remote.git");
        var work = Path.Combine(outDir, "work");
        Directory.CreateDirectory(remote);
        Directory.CreateDirectory(work);
        var tick = 0;
        Dictionary<string, string?> Dated()
        {
            var date = $"{1_700_000_000 + 60 * tick++} +0000";
            return new() { ["GIT_AUTHOR_DATE"] = date, ["GIT_COMMITTER_DATE"] = date };
        }
        void Git(string dir, params string[] args) => GitCli.Run(dir, Dated(), args);
        void Put(string relative, string text)
        {
            var path = Path.Combine(work, relative);
            Directory.CreateDirectory(Path.GetDirectoryName(path)!);
            File.WriteAllText(path, text, Utf8);
        }

        Git(remote, "init", "-q", "--bare", "-b", "main");
        Git(work, "init", "-q", "-b", "main");
        foreach (var (key, value) in ScaleFixture.FixtureConfig)
            Git(work, "config", key, value);
        Put("README.md", "# Disposable bench fixture\n");
        for (var i = 0; i < 20; i++)
            Put($"src/f{i}.txt", $"file {i}\n" + string.Concat(Enumerable.Range(1, 30).Select(line => $"line {line} of file {i}\n")));
        Put("docs/name with space.md", "# Space\n");
        Put("docs/Ünïcødé.md", "# Unicode\n");
        Git(work, "add", "-A");
        Git(work, "commit", "-q", "-m", "Initial commit");
        Put("src/f0.txt", "file 0 revised\n");
        Git(work, "commit", "-q", "-am", "Second commit");
        Git(work, "remote", "add", "origin", remote);
        Git(work, "push", "-q", "-u", "origin", "main");

        Git(work, "branch", "bench/other");
        Git(work, "switch", "-q", "bench/other");
        Put("src/other-branch.txt", "only on bench/other\n");
        Git(work, "add", "src/other-branch.txt");
        Git(work, "commit", "-q", "-m", "Commit on bench/other");
        Git(work, "switch", "-q", "main");

        Put("src/f19.txt", "local commit not yet pushed\n");
        Git(work, "commit", "-q", "-am", "Local commit ahead of origin");

        Git(work, "worktree", "add", "-q", "-b", "feature/linked", Path.Combine(outDir, "wt-feature"));
        Git(work, "worktree", "add", "-q", "-b", "feature/locked", Path.Combine(outDir, "wt-locked"));
        Git(work, "worktree", "lock", "--reason", "bench fixture lock", Path.Combine(outDir, "wt-locked"));

        // Staged: a modification and a new file. Unstaged: two modifications. Untracked: two files.
        Put("src/f1.txt", "staged edit of file 1\n");
        Put("src/new-staged.txt", "new staged file\n");
        Git(work, "add", "src/f1.txt", "src/new-staged.txt");
        Put("src/f2.txt", File.ReadAllText(Path.Combine(work, "src/f2.txt")) + "unstaged line in file 2\n");
        Put("src/f3.txt", File.ReadAllText(Path.Combine(work, "src/f3.txt")) + "unstaged line in file 3\n");
        Put("src/untracked-1.txt", "untracked\n");
        Put("notes/untracked 2.txt", "untracked with space\n");

        var status = GitCli.Run(work, "status", "--porcelain=v2", "--branch");
        var manifest = new JsonObject
        {
            ["generator"] = ScaleFixture.GeneratorVersion + "/disposable",
            ["root"] = outDir,
            ["work"] = work,
            ["remote"] = remote,
            ["worktrees"] = new JsonArray(Path.Combine(outDir, "wt-feature"), Path.Combine(outDir, "wt-locked")),
            ["switchBranch"] = "bench/other",
            ["status"] = status,
            ["seconds"] = Math.Round(watch.Elapsed.TotalSeconds, 2),
        };
        File.WriteAllText(Path.Combine(outDir, "manifest.json"), manifest.ToJsonString(Json.Indented) + "\n");
        if (!quiet)
            Console.WriteLine(manifest.ToJsonString(Json.Indented));
        return manifest;
    }
}
