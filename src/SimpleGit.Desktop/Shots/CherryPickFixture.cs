using System.Diagnostics;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// A disposable repository for the cherry-pick renders and checks. main: "Add the sensor client", then a zones branch
/// merged ("Merge branch 'zones'"), "Bump the schedule format to v2", "Log the sensor that timed out", "Retry sensor
/// reads after a timeout" and "Release 1.4.1". feature/heat-wave (checked out) starts at the sensor client, edits the
/// same read call (so the retry conflicts) and already has the schedule bump as an earlier copy (same patch ID).
/// Git runs with a throwaway global configuration and no system configuration. Owner: cherry-pick feature.
/// </summary>
internal sealed class CherryPickFixture : IDisposable
{
    private const string Client = """
        namespace Orchard.Sensors;

        public sealed class SensorClient
        {
            private readonly IClient _client;

            public SensorClient(IClient client) => _client = client;

            public async Task<Reading> ReadAsync(Zone zone)
            {
                return await _client.ReadAsync(zone.Id);
            }
        }

        """;

    private readonly string _git;
    private readonly string _globalConfig;
    private DateTimeOffset _clock;

    private CherryPickFixture(string root, string git)
    {
        Root = root;
        _git = git;
        _globalConfig = Path.Combine(Path.GetDirectoryName(root)!, "global.gitconfig");
        File.WriteAllText(_globalConfig, "");
        _clock = DateTimeOffset.Now.AddDays(-4);
    }

    public string Root { get; }
    public Dictionary<string, string> Commits { get; } = new(StringComparer.Ordinal);

    /// <summary>feature/heat-wave's tip as built (what <see cref="Reset"/> returns to).</summary>
    public string FeatureTip { get; private set; } = "";

    public static CherryPickFixture Create(string git)
    {
        // The checkout is named "orchard" (the title bar shows it); its parent folder is unique.
        var parent = Path.Combine(Path.GetTempPath(), $"simplegit-cherrypick-fixture-{Environment.ProcessId}-{Guid.NewGuid():N}"[..52]);
        var root = Path.Combine(parent, "orchard");
        Directory.CreateDirectory(root);
        var fixture = new CherryPickFixture(root, git);
        fixture.Build();
        return fixture;
    }

    private void Build()
    {
        Git("init", "--quiet", "--initial-branch=main");
        Git("config", "core.autocrlf", "false");
        Git("config", "commit.gpgsign", "false");
        Author("Alex Morgan");
        Write("README.md", "# Orchard\n\nKeeps fruit trees watered.\n");
        Write("src/Orchard/Sensors/SensorClient.cs", Client);
        Write("schedule.json", "{ \"format\": 1 }\n");
        Commit("Add the sensor client", "base");

        Git("switch", "--quiet", "-c", "zones");
        Author("Mira Okafor");
        Write("src/Orchard/Zones.cs", "namespace Orchard;\n\npublic sealed record Zone(string Id, TimeSpan RunTime);\n");
        Commit("Log each zone's run time", "zone-times");
        Git("switch", "--quiet", "main");
        Author("Alex Morgan");
        Write("CHANGELOG.md", "# Changes\n\n## 1.4.0\n\n- Sensor client.\n");
        Commit("Release 1.4.0", "release-140");
        _clock = _clock.AddHours(3);
        Git("merge", "--quiet", "--no-ff", "-m", "Merge branch 'zones'", "zones");
        Commits["merge"] = Head();
        Write("schedule.json", "{ \"format\": 2 }\n");
        Commit("Bump the schedule format to v2", "schedule");

        Author("Sam Lee");
        // Log adds a field at the top of the class, far from the read the feature edits, so it applies cleanly and a copy
        // has the same patch ID; the retry rewrites that read (a conflict on the feature).
        var logged = Client.Replace("""
                private readonly IClient _client;
            """, """
                private readonly IClient _client;
                private string? _lastTimedOut;
            """, StringComparison.Ordinal);
        Write("src/Orchard/Sensors/SensorClient.cs", logged);
        Commit("Log the sensor that timed out", "log");
        Write("src/Orchard/Sensors/SensorClient.cs", logged.Replace("""
                    return await _client.ReadAsync(zone.Id);
            """, """
                    for (var attempt = 1; ; attempt++)
                    {
                        try { return await _client.ReadAsync(zone.Id); }
                        catch (TimeoutException) when (attempt < 3) { _lastTimedOut = zone.Id; }
                    }
            """, StringComparison.Ordinal));
        Commit("Retry sensor reads after a timeout", "retry");
        Author("Mira Okafor");
        Write("CHANGELOG.md", "# Changes\n\n## 1.4.1\n\n- Retry sensor reads.\n\n## 1.4.0\n\n- Sensor client.\n");
        Commit("Release 1.4.1", "release-141");

        Git("switch", "--quiet", "-c", "feature/heat-wave", Commits["base"]);
        Author("Alex Morgan");
        Write("src/Orchard/Sensors/SensorClient.cs", Client.Replace("""
                    return await _client.ReadAsync(zone.Id);
            """, """
                    var reading = await _client.ReadAsync(zone.Id, _timeout);
                    return reading.WithHeatWave(_forecast);
            """, StringComparison.Ordinal));
        Commit("Read heat-wave forecasts", "heat-wave");
        Git("cherry-pick", Commits["schedule"]);
        Commits["schedule-copy"] = Head();
        FeatureTip = Head();
        Git("branch", "--quiet", "-D", "zones");
    }

