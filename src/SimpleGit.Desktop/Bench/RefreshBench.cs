using System.Collections.Concurrent;
using System.Diagnostics;
using System.Globalization;
using System.Text;
using System.Text.Json;
using Avalonia;
using Avalonia.Headless;
using Avalonia.Styling;
using Avalonia.Threading;
using SimpleGit.Core;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Settings;

namespace SimpleGit.Desktop.Bench;

/// <summary>
/// <c>--refresh-bench --repo &lt;checkout&gt; [--runs 5] [--modes activation,activation-edit,f5] [--out &lt;file.jsonl&gt;]</c>: opens the
/// checkout in the real window headlessly, waits until the app is quiet, activates it once without recording (the first
/// activation after opening always reads), then repeats (a) the activation refresh (the window
/// was deactivated and activated again, as after Alt+Tab) on an unchanged checkout, (a') the same after writing one
/// untracked file (<c>simplegit-refresh-bench.txt</c>, removed at the end), and (b) F5. For every round it records each Git process the app
/// started (arguments, start offset, wall time) and the milestones: the refresh's status applied (<c>Refreshed</c>) and
/// the app quiet again (no Git process running, no operation, nothing new for <see cref="QuietMs"/>). Activation times
/// are measured from the end of the shell's 500 ms debounce. Reads the checkout only; settings go to a throwaway file.
/// Run it with <c>HOME</c> (not <c>GIT_CONFIG_GLOBAL</c>, which turns the in-process reads off) pointing to a private
/// folder when the global configuration must stay out of the measurement.
/// </summary>
internal static class RefreshBench
{
    private const int QuietMs = 1500;
    private const double ActivationDelayMs = 500;

    private sealed record GitEvent(double At, bool Start, string Args, double Ms, int Exit);

