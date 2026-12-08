using System.Diagnostics;
using SimpleGit.Workspace.Platform;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// The headless entry points, one scheme for every area:
/// <list type="bullet">
/// <item><c>--shots &lt;dir&gt; --area &lt;name&gt; [--repo &lt;checkout&gt;]</c>: renders the area's surfaces;</item>
/// <item><c>--selfcheck --area &lt;name&gt; [--repo &lt;checkout&gt;]</c>: the area's interaction checks (exit code 0 when all pass);</item>
/// <item><c>--selfcheck --area all</c>: every area's checks, each in its own process (Avalonia's headless platform is set
/// up once per process); non-zero when any area fails.</item>
/// </list>
/// Areas: <c>shell</c> (the default), <c>header</c>, <c>changes</c>, <c>settings</c>, <c>submodules</c>, <c>history</c> (with the cherry-pick
/// checks, also alone as <c>cherrypick</c>; <c>--large
/// &lt;checkout&gt;</c> adds its large read-only cases), and for shots only <c>stash</c>. Header, settings and history build their own
/// fixtures; shell and changes use <c>--repo</c> or, without it, a disposable fixture made by
/// <c>Shots/New-ChangesFixture.ps1</c> under %TEMP% with a private global Git configuration (removed afterwards). The
/// script is looked for next to the executable; <c>SIMPLE_GIT_DESKTOP_FIXTURE_SCRIPT</c> (a full path) names it instead,
/// for installs whose folder is read-only, such as the Microsoft Store package.
/// <c>--shots &lt;dir&gt; --area sync</c> renders only the sync button's commits card and the Commit button's label on
/// their own fixture (<see cref="SyncFixture"/>); the shell renders include them. <c>--shots &lt;dir&gt; --area speedup</c>
/// renders "Speed up Git" (<see cref="SpeedUpShots"/>).
/// Nothing is shown on the desktop.
/// </summary>
internal static class AreaRunner
{
    public static readonly string[] Areas = ["shell", "header", "changes", "settings", "history", "submodules"];

    /// <summary>The fixture script's full path, for installs where it cannot be copied next to the executable.</summary>
    public const string FixtureScriptVariable = "SIMPLE_GIT_DESKTOP_FIXTURE_SCRIPT";

    public static int RunShots(string? area, string directory, string? repository, string? large = null) => (area ?? "shell") switch
    {
        "shell" => WithFixture(repository, "shell", repo => ShotRunner.Run(directory, repo)),
        "header" => HeaderShots.Run(directory),
        "changes" => WithFixture(repository, "changes", repo => ChangesShots.Run(directory, repo)),
        "settings" => SettingsShots.Run(directory),
        "history" => HistoryShots.Run(directory, large),
        // Shots only: the stash states on their own disposable fixture (the changes and header checks cover stashes).
        "stash" => StashShots.Run(directory),
        "sync" => SyncShots.Run(directory),
        // The cherry-pick states on their own disposable fixture.
        "cherrypick" => CherryPickShots.Run(directory),
        // Shots only: "Speed up Git" (status-row notices, the Clone checkbox, Repository settings) on the header fixture.
        "speedup" => SpeedUpShots.Run(directory),
        // Submodules as sub-repositories on their own disposable fixture.
        "submodules" => SubmoduleShots.Run(directory),
        var unknown => Unknown(unknown)
    };

    public static int RunSelfCheck(string? area, string? repository, string? large = null)
    {
        // The install tests read this line to see whether the checks ran inside the Microsoft Store package.
        Console.WriteLine($"Package identity: {PackagedApp.FullName ?? "none"}");
        return RunSelfCheckArea(area, repository, large);
    }

    private static int RunSelfCheckArea(string? area, string? repository, string? large) => (area ?? "shell") switch
    {
        "all" => SelfCheckAll(),
        "shell" => WithFixture(repository, "shell", SimpleGit.Desktop.Shots.SelfCheck.Run),
        "header" => HeaderSelfCheck.Run(),
        "changes" => WithFixture(repository, "changes", ChangesSelfCheck.Run),
        "settings" => SettingsSelfCheck.Run(),
        "history" => HistoryShots.Run(null, large),
        // Only the cherry-pick checks (history runs them too).
        "cherrypick" => CherryPickShots.Run(null),
        "submodules" => SubmoduleShots.Check(),
        var unknown => Unknown(unknown)
    };

    private static int Unknown(string area)
    {
        Console.Error.WriteLine($"Unknown area “{area}”. Use one of: {string.Join(", ", Areas)}" + " (or all with --selfcheck).");
        return 2;
    }