    /// <summary>Back to feature/heat-wave as built: no cherry-pick in progress, a clean checkout, no stash.</summary>
    public void Reset()
    {
        TryGit("cherry-pick", "--abort");
        Git("reset", "--quiet", "--hard", FeatureTip);
        Git("clean", "--quiet", "-fd");
        TryGit("stash", "clear");
    }

    /// <summary>Starts a cherry-pick in a "terminal": Log applies, Retry stops on a conflict.</summary>
    public void StopOnConflict() => TryGit("cherry-pick", "-x", Commits["log"], Commits["retry"]);

    private void Author(string name)
    {
        Git("config", "user.name", name);
        Git("config", "user.email", $"{name.Split(' ')[0].ToLowerInvariant()}@example.com");
    }

    private void Write(string path, string text)
    {
        var full = Path.Combine(Root, path.Replace('/', Path.DirectorySeparatorChar));
        Directory.CreateDirectory(Path.GetDirectoryName(full)!);
        File.WriteAllText(full, text.ReplaceLineEndings("\n"));
    }

    private void Commit(string message, string name)
    {
        Git("add", "-A");
        _clock = _clock.AddHours(5);
        Git("commit", "--quiet", "-m", message);
        Commits[name] = Head();
    }

    public string Head() => Git("rev-parse", "HEAD").Trim();

    public string Git(params string[] args)
    {
        var (code, output, error) = Run(args);
        if (code != 0)
            throw new InvalidOperationException($"git {string.Join(' ', args)} failed: {error}");
        return output;
    }

    public int TryGit(params string[] args) => Run(args).Code;

    private (int Code, string Output, string Error) Run(string[] args)
    {
        var info = new ProcessStartInfo(_git)
        {
            WorkingDirectory = Root, UseShellExecute = false, RedirectStandardOutput = true, RedirectStandardError = true,
            CreateNoWindow = true
        };
        foreach (var arg in args)
            info.ArgumentList.Add(arg);
        info.Environment["GIT_CONFIG_GLOBAL"] = _globalConfig;
        info.Environment["GIT_CONFIG_NOSYSTEM"] = "1";
        info.Environment["GIT_EDITOR"] = "true";
        info.Environment["LC_ALL"] = "C";
        var date = _clock.ToString("yyyy-MM-ddTHH:mm:sszzz");
        info.Environment["GIT_AUTHOR_DATE"] = date;
        info.Environment["GIT_COMMITTER_DATE"] = date;
        using var process = Process.Start(info)!;
        var output = process.StandardOutput.ReadToEndAsync();
        var error = process.StandardError.ReadToEnd();
        process.WaitForExit();
        return (process.ExitCode, output.Result, error);
    }

    public void Dispose()
    {
        try
        {
            var parent = Path.GetDirectoryName(Root)!;
            foreach (var file in Directory.EnumerateFiles(parent, "*", SearchOption.AllDirectories))
                File.SetAttributes(file, FileAttributes.Normal);
            Directory.Delete(parent, recursive: true);
        }
        catch (IOException) { }
        catch (UnauthorizedAccessException) { }
    }
}
