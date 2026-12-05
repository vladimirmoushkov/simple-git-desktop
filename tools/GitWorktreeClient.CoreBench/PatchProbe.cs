using System.Diagnostics;
using System.Text;
using LibGit2Sharp;

namespace GitWorktreeClient.CoreBench;

/// <summary>
/// Read-only probe: libgit2 patch text vs <c>git diff</c> for every modified text file in the first commits
/// of a repository's history. Reports where the two differ (headers, hunk headers, hunk bodies).
/// </summary>
internal static class PatchProbe
{
    private static readonly string[] Flags = ["--no-color", "--no-ext-diff", "--no-textconv", "--no-relative",
        "--diff-algorithm=myers", "--src-prefix=a/", "--dst-prefix=b/", "--output-indicator-new=+",
        "--output-indicator-old=-", "--output-indicator-context= ", "--submodule=short", "-M", "-l500", "--unified=3"];

    public static int Run(string git, string path, int commits, long maxSize)
    {
        using var repo = new Repository(path);
        var walked = 0;
        int same = 0, headerOnly = 0, body = 0;
        foreach (var commit in repo.Commits.QueryBy(new CommitFilter { FirstParentOnly = true }).Take(commits))
        {
            walked++;
            var parent = commit.Parents.FirstOrDefault();
            if (parent == null)
                continue;
            using var changes = repo.Diff.Compare<TreeChanges>(parent.Tree, commit.Tree);
            foreach (var change in changes.Modified)
            {
                if (change.Mode != Mode.NonExecutableFile || change.OldMode != Mode.NonExecutableFile)
                    continue;
                var before = repo.Lookup<Blob>(change.OldOid);
                var after = repo.Lookup<Blob>(change.Oid);
                if (before.Size > maxSize || after.Size > maxSize || before.IsBinary || after.IsBinary)
                    continue;
                using var patch = repo.Diff.Compare<Patch>(parent.Tree, commit.Tree, [change.Path],
                    new ExplicitPathsOptions { ShouldFailOnUnmatchedPath = false },
                    new CompareOptions { IndentHeuristic = true, Similarity = SimilarityOptions.None });
                var native = patch.Content;
                var cli = GitDiff(git, path, parent.Sha, commit.Sha, change.Path);
                if (native == cli)
                {
                    same++;
                    continue;
                }
                var nativeLines = native.Split('\n');
                var cliLines = cli.Split('\n');
                var first = Enumerable.Range(0, Math.Min(nativeLines.Length, cliLines.Length))
                    .FirstOrDefault(index => nativeLines[index] != cliLines[index], -1);
                var inHeader = first is >= 0 and < 4;
                var bodyDiffers = nativeLines.Skip(4).SequenceEqual(cliLines.Skip(4)) == false;
                if (bodyDiffers)
                    body++;
                else
                    headerOnly++;
                Console.WriteLine($"{commit.Sha[..10]} {change.Path} ({before.Size}->{after.Size} bytes): " +
                                  $"{(bodyDiffers ? "BODY" : "header")} differs at line {first}: native «{Show(nativeLines, first)}» git «{Show(cliLines, first)}»");
            }
        }
        Console.WriteLine($"{walked} commits: {same} identical, {headerOnly} differ only in the four header lines, {body} differ in the body");
        return body == 0 ? 0 : 1;
    }

    private static string Show(string[] lines, int index) =>
        index < 0 ? "(length)" : index < lines.Length ? lines[index].Length > 120 ? lines[index][..120] + "…" : lines[index] : "(end)";

    private static string GitDiff(string git, string directory, string parent, string commit, string path)
    {
        var info = new ProcessStartInfo(git)
        {
            WorkingDirectory = directory, RedirectStandardOutput = true, RedirectStandardError = true,
            StandardOutputEncoding = new UTF8Encoding(false), UseShellExecute = false, CreateNoWindow = true
        };
        info.Environment["GIT_OPTIONAL_LOCKS"] = "0";
        info.Environment["LC_ALL"] = "C";
        foreach (var arg in new[] { "--no-pager", "-c", "color.ui=false", "-c", "core.quotepath=false", "--literal-pathspecs", "diff" }
                     .Concat(Flags).Concat([parent, commit, "--", path]))
            info.ArgumentList.Add(arg);
        using var process = Process.Start(info)!;
        var output = process.StandardOutput.ReadToEndAsync();
        process.StandardError.ReadToEnd();
        process.WaitForExit();
        return output.Result;
    }
}