    /// <summary>Runs every area's checks in a child process of this executable and summarizes.</summary>
    private static int SelfCheckAll()
    {
        var executable = Environment.ProcessPath ?? throw new InvalidOperationException("The executable path is unknown.");
        var results = new List<(string Area, int Code, TimeSpan Time)>();
        foreach (var area in Areas)
        {
            Console.WriteLine($"=== {area} ===");
            var clock = Stopwatch.StartNew();
            var start = new ProcessStartInfo(executable) { UseShellExecute = false };
            start.ArgumentList.Add("--selfcheck");
            start.ArgumentList.Add("--area");
            start.ArgumentList.Add(area);
            using var child = Process.Start(start) ?? throw new InvalidOperationException($"Could not start the {area} checks.");
            int code;
            if (child.WaitForExit(TimeSpan.FromMinutes(20)))
                code = child.ExitCode;
            else
            {
                // Only the process this method started.
                try { child.Kill(entireProcessTree: true); }
                catch (InvalidOperationException) { }
                Console.WriteLine($"FAIL  {area}: no result after 20 minutes");
                code = -1;
            }
            results.Add((area, code, clock.Elapsed));
        }
        Console.WriteLine("=== summary ===");
        foreach (var (area, code, time) in results)
            Console.WriteLine($"{(code == 0 ? "PASS" : "FAIL")}  {area,-9} exit {code}  {time.TotalSeconds:0} s");
        return results.All(result => result.Code == 0) ? 0 : 1;
    }

    /// <summary>Runs <paramref name="run"/> with <paramref name="repository"/>, or with a disposable fixture made for it.</summary>
    private static int WithFixture(string? repository, string area, Func<string?, int> run)
    {
        if (repository != null)
            return run(repository);
        var root = Path.Combine(LongTempPath(), $"simplegit-{area}-fixture-{Environment.ProcessId}");
        string checkout;
        try
        {
            checkout = CreateChangesFixture(root);
        }
        catch (Exception ex) when (ex is InvalidOperationException or System.ComponentModel.Win32Exception or IOException)
        {
            Console.Error.WriteLine($"The {area} area needs --repo <checkout>, and no fixture could be made: {ex.Message}");
            return 2;
        }
        // The fixture's private configuration for this process and every Git it starts.
        Environment.SetEnvironmentVariable("GIT_CONFIG_GLOBAL", Path.Combine(root, "gitconfig"));
        Environment.SetEnvironmentVariable("GIT_CONFIG_NOSYSTEM", "1");
        Environment.SetEnvironmentVariable("GIT_TERMINAL_PROMPT", "0");
        try
        {
            return run(checkout);
        }
        finally
        {
            RemoveFixture(root);
        }
    }

    /// <summary>
    /// Runs <c>New-ChangesFixture.ps1</c> (copied next to the executable, or named by <see cref="FixtureScriptVariable"/>)
    /// and returns the checkout it made.
    /// </summary>
    private static string CreateChangesFixture(string root)
    {
        var script = Environment.GetEnvironmentVariable(FixtureScriptVariable) is { Length: > 0 } configured && Path.IsPathFullyQualified(configured)
            ? configured
            : Path.Combine(AppContext.BaseDirectory, "Shots", "New-ChangesFixture.ps1");
        if (!File.Exists(script))
            throw new InvalidOperationException($"{script} is missing.");
        var start = new ProcessStartInfo("pwsh") { UseShellExecute = false, RedirectStandardOutput = true, RedirectStandardError = true };
        foreach (var argument in new[] { "-NoProfile", "-NonInteractive", "-File", script, "-Root", root })
            start.ArgumentList.Add(argument);
        using var process = Process.Start(start) ?? throw new InvalidOperationException("pwsh could not be started.");
        var error = process.StandardError.ReadToEndAsync();
        var output = process.StandardOutput.ReadToEnd();
        if (!process.WaitForExit(TimeSpan.FromMinutes(3)))
        {
            try { process.Kill(entireProcessTree: true); }
            catch (InvalidOperationException) { }
            throw new InvalidOperationException("The fixture script did not finish.");
        }
        var checkout = output.Split('\n', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries).LastOrDefault();
        if (process.ExitCode != 0 || checkout == null || !Directory.Exists(checkout))
            throw new InvalidOperationException($"The fixture script failed: {error.Result.Trim()}");
        return checkout;
    }

    private static void RemoveFixture(string root)
    {
        // Only a folder this runner made (the script leaves its marker file in it).
        if (!File.Exists(Path.Combine(root, ".simplegit-changes-fixture")))
            return;
        for (var attempt = 0; attempt < 5; attempt++)
        {
            try
            {
                foreach (var file in Directory.EnumerateFiles(root, "*", SearchOption.AllDirectories))
                    File.SetAttributes(file, FileAttributes.Normal);
                Directory.Delete(root, recursive: true);
                return;
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
            {
                Thread.Sleep(500);
            }
        }
    }

    /// <summary>%TEMP% in its long form (Git reports long paths; an 8.3 short path would not compare equal).</summary>
    private static string LongTempPath() => OperatingSystem.IsWindows()
        ? Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Temp")
        : Path.GetTempPath();
}
