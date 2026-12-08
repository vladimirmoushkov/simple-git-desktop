using System.Diagnostics;
using SimpleGit.Core;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Settings;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// A disposable repository for the sync button's commits card and the Commit button's label, built with the Git CLI
/// under %TEMP% with a bare remote and a private global configuration (<c>GIT_CONFIG_GLOBAL</c> points at a file in the
/// fixture while it exists and is restored afterwards; the user's configuration and credentials are never read or
/// changed). One worktree per state, so the checks and renders switch state by opening another worktree:
/// <list type="bullet">
/// <item><c>plum</c> on <c>main</c>: up to date with origin/main, last fetched 12 minutes ago;</item>
/// <item><c>plum-ahead</c> on <c>feature/redirect-cleanup</c>: 2 commits to push, 2 files staged;</item>
/// <item><c>plum-many</c> on <c>feature/bulk-import</c>: 9 commits to push (six rows and "and 3 more");</item>
/// <item><c>plum-behind</c> on <c>feature/search-index</c>: 3 commits to pull, by Mira Okafor;</item>
/// <item><c>plum-diverged</c> on <c>release/2.4</c>: 2 to push and 3 to pull;</item>
/// <item><c>plum-publish</c> on <c>docs/getting-started</c>: no upstream, 3 commits on no remote;</item>
/// <item><c>plum-heat-wave</c> on <c>feature/heat-wave</c>, 2 files staged; <c>plum-long</c> on a long branch name, 1 file
/// staged; <c>plum-detached</c> at a detached HEAD, 1 file staged (the composer's states).</item>
/// </list>
/// </summary>
internal sealed class SyncFixture : IDisposable
{
    public const string LongBranch = "feature/redirect-table-cleanup-for-the-legacy-documentation-site-and-old-blog-urls";

    private readonly string _git;
    private readonly string _config;
    private readonly (string Name, string? Value)[] _previous;
    private readonly DateTimeOffset _now = DateTimeOffset.UtcNow;

    private SyncFixture(string root, string git)
    {
        Root = root;
        _git = git;
        _config = Path.Combine(root, "gitconfig");
        _previous = [.. new[] { "GIT_CONFIG_GLOBAL", "GIT_CONFIG_NOSYSTEM", "GIT_TERMINAL_PROMPT" }
            .Select(name => (name, Environment.GetEnvironmentVariable(name)))];
    }

    public string Root { get; }
    public string Origin => Path.Combine(Root, "remotes", "plum.git");
    public string Main => Path.Combine(Root, "plum");
    public string Ahead => Worktree("ahead");
    public string Many => Worktree("many");
    public string Behind => Worktree("behind");
    public string Diverged => Worktree("diverged");
    public string Publish => Worktree("publish");
    public string HeatWave => Worktree("heat-wave");
    public string Long => Worktree("long");
    public string Detached => Worktree("detached");

    private string Worktree(string name) => Path.Combine(Root, "worktrees", $"plum-{name}");

    public static SyncFixture Create()
    {
        var git = GitRepository.FindGit() ?? throw new InvalidOperationException("Git is required for the sync fixture.");
        // %TEMP% in its long form (Path.GetTempPath can be an 8.3 short path, which Git reports differently).
        var temp = OperatingSystem.IsWindows()
            ? Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Temp")
            : Path.GetTempPath();
        var root = Path.Combine(temp, $"simplegit-sync-{Environment.ProcessId}-{Guid.NewGuid():N}"[..34]);
        Directory.CreateDirectory(root);
        var fixture = new SyncFixture(root, git);
        File.WriteAllText(fixture._config,
            "[user]\n\tname = Alex Morgan\n\temail = alex@example.com\n[init]\n\tdefaultBranch = main\n" +
            "[advice]\n\tdetachedHead = false\n[gc]\n\tauto = 0\n[maintenance]\n\tauto = false\n[core]\n\tautocrlf = false\n" +
            "[protocol \"file\"]\n\tallow = always\n[credential]\n\thelper =\n");
        // This process and every Git it starts (Core inherits the environment) use the fixture's configuration.
        Environment.SetEnvironmentVariable("GIT_CONFIG_GLOBAL", fixture._config);
        Environment.SetEnvironmentVariable("GIT_CONFIG_NOSYSTEM", "1");
        Environment.SetEnvironmentVariable("GIT_TERMINAL_PROMPT", "0");
        try
        {
            fixture.Build();
        }
        catch
        {
            fixture.Dispose();
            throw;
        }
        return fixture;
    }

