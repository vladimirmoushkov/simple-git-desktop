using System.Diagnostics;
using SimpleGit.Core;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Settings;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// A disposable repository for the title bar's renders and checks, built with the Git CLI under %TEMP% with a private
/// global configuration (<c>GIT_CONFIG_GLOBAL</c>; the user's configuration and credentials are never read or
/// changed):
/// <list type="bullet">
/// <item><c>orchard</c>: main checkout on <c>main</c>, one commit ahead of <c>origin/main</c> (Push ↑1);</item>
/// <item><c>worktrees/orchard-redirects</c> on <c>feature/redirect-table</c>, 1 ahead and 2 behind its upstream
/// (Resolve; rewrite eligible);</item>
/// <item><c>worktrees/orchard-hotfix</c> on <c>hotfix/redirects</c>, locked with a reason;</item>
/// <item><c>worktrees/orchard-review</c> at a detached commit, with an untracked file (not clean);</item>
/// <item><c>worktrees/orchard-old</c> on <c>old/experiment</c>, its folder deleted (Missing);</item>
/// <item>local branches <c>docs/cleanup</c> (no upstream) and <c>spike/old-idea</c> (merged);</item>
/// <item>a second repository <c>atlas</c> and a registry entry whose folders are gone (<c>legacy-site</c>).</item>
/// </list>
/// </summary>
internal sealed class HeaderFixture : IDisposable
{
    private readonly string _git;

    /// <summary>The Git executable the fixture was made with.</summary>
    public string GitExecutable => _git;

    private HeaderFixture(string root, string git)
    {
        Root = root;
        _git = git;
    }

    public string Root { get; }
    public string Origin => Path.Combine(Root, "remotes", "orchard.git");
    public string Main => Path.Combine(Root, "orchard");
    public string Redirects => Path.Combine(Root, "worktrees", "orchard-redirects");
    public string Hotfix => Path.Combine(Root, "worktrees", "orchard-hotfix");
    public string Review => Path.Combine(Root, "worktrees", "orchard-review");
    public string Old => Path.Combine(Root, "worktrees", "orchard-old");
    public string Atlas => Path.Combine(Root, "atlas");
    public string Legacy => Path.Combine(Root, "legacy-site");
    public string SettingsFile => Path.Combine(Root, "settings.json");

    public static HeaderFixture Create()
    {
        var git = GitRepository.FindGit() ?? throw new InvalidOperationException("Git is required for the header fixture.");
        // %TEMP% in its long form (Path.GetTempPath can be an 8.3 short path, which Git reports differently).
        var temp = OperatingSystem.IsWindows()
            ? Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Temp")
            : Path.GetTempPath();
        var root = Path.Combine(temp, $"simplegit-header-{Environment.ProcessId}-{Guid.NewGuid():N}"[..36]);
        Directory.CreateDirectory(root);
        // Private global configuration for this process and every Git it starts (Core inherits the environment).
        var global = Path.Combine(root, "gitconfig");
        File.WriteAllText(global,
            "[user]\n\tname = Alex Morgan\n\temail = alex@example.invalid\n[init]\n\tdefaultBranch = main\n" +
            "[advice]\n\tdetachedHead = false\n[gc]\n\tauto = 0\n[maintenance]\n\tauto = false\n" +
            "[protocol \"file\"]\n\tallow = always\n[protocol \"ext\"]\n\tallow = always\n[credential]\n\thelper =\n");
        Environment.SetEnvironmentVariable("GIT_CONFIG_GLOBAL", global);
        Environment.SetEnvironmentVariable("GIT_TERMINAL_PROMPT", "0");
        var fixture = new HeaderFixture(root, git);
        fixture.Build();
        return fixture;
    }

