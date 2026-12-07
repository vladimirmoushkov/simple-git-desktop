using System.Diagnostics;
using System.Globalization;
using GitWorktreeClient.Core;

namespace GitWorktreeClient.Desktop.Shots;

/// <summary>
/// A disposable repository under %TEMP% for the stash renders and checks, built with the Git CLI and a private global
/// configuration (the user's configuration is never read or changed):
/// <list type="bullet">
/// <item><c>orchard</c> on <c>main</c> with uncommitted changes (a modified file, an untracked file);</item>
/// <item>three stashes, newest first: "Fix the login form validation" made on <c>feature/login</c> two hours ago (a
/// modified file and an untracked one), Git's automatic "WIP on main" from three days ago, and "Try a faster parser for
/// the settings file" made on <c>main</c> five weeks ago with a staged change;</item>
/// <item><c>orchard-review</c>, a linked worktree on <c>review</c>, a branch with no stashes;</item>
/// <item><c>topic</c>, a branch whose <c>docs/guide.md</c> differs from main's.</item>
/// </list>
/// </summary>
internal sealed class StashFixture : IDisposable
{
    private readonly string _git;

    private StashFixture(string root, string git)
    {
        Root = root;
        _git = git;
        GlobalConfig = Path.Combine(root, "gitconfig");
        File.WriteAllText(GlobalConfig, "[user]\n\tname = Alex Morgan\n\temail = alex@example.com\n[core]\n\tautocrlf = false\n" +
                                        "[init]\n\tdefaultBranch = main\n[commit]\n\tgpgsign = false\n[advice]\n\tdetachedHead = false\n" +
                                        "[gc]\n\tauto = 0\n[maintenance]\n\tauto = false\n");
    }

    public string Root { get; }
    public string GlobalConfig { get; }
    public string Main => Path.Combine(Root, "orchard");
    public string Review => Path.Combine(Root, "orchard-review");

    /// <param name="processConfig">Point this process (and every Git the app starts) at the fixture's private configuration.</param>
    /// <param name="stashes">Make the three stashes; without them main has uncommitted changes and no stash, and the branch
    /// <c>topic</c> changes <c>docs/guide.md</c> (for switching with changes).</param>
    public static StashFixture Create(bool processConfig, bool stashes = true)
    {
        var git = GitRepository.FindGit() ?? throw new InvalidOperationException("Git is required for the stash fixture.");
        // %TEMP% in its long form (Git reports long paths; an 8.3 short path would not compare equal).
        var temp = OperatingSystem.IsWindows()
            ? Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Temp")
            : Path.GetTempPath();
        var root = Path.Combine(temp, $"gwc-stash-{Environment.ProcessId}-{Guid.NewGuid():N}"[..34]);
        Directory.CreateDirectory(root);
        var fixture = new StashFixture(root, git);
        if (processConfig)
        {
            Environment.SetEnvironmentVariable("GIT_CONFIG_GLOBAL", fixture.GlobalConfig);
            Environment.SetEnvironmentVariable("GIT_CONFIG_NOSYSTEM", "1");
            Environment.SetEnvironmentVariable("GIT_TERMINAL_PROMPT", "0");
        }
        fixture.Build(stashes);
        return fixture;
    }

