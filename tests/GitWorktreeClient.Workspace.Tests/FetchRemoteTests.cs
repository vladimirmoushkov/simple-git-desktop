using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Header;

namespace GitWorktreeClient.Workspace.Tests;

/// <summary>
/// "Fetch" runs one plain <c>git fetch</c>, which contacts the branch's remote, not every remote (QA D13): the command's
/// description and the sync tooltip name the remote Git actually contacts, checked against <c>git fetch --dry-run -v</c>.
/// </summary>
[Collection("HeaderGit")]
public sealed class FetchRemoteTests
{
    [Fact]
    public void The_fetch_text_names_the_remote_git_contacts()
    {
        var main = GitSandbox.Init("fetch-remote");
        var parent = Path.GetDirectoryName(main)!;
        string Bare(string name)
        {
            var path = Path.Combine(parent, name + ".git");
            GitSandbox.Run(parent, "clone", "--quiet", "--bare", main, path);
            return path;
        }
        var origin = Bare("origin");
        var slow = Bare("slow");
        GitSandbox.Run(main, "remote", "add", "origin", origin);
        GitSandbox.Run(main, "remote", "add", "slow", slow);
        GitSandbox.Run(main, "fetch", "--quiet", "--all");
        string[] remotes = ["origin", "slow"];

        // Tracking origin/main, as in QA's repository: "Fetch from origin", and Git contacts origin only.
        GitSandbox.Run(main, "branch", "--quiet", "--set-upstream-to=origin/main");
        AssertNamesContacted(main, Status("origin/main"), remotes, "origin", origin);

        // Tracking slow/main: the branch's remote.
        GitSandbox.Run(main, "branch", "--quiet", "--set-upstream-to=slow/main");
        AssertNamesContacted(main, Status("slow/main"), remotes, "slow", slow);

        // No upstream: origin.
        GitSandbox.Run(main, "branch", "--quiet", "--unset-upstream");
        AssertNamesContacted(main, Status(null), remotes, "origin", origin);

        // No upstream and a single remote that is not origin: that remote.
        GitSandbox.Run(main, "remote", "remove", "origin");
        AssertNamesContacted(main, Status(null), ["slow"], "slow", slow);
    }

    [Fact]
    public void The_description_before_the_remotes_are_known_promises_no_more_than_one_fetch()
    {
        var pending = SyncRules.Compute(Status("origin/main"), true, null);
        Assert.Equal(SyncRules.FetchDefault, pending.FetchDescription);
        Assert.DoesNotContain("every", SyncRules.FetchDefault, StringComparison.Ordinal);
        Assert.Equal("upstream/team", SyncRules.FetchRemote(Status("upstream/team/feature"), ["upstream", "upstream/team"]));
        Assert.Null(SyncRules.FetchRemote(Status(null), ["one", "two"]));
        var bare = SyncRules.Compute(new RepositoryStatus("0123456789012345678901234567890123456789", null, null, 0, 0, [], null), false,
            ["origin", "slow"]);
        Assert.Equal(SyncVerb.Fetch, bare.Verb);
        Assert.StartsWith("Fetch from origin", bare.Tooltip, StringComparison.Ordinal);
    }

    private static RepositoryStatus Status(string? upstream) =>
        new("0123456789012345678901234567890123456789", "main", upstream, 0, 0, [], null);

    private static void AssertNamesContacted(string directory, RepositoryStatus status, IReadOnlyList<string> remotes, string expected,
        string url)
    {
        var (code, _, error) = GitSandbox.TryRun(directory, "fetch", "--dry-run", "-v");
        Assert.Equal(0, code);
        var contacted = error.Split('\n').Where(line => line.StartsWith("From ", StringComparison.Ordinal))
            .Select(line => line[5..].Trim()).ToArray();
        var single = Assert.Single(contacted);
        // Git shows the URL without its ".git" suffix.
        static string Key(string path) => Path.ChangeExtension(Path.GetFullPath(path).TrimEnd('\\', '/'), null);
        Assert.Equal(Key(url), Key(single), ignoreCase: true);
        Assert.Equal(expected, SyncRules.FetchRemote(status, remotes));
        Assert.Equal($"Fetch from {expected}", SyncRules.Compute(status, true, remotes).FetchDescription);
    }
}
