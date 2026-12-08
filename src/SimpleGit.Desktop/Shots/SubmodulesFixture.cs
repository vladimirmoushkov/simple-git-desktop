using System.Diagnostics;
using System.Globalization;
using SimpleGit.Core;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// A disposable superproject under %TEMP% for the submodule renders and checks, built with the Git CLI and a private global
/// configuration (the user's configuration is never read or changed; local-path submodules need
/// <c>protocol.file.allow=always</c>, set only there): <c>platform</c> with five submodules cloned from local upstreams
/// (a few KB each):
/// <list type="bullet">
/// <item><c>libs/web</c> on <c>main</c>, three commits ahead of the recorded one and not pushed (moved +3);</item>
/// <item><c>libs/api</c> at the recorded commit with a modified and an untracked file (2 changed inside);</item>
/// <item><c>libs/infra</c> detached at the recorded commit (up to date);</item>
/// <item><c>docs/handbook</c> on <c>main</c> at the recorded commit (up to date; its upstream can move on);</item>
/// <item><c>tools/lint</c> not initialized.</item>
/// </list>
/// The superproject has two modified files of its own. <c>.gitmodules</c> names example.com URLs for web, api, infra and
/// handbook (the clones keep their local URLs in the configuration), so renders show no local path.
/// </summary>
internal sealed class SubmodulesFixture : IDisposable
{
    private readonly string _git;

    private SubmodulesFixture(string root, string git)
    {
        Root = root;
        _git = git;
        GlobalConfig = Path.Combine(root, "gitconfig");
        File.WriteAllText(GlobalConfig, "[user]\n\tname = Mira Okafor\n\temail = mira@example.com\n[core]\n\tautocrlf = false\n" +
                                        "[init]\n\tdefaultBranch = main\n[commit]\n\tgpgsign = false\n[advice]\n\tdetachedHead = false\n" +
                                        "[gc]\n\tauto = 0\n[maintenance]\n\tauto = false\n[protocol \"file\"]\n\tallow = always\n");
    }

    public string Root { get; }
    public string GlobalConfig { get; }
    public string Super => Path.Combine(Root, "platform");
    public string Upstreams => Path.Combine(Root, "upstreams");
    public string Web => Path.Combine(Super, "libs", "web");
    public string Api => Path.Combine(Super, "libs", "api");
    public string Infra => Path.Combine(Super, "libs", "infra");
    public string Handbook => Path.Combine(Super, "docs", "handbook");
    public string Lint => Path.Combine(Super, "tools", "lint");

    /// <param name="processConfig">Point this process (and every Git the app starts) at the fixture's private configuration.</param>
    public static SubmodulesFixture Create(bool processConfig)
    {
        var git = GitRepository.FindGit() ?? throw new InvalidOperationException("Git is required for the submodule fixture.");
        // %TEMP% in its long form (Git reports long paths; an 8.3 short path would not compare equal).
        var temp = OperatingSystem.IsWindows()
            ? Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Temp")
            : Path.GetTempPath();
        var root = Path.Combine(temp, $"simplegit-submodules-{Environment.ProcessId}-{Guid.NewGuid():N}"[..40]);
        Directory.CreateDirectory(root);
        var fixture = new SubmodulesFixture(root, git);
        if (processConfig)
        {
            Environment.SetEnvironmentVariable("GIT_CONFIG_GLOBAL", fixture.GlobalConfig);
            Environment.SetEnvironmentVariable("GIT_CONFIG_NOSYSTEM", "1");
            Environment.SetEnvironmentVariable("GIT_TERMINAL_PROMPT", "0");
        }
        fixture.Build();
        return fixture;
    }