    private void Build(bool stashes)
    {
        Directory.CreateDirectory(Main);
        Git(Main, null, "init", "--quiet", "--initial-branch=main");
        // Line endings as written, for the fixture's Git and the app's alike (a system autocrlf would differ between them).
        Git(Main, null, "config", "core.autocrlf", "false");
        Write("README.md", "# Orchard\n\nPlans the watering of a small orchard.\n");
        Write("src/app/Login.cs", "namespace Orchard;\n\npublic sealed class Login\n{\n    public bool Validate(string name) => name.Length > 0;\n}\n");
        Write("src/settings/Parser.cs", "namespace Orchard.Settings;\n\npublic static class Parser\n{\n    public static string[] Lines(string text) =>\n        text.Split('\\n');\n}\n");
        Write("docs/guide.md", "# Guide\n\nWater the trees in the morning.\n");
        Git(Main, null, "add", "-A");
        Git(Main, null, "commit", "--quiet", "-m", "Initial import");
        Git(Main, null, "branch", "feature/login");
        Git(Main, null, "branch", "review");
        // topic: guide.md differs from main, so local changes to it cannot be brought along.
        Git(Main, null, "switch", "--quiet", "-c", "topic");
        Write("docs/guide.md", "# Guide\n\nWater the trees at dusk.\n");
        Git(Main, null, "commit", "--quiet", "-am", "Water at dusk");
        Git(Main, null, "switch", "--quiet", "main");
        var now = DateTimeOffset.Now;
        if (!stashes)
        {
            Write("README.md", "# Orchard\n\nPlans the watering of a small orchard.\nSee docs/guide.md.\n");
            Write("notes.txt", "Ask about the new hoses.\n");
            Git(Main, null, "worktree", "add", "--quiet", Review, "review");
            return;
        }

        // Five weeks ago on main: a message and a staged change.
        Write("src/settings/Parser.cs", "namespace Orchard.Settings;\n\npublic static class Parser\n{\n    public static string[] Lines(string text) =>\n        text.Split('\\n', StringSplitOptions.RemoveEmptyEntries);\n}\n");
        Git(Main, null, "add", "src/settings/Parser.cs");
        Git(Main, now.AddDays(-35), "stash", "push", "--quiet", "-m", "Try a faster parser for the settings file");

        // Three days ago on main: Git's automatic message.
        Write("docs/guide.md", "# Guide\n\nWater the trees in the morning.\nSkip a day after rain.\n");
        Git(Main, now.AddDays(-3), "stash", "push", "--quiet");

        // Two hours ago on feature/login: a modified file and an untracked one.
        Git(Main, null, "switch", "--quiet", "feature/login");
        Write("src/app/Login.cs", "namespace Orchard;\n\npublic sealed class Login\n{\n    public bool Validate(string name) =>\n        name.Trim().Length is > 0 and <= 64;\n}\n");
        Write("src/app/LoginRules.md", "Names are 1 to 64 characters after trimming.\n");
        Git(Main, now.AddHours(-2), "stash", "push", "--quiet", "--include-untracked", "-m", "Fix the login form validation");
        Git(Main, null, "switch", "--quiet", "main");

        // Uncommitted work on main.
        Write("README.md", "# Orchard\n\nPlans the watering of a small orchard.\nSee docs/guide.md.\n");
        Write("notes.txt", "Ask about the new hoses.\n");

        Git(Main, null, "worktree", "add", "--quiet", Review, "review");
    }

    public void Write(string path, string text, string? checkout = null)
    {
        var full = Path.Combine(checkout ?? Main, path.Replace('/', Path.DirectorySeparatorChar));
        Directory.CreateDirectory(Path.GetDirectoryName(full)!);
        File.WriteAllText(full, text);
    }

    /// <summary>Runs Git with the fixture's configuration; <paramref name="date"/> sets the commit dates (a stash's time).</summary>
    public string Git(string directory, DateTimeOffset? date, params string[] args)
    {
        var info = new ProcessStartInfo(_git)
        {
            WorkingDirectory = directory, UseShellExecute = false, RedirectStandardOutput = true, RedirectStandardError = true,
            CreateNoWindow = true
        };
        foreach (var arg in args)
            info.ArgumentList.Add(arg);
        // The configuration the app's Git uses too: the area's private one when it set one, else the fixture's. Never the user's.
        if (string.IsNullOrEmpty(Environment.GetEnvironmentVariable("GIT_CONFIG_GLOBAL")))
        {
            info.Environment["GIT_CONFIG_GLOBAL"] = GlobalConfig;
            info.Environment["GIT_CONFIG_NOSYSTEM"] = "1";
        }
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