    private void Build()
    {
        Directory.CreateDirectory(Path.GetDirectoryName(Origin)!);
        Git(Root, "init", "--bare", "--quiet", Origin);
        Git(Root, "init", "--quiet", Main);
        Git(Main, "config", "core.autocrlf", "false");
        Commit(Main, "README.md", "# orchard\n", "Initial commit");
        Commit(Main, "docs/redirects.md", "old -> new\n", "Add redirect notes");
        Git(Main, "remote", "add", "origin", Origin);
        Git(Main, "push", "--quiet", "-u", "origin", "main");

        // feature/redirect-table: published, then the remote gains 2 commits and the local branch 1.
        Git(Main, "branch", "feature/redirect-table");
        Git(Main, "push", "--quiet", "-u", "origin", "feature/redirect-table");
        var other = Path.Combine(Root, "scratch-clone");
        Git(Root, "clone", "--quiet", "--branch", "feature/redirect-table", Origin, other);
        Commit(other, "docs/table.md", "a | b\n", "Add redirect table");
        Commit(other, "docs/table.md", "a | b\nc | d\n", "Extend redirect table");
        Git(other, "push", "--quiet", "origin", "feature/redirect-table");
        Directory.CreateDirectory(Path.Combine(Root, "worktrees"));
        Git(Main, "worktree", "add", "--quiet", Redirects, "feature/redirect-table");
        Commit(Redirects, "src/Redirects.cs", "class Redirects {}\n", "Read the redirect table");
        Git(Redirects, "fetch", "--quiet", "origin");

        // hotfix/redirects: a locked worktree.
        Git(Main, "worktree", "add", "--quiet", "-b", "hotfix/redirects", Hotfix, "main");
        Git(Main, "worktree", "lock", "--reason", "On the release laptop", Hotfix);

        // A detached review worktree with an untracked file.
        Git(Main, "worktree", "add", "--quiet", "--detach", Review, "main~1");
        File.WriteAllText(Path.Combine(Review, "review-notes.txt"), "notes\n");

        // A worktree whose folder was deleted by hand: Missing (prunable).
        Git(Main, "worktree", "add", "--quiet", "-b", "old/experiment", Old, "main");
        DeleteDirectory(Old);

        // Local branches and the unpushed commit on main.
        Git(Main, "branch", "docs/cleanup");
        Git(Main, "branch", "spike/old-idea", "main~1");
        Commit(Main, "docs/index.md", "index\n", "Link the redirect notes");

        // A second repository with no remote.
        Git(Root, "init", "--quiet", Atlas);
        Commit(Atlas, "README.md", "# atlas\n", "Initial commit");
        DeleteDirectory(other);
    }

    /// <summary>
    /// Settings with the registry the repository flyout shows (orchard with an alias, atlas, a missing entry). The one-time
    /// speed-up offer counts as made unless <paramref name="offerSpeedUp"/>.
    /// </summary>
    public SettingsStore Settings(ThemePreference theme, bool withRegistry = true, bool offerSpeedUp = false)
    {
        var file = Path.Combine(Root, $"settings-{Guid.NewGuid():N}.json");
        var settings = new SettingsStore(new SettingsLocation(file));
        settings.Load();
        settings.Update(s =>
        {
            s.Theme = theme;
            s.SpeedUpGitOffered = !offerSpeedUp;
            if (!withRegistry)
                return;
            s.Recent.Add(new RecentRepository(Path.Combine(Main, ".git"), Main, Main));
            s.Recent.Add(new RecentRepository(Path.Combine(Atlas, ".git"), Atlas, Atlas, "atlas (docs site)"));
            s.Recent.Add(new RecentRepository(Path.Combine(Legacy, ".git"), Legacy, Legacy));
        });
        return settings;
    }

    public string Git(string directory, params string[] args)
    {
        var info = new ProcessStartInfo(_git)
        {
            WorkingDirectory = directory,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            UseShellExecute = false,
            CreateNoWindow = true
        };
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

    private void Commit(string directory, string file, string content, string message)
    {
        var path = Path.Combine(directory, file);
        Directory.CreateDirectory(Path.GetDirectoryName(path)!);
        File.WriteAllText(path, content);
        Git(directory, "add", "--", file);
        Git(directory, "commit", "--quiet", "-m", message);
    }

    internal static void DeleteDirectory(string path)
    {
        for (var attempt = 0; attempt < 10 && Directory.Exists(path); attempt++)
        {
            try
            {
                foreach (var file in Directory.EnumerateFiles(path, "*", SearchOption.AllDirectories))
                    File.SetAttributes(file, FileAttributes.Normal);
                Directory.Delete(path, recursive: true);
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
            {
                Thread.Sleep(100 * (attempt + 1));
            }
        }
    }

    public void Dispose()
    {
        // Never leave a file monitor daemon running in the fixture (speed-up steps).
        SpeedUpCheck.StopDaemons(_git, Main, Atlas, Redirects, Hotfix, Review);
        DeleteDirectory(Root);
    }
}

/// <summary>Git discovery for the Welcome view's no-Git state: finds nothing until <see cref="Path"/> is set.</summary>
internal sealed class SwitchableGitDiscovery : IGitDiscovery
{
    public string? Path { get; set; }
    public string? FindGit() => Path;
    public IReadOnlyList<string> Candidates() => Path is { } path ? [path] : [];
}