    private void Build()
    {
        Directory.CreateDirectory(Path.GetDirectoryName(Origin)!);
        Git(Root, "init", "--bare", "--quiet", Origin);
        Git(Root, "init", "--quiet", Main);
        Commit(Main, "README.md", "# plum\n", "Initial commit", TimeSpan.FromDays(40));
        Commit(Main, "docs/redirects.md", "old -> new\n", "Add the redirect notes", TimeSpan.FromDays(30));
        Git(Main, "remote", "add", "origin", Origin);
        Git(Main, "push", "--quiet", "-u", "origin", "main");
        Directory.CreateDirectory(Path.Combine(Root, "worktrees"));

        // Published branches, each in its own worktree tracking origin.
        foreach (var (name, branch) in new[]
                 {
                     ("ahead", "feature/redirect-cleanup"), ("many", "feature/bulk-import"), ("behind", "feature/search-index"),
                     ("diverged", "release/2.4")
                 })
        {
            Git(Main, "branch", branch, "main");
            Git(Main, "push", "--quiet", "-u", "origin", branch);
            Git(Main, "worktree", "add", "--quiet", Worktree(name), branch);
        }

        // The remote gains commits by Mira Okafor on the behind and diverged branches.
        var other = Path.Combine(Root, "scratch-clone");
        Git(Root, "clone", "--quiet", Origin, other);
        foreach (var (branch, subjects) in new[]
                 {
                     ("feature/search-index", new[] { "Index the archived posts", "Rank exact title matches first", "Drop the stale search cache" }),
                     ("release/2.4", new[] { "Bump the version to 2.4.1", "Note the redirect fix in the changelog", "Pin the docs theme" })
                 })
        {
            Git(other, "checkout", "--quiet", branch);
            var age = 5.0;
            foreach (var subject in subjects)
                Commit(other, "notes.md", $"{subject}\n", subject, TimeSpan.FromHours(age -= 1.5), "Mira Okafor", "mira@example.com");
            Git(other, "push", "--quiet", "origin", branch);
        }
        HeaderFixture.DeleteDirectory(other);

        Commit(Ahead, "docs/redirects.md", "old -> new\nlegacy -> new\n", "Trim the redirect table", TimeSpan.FromHours(3));
        Commit(Ahead, "docs/rules.md", "rules\n", "Name the redirect rules", TimeSpan.FromMinutes(40));
        for (var index = 9; index >= 1; index--)
            Commit(Many, $"import/batch-{index}.csv", $"{index}\n", $"Import batch {10 - index} of the legacy posts", TimeSpan.FromHours(index * 5));
        Commit(Diverged, "CHANGELOG.md", "2.4.1\n", "Fix the redirect loop on old blog URLs", TimeSpan.FromHours(26));
        Commit(Diverged, "src/redirects.txt", "loop fix\n", "Cover the loop with a test", TimeSpan.FromHours(2));

        // A branch without an upstream, with three commits no remote has.
        Git(Main, "worktree", "add", "--quiet", "-b", "docs/getting-started", Publish, "main");
        Commit(Publish, "docs/start.md", "start\n", "Draft the getting started guide", TimeSpan.FromDays(2));
        Commit(Publish, "docs/install.md", "install\n", "Explain the installers", TimeSpan.FromHours(20));
        Commit(Publish, "docs/start.md", "start\nmore\n", "Link the guide from the README", TimeSpan.FromMinutes(5));

        // Composer states: a short branch, a long branch name and a detached HEAD, each with staged files.
        Git(Main, "worktree", "add", "--quiet", "-b", "feature/heat-wave", HeatWave, "main");
        Stage(HeatWave, "docs/heat-wave.md", "heat\n");
        Stage(HeatWave, "docs/alerts.md", "alerts\n");
        Git(Main, "worktree", "add", "--quiet", "-b", LongBranch, Long, "main");
        Stage(Long, "docs/legacy.md", "legacy\n");
        Git(Main, "worktree", "add", "--quiet", "--detach", Detached, "main");
        Stage(Detached, "docs/review.md", "review\n");
        Stage(Ahead, "docs/next.md", "next\n");
        Stage(Ahead, "docs/later.md", "later\n");

        // Every worktree sees the remote's commits; the last fetch was 12 minutes ago.
        foreach (var path in new[] { Main, Ahead, Many, Behind, Diverged, Publish, HeatWave, Long, Detached })
            Git(path, "fetch", "--quiet", "origin");
        FetchedAgo(TimeSpan.FromMinutes(12));
    }