    private void Build()
    {
        var now = DateTimeOffset.Now;
        var upstreams = new (string Name, string Path, string First, string Second)[]
        {
            ("web", "libs/web", "Start the zone page", "Show the watering schedule"),
            ("api", "libs/api", "Start the API client", "Retry reads after a timeout"),
            ("infra", "libs/infra", "Add the deployment scripts", "Pin the base image"),
            ("handbook", "docs/handbook", "Start the handbook", "Describe the zones"),
            ("lint", "tools/lint", "Add the lint rules", "Allow long test names")
        };
        foreach (var (name, _, first, second) in upstreams)
        {
            var upstream = Path.Combine(Upstreams, name);
            Directory.CreateDirectory(upstream);
            Git(upstream, null, "init", "--quiet", "--initial-branch=main");
            Write(upstream, "README.md", $"# {name}\n");
            Git(upstream, null, "add", "-A");
            Git(upstream, now.AddDays(-9), "commit", "--quiet", "-m", first);
            Write(upstream, "src/main.txt", $"{name} main\n");
            Git(upstream, null, "add", "-A");
            Git(upstream, now.AddDays(-6), "commit", "--quiet", "-m", second);
        }

        Directory.CreateDirectory(Super);
        Git(Super, null, "init", "--quiet", "--initial-branch=main");
        Write(Super, "README.md", "# Platform\n\nThe zone planner and its services.\n");
        Write(Super, "docker-compose.yml", "services:\n  web:\n    build: libs/web\n  api:\n    build: libs/api\n");
        Git(Super, null, "add", "-A");
        Git(Super, now.AddDays(-8), "commit", "--quiet", "-m", "Start the platform");
        foreach (var (name, path, _, _) in upstreams)
            Git(Super, null, "submodule", "add", "--quiet", Path.Combine(Upstreams, name), path);
        // Example URLs in .gitmodules (renders show no local path); lint keeps its local URL so it can be initialized.
        foreach (var (name, path, _, _) in upstreams.Where(upstream => upstream.Name != "lint"))
            Git(Super, null, "config", "--file", ".gitmodules", $"submodule.{path}.url", $"https://example.com/acme/{name}.git");
        Git(Super, null, "config", "--file", ".gitmodules", "submodule.libs/web.branch", "main");
        Git(Super, null, "config", "--file", ".gitmodules", "submodule.docs/handbook.branch", "main");
        Git(Super, null, "add", "-A");
        Git(Super, now.AddDays(-5), "commit", "--quiet", "-m", "Add the services as submodules");
        Git(Super, null, "submodule", "deinit", "--quiet", "--", "tools/lint");

        // web: three new commits on main, not pushed.
        Write(Web, "src/forecast.txt", "forecast\n");
        Git(Web, null, "add", "-A");
        Git(Web, now.AddDays(-1), "commit", "--quiet", "-m", "Bump the API client to 2.3");
        Write(Web, "src/banner.txt", "heat wave\n");
        Git(Web, null, "add", "-A");
        Git(Web, now.AddHours(-5), "commit", "--quiet", "-m", "Add the heat-wave banner");
        Write(Web, "src/zone.txt", "zone page\n");
        Git(Web, null, "add", "-A");
        Git(Web, now.AddHours(-2), "commit", "--quiet", "-m", "Show the forecast on the zone page");
        // api: a modified file and an untracked one.
        Write(Api, "src/main.txt", "api main, edited\n");
        Write(Api, "notes.txt", "Ask about rate limits.\n");
        // infra: detached at the recorded commit.
        Git(Infra, null, "checkout", "--quiet", "--detach");
        // The superproject's own changes.
        Write(Super, "README.md", "# Platform\n\nThe zone planner and its services.\nSee docs/handbook.\n");
        Write(Super, "docker-compose.yml", "services:\n  web:\n    build: libs/web\n  api:\n    build: libs/api\n    restart: always\n");
    }

    /// <summary>A new commit in the handbook's upstream ("Pull latest" then moves the submodule).</summary>
    public string AdvanceHandbookUpstream()
    {
        var upstream = Path.Combine(Upstreams, "handbook");
        Write(upstream, "zones.md", "# Zones\n");
        Git(upstream, null, "add", "-A");
        Git(upstream, null, "commit", "--quiet", "-m", "List the zones");
        return Git(upstream, null, "rev-parse", "HEAD");
    }

    /// <summary>A new upstream with one commit (for Add submodule); returns its folder.</summary>
    public string NewUpstream(string name)
    {
        var upstream = Path.Combine(Upstreams, name);
        Directory.CreateDirectory(upstream);
        Git(upstream, null, "init", "--quiet", "--initial-branch=main");
        Write(upstream, "README.md", $"# {name}\n");
        Git(upstream, null, "add", "-A");
        Git(upstream, null, "commit", "--quiet", "-m", $"Start {name}");
        return upstream;
    }

    public void Write(string directory, string path, string text)
    {
        var full = Path.Combine(directory, path.Replace('/', Path.DirectorySeparatorChar));
        Directory.CreateDirectory(Path.GetDirectoryName(full)!);
        File.WriteAllText(full, text);
    }

    /// <summary>Runs Git with the fixture's configuration; <paramref name="date"/> sets the commit dates.</summary>
    public string Git(string directory, DateTimeOffset? date, params string[] args)
    {
        var info = new ProcessStartInfo(_git)
        {
            WorkingDirectory = directory, UseShellExecute = false, RedirectStandardOutput = true, RedirectStandardError = true,
            CreateNoWindow = true
        };
        foreach (var arg in args)
            info.ArgumentList.Add(arg);
        info.Environment["GIT_CONFIG_GLOBAL"] = GlobalConfig;
        info.Environment["GIT_CONFIG_NOSYSTEM"] = "1";
        info.Environment["LC_ALL"] = "C";
        if (date is { } when)
        {
            var text = when.ToUnixTimeSeconds().ToString(CultureInfo.InvariantCulture) + " +0000";
            info.Environment["GIT_AUTHOR_DATE"] = text;
            info.Environment["GIT_COMMITTER_DATE"] = text;
        }
        using var process = Process.Start(info)!;
        var output = process.StandardOutput.ReadToEndAsync();
        var error = process.StandardError.ReadToEnd();
        process.WaitForExit();
        if (process.ExitCode != 0)
            throw new InvalidOperationException($"git {string.Join(' ', args)} failed: {error}");
        return output.Result.Trim();
    }

    public void Dispose() => HeaderFixture.DeleteDirectory(Root);
}