    public static int Run(string? repository, IReadOnlyList<string> args)
    {
        if (repository == null)
        {
            Console.Error.WriteLine("--refresh-bench needs --repo <checkout>");
            return 2;
        }
        var runs = 5;
        var modes = new[] { "activation", "activation-edit", "f5" };
        string? output = null;
        for (var index = 0; index < args.Count - 1; index++)
        {
            switch (args[index])
            {
                case "--runs": runs = int.Parse(args[++index], CultureInfo.InvariantCulture); break;
                case "--modes": modes = args[++index].Split(',', StringSplitOptions.RemoveEmptyEntries); break;
                case "--out": output = args[++index]; break;
            }
        }

        AppBuilder.Configure<App>()
            .UseSkia()
            .UseHarfBuzz()
            .UseHeadless(new AvaloniaHeadlessPlatformOptions { UseHeadlessDrawing = false })
            .WithInterFont()
            .SetupWithoutStarting();
        Application.Current!.RequestedThemeVariant = ThemeVariant.Light;

        var clock = Stopwatch.StartNew();
        var events = new ConcurrentQueue<GitEvent>();
        var running = 0;
        var helpers = 0;
        // Long-lived helpers (cat-file, diff-tree --stdin) live for 30 s after their last use: counted, never "activity".
        static bool IsHelper(IReadOnlyList<string> args) => args.Contains("--batch-command") || args.Contains("--stdin");
        GitProcessObserver.Started = args =>
        {
            if (IsHelper(args))
            {
                Interlocked.Increment(ref helpers);
                return;
            }
            Interlocked.Increment(ref running);
            events.Enqueue(new GitEvent(clock.Elapsed.TotalMilliseconds, true, string.Join(' ', args), 0, 0));
        };
        GitProcessObserver.Completed = (args, ms, exit) =>
        {
            if (IsHelper(args))
                return;
            Interlocked.Decrement(ref running);
            events.Enqueue(new GitEvent(clock.Elapsed.TotalMilliseconds, false, string.Join(' ', args), ms, exit));
        };

        var directory = Path.Combine(Path.GetTempPath(), $"simplegit-refresh-bench-{Environment.ProcessId}");
        var lines = new List<string>();
        var rounds = new List<Round>();
        try
        {
            var settings = new SettingsStore(new SettingsLocation(Path.Combine(directory, "settings.json")));
            settings.Load();
            var window = new MainWindow(settings, Task.CompletedTask, null, ThemePreference.Light) { Width = 1270, Height = 810 };
            window.Show();
            var shell = window.Shell;
            var opened = clock.Elapsed.TotalMilliseconds;
            shell.Start(repository);
            Pump(() => window.Controller.Session != null, 300_000);
            if (window.Controller.Session == null)
            {
                Console.Error.WriteLine("The checkout did not open.");
                return 1;
            }
            var lastActivity = clock.Elapsed.TotalMilliseconds;
            void Touch() => lastActivity = clock.Elapsed.TotalMilliseconds;
            shell.Operations.StateChanged += Touch;
            var seen = 0;
            bool Quiet()
            {
                var count = events.Count;
                if (count != seen)
                {
                    seen = count;
                    Touch();
                }
                if (window.Controller.Submodules.IsBusy)
                {
                    Touch();
                    return false;
                }
                return Volatile.Read(ref running) == 0 && !shell.Operations.IsBusy &&
                       clock.Elapsed.TotalMilliseconds - lastActivity >= QuietMs;
            }
            Pump(Quiet, 600_000);
            Console.WriteLine($"opened and quiet after {clock.Elapsed.TotalMilliseconds - opened:F0} ms; " +
                              $"{events.Count(item => item.Start)} Git processes at open");

            // activation-edit writes this untracked file before each round (removed at the end).
            var touched = Path.Combine(window.Controller.Session.CheckoutPath, "simplegit-refresh-bench.txt");
            double? refreshed = null;
            window.Controller.Refreshed += () => refreshed ??= clock.Elapsed.TotalMilliseconds;
            // Unrecorded: the first activation after opening always reads (the open's read began before the watcher ran).
            shell.WindowDeactivated();
            shell.WindowActivated();
            Pump(() => false, (int)ActivationDelayMs + 100);
            Touch();
            Pump(Quiet, 600_000);
            foreach (var mode in modes)
            {
                for (var run = 1; run <= runs; run++)
                {
                    events.Clear();
                    seen = 0;
                    var helpersBefore = Volatile.Read(ref helpers);
                    refreshed = null;
                    var started = clock.Elapsed.TotalMilliseconds;
                    Touch();
                    if (mode == "activation-edit")
                        File.WriteAllText(touched, $"round {run}" + Environment.NewLine);
                    if (mode is "activation" or "activation-edit")
                    {
                        shell.WindowDeactivated();
                        shell.WindowActivated();
                        // The debounce is part of the design, not of the read: measure from its end.
                        Pump(() => clock.Elapsed.TotalMilliseconds - started >= ActivationDelayMs, 5_000);
                        started += ActivationDelayMs;
                        Touch();
                    }
                    else
                        shell.Commands[WorkspaceCommands.Refresh].Execute(null);
                    Pump(Quiet, 600_000);
                    var processes = events.Where(item => !item.Start).ToArray();
                    var startedCount = events.Count(item => item.Start);
                    var done = Math.Max(lastActivity - started, 0);
                    var round = new Round(mode, run, refreshed is { } at ? at - started : null, done, startedCount,
                        Volatile.Read(ref helpers) - helpersBefore,
                        processes.Select(item => new GitRun(Kind(item.Args), item.Args, item.At - item.Ms - started, item.Ms, item.Exit)).ToArray());
                    rounds.Add(round);
                    lines.Add(JsonSerializer.Serialize(round));
                    Console.WriteLine($"{mode,-10} #{run}: status applied {Format(round.StatusAppliedMs)} ms, quiet after {round.DoneMs:F0} ms, " +
                                      $"{round.ProcessCount} Git process(es), {round.HelpersStarted} helper(s) started: " +
                                      string.Join(", ", round.Processes.Select(item => $"{item.Kind} {item.Ms:F0}")));
                    Pump(() => false, 500);
                }
            }
            Console.WriteLine($"activation refreshes skipped: {window.Controller.RefreshesSkipped}");
            File.Delete(touched);
            window.Close();
            Pump(() => false, 100);
        }
        finally
        {
            GitProcessObserver.Started = null;
            GitProcessObserver.Completed = null;
            try { Directory.Delete(directory, recursive: true); }
            catch (IOException) { }
        }

        var summary = Summarize(rounds);
        Console.WriteLine(summary);
        if (output != null)
        {
            Directory.CreateDirectory(Path.GetDirectoryName(Path.GetFullPath(output))!);
            File.WriteAllLines(output, lines);
            File.WriteAllText(Path.ChangeExtension(output, ".md"), summary);
        }
        return 0;
    }