    /// <summary>Dates every FETCH_HEAD of the repository <paramref name="ago"/> before now (renders show a fixed age).</summary>
    public void FetchedAgo(TimeSpan ago)
    {
        foreach (var head in Directory.EnumerateFiles(Path.Combine(Main, ".git"), "FETCH_HEAD", SearchOption.AllDirectories))
            File.SetLastWriteTimeUtc(head, DateTime.UtcNow - ago);
    }

    /// <summary>Settings with the fixture in the registry and the given theme (a throwaway file in the fixture).</summary>
    public SettingsStore Settings(ThemePreference theme)
    {
        var settings = new SettingsStore(new SettingsLocation(Path.Combine(Root, $"settings-{Guid.NewGuid():N}.json")));
        settings.Load();
        settings.Update(s =>
        {
            s.Theme = theme;
            s.SpeedUpGitOffered = true;
            s.Recent.Add(new RecentRepository(Path.Combine(Main, ".git"), Main, Main));
        });
        return settings;
    }

    public string Git(string directory, params string[] args) => Run(directory, null, args);

    private string Run(string directory, IReadOnlyDictionary<string, string>? environment, params string[] args)
    {
        var info = new ProcessStartInfo(_git)
        {
            WorkingDirectory = directory,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            UseShellExecute = false,
            CreateNoWindow = true
        };
        info.Environment["GIT_CONFIG_GLOBAL"] = _config;
        info.Environment["GIT_CONFIG_NOSYSTEM"] = "1";
        info.Environment["GIT_TERMINAL_PROMPT"] = "0";
        foreach (var (name, value) in environment ?? new Dictionary<string, string>())
            info.Environment[name] = value;
        foreach (var argument in args)
            info.ArgumentList.Add(argument);
        using var process = Process.Start(info)!;
        var output = process.StandardOutput.ReadToEndAsync();
        var error = process.StandardError.ReadToEnd();
        process.WaitForExit();
        if (process.ExitCode != 0)
            throw new InvalidOperationException($"git {string.Join(' ', args)} failed in {directory}: {error}");
        return output.Result.Trim();
    }

    private void Commit(string directory, string file, string content, string message, TimeSpan age, string author = "Alex Morgan",
        string email = "alex@example.com")
    {
        Stage(directory, file, content);
        var date = (_now - age).ToString("yyyy-MM-ddTHH:mm:ssK", System.Globalization.CultureInfo.InvariantCulture);
        Run(directory, new Dictionary<string, string>
        {
            ["GIT_AUTHOR_NAME"] = author, ["GIT_AUTHOR_EMAIL"] = email, ["GIT_AUTHOR_DATE"] = date, ["GIT_COMMITTER_DATE"] = date
        }, "commit", "--quiet", "-m", message);
    }

    private void Stage(string directory, string file, string content)
    {
        var path = Path.Combine(directory, file);
        Directory.CreateDirectory(Path.GetDirectoryName(path)!);
        File.WriteAllText(path, content);
        Git(directory, "add", "--", file);
    }

    public void Dispose()
    {
        foreach (var (name, value) in _previous)
            Environment.SetEnvironmentVariable(name, value);
        HeaderFixture.DeleteDirectory(Root);
    }
}