    internal sealed record GitRun(string Kind, string Args, double StartMs, double Ms, int Exit);

    internal sealed record Round(string Mode, int Run, double? StatusAppliedMs, double DoneMs, int ProcessCount, int HelpersStarted,
        GitRun[] Processes);

    private static string Format(double? value) => value is { } ms ? ms.ToString("F0", CultureInfo.InvariantCulture) : "-";

    /// <summary>The Git command without the global options: "status", "stash list", "for-each-ref" …</summary>
    internal static string Kind(string args)
    {
        var words = args.Split(' ', StringSplitOptions.RemoveEmptyEntries).ToList();
        for (var index = 0; index < words.Count;)
        {
            if (words[index] == "-c" && index + 1 < words.Count)
                words.RemoveRange(index, 2);
            else if (words[index].StartsWith('-') && index == 0)
                words.RemoveAt(index);
            else
                break;
        }
        if (words.Count == 0)
            return "?";
        return words[0] switch
        {
            "stash" or "worktree" or "remote" or "submodule" when words.Count > 1 => $"{words[0]} {words[1]}",
            "status" => words.Contains("--ignore-submodules=dirty") || words.Contains("--ignore-submodules=all") ? "status (no recursion)" : "status",
            _ => words[0]
        };
    }

    private static double Median(IEnumerable<double> values)
    {
        var sorted = values.Order().ToArray();
        if (sorted.Length == 0)
            return double.NaN;
        return sorted.Length % 2 == 1 ? sorted[sorted.Length / 2] : (sorted[sorted.Length / 2 - 1] + sorted[sorted.Length / 2]) / 2;
    }

    private static string Summarize(IReadOnlyList<Round> rounds)
    {
        var text = new StringBuilder();
        text.AppendLine("| Mode | Rounds | Status applied (median ms) | Quiet (median ms) | Git processes (median) | Per command: count per round, median ms |");
        text.AppendLine("| --- | ---: | ---: | ---: | ---: | --- |");
        foreach (var group in rounds.GroupBy(round => round.Mode))
        {
            var applied = group.Where(round => round.StatusAppliedMs != null).Select(round => round.StatusAppliedMs!.Value).ToArray();
            var kinds = group.SelectMany(round => round.Processes).GroupBy(process => process.Kind)
                .Select(kind => $"{kind.Key} ×{kind.Count() / (double)group.Count():0.#} {Median(kind.Select(process => process.Ms)):F0}");
            text.AppendLine(CultureInfo.InvariantCulture,
                $"| {group.Key} | {group.Count()} | {(applied.Length == 0 ? "not read" : Median(applied).ToString("F0", CultureInfo.InvariantCulture))} | " +
                $"{Median(group.Select(round => round.DoneMs)):F0} | {Median(group.Select(round => (double)round.ProcessCount)):0.#} | {string.Join("; ", kinds)} |");
        }
        return text.ToString();
    }

    private static void Pump(Func<bool> done, int timeoutMs)
    {
        var clock = Stopwatch.StartNew();
        while (clock.ElapsedMilliseconds < timeoutMs)
        {
            Dispatcher.UIThread.RunJobs();
            AvaloniaHeadlessPlatform.ForceRenderTimerTick();
            Dispatcher.UIThread.RunJobs();
            if (done())
                return;
            Thread.Sleep(5);
        }
    }
}
