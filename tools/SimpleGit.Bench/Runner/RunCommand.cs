using System.Diagnostics;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using SimpleGit.Bench.Fixtures;

namespace SimpleGit.Bench.Runner;

/// <summary>
/// `run`: launches the target n times (fresh process each time; private desktop and job object on Windows),
/// passes the scenario to the in-process driver through environment variables, collects each JSONL trace,
/// adds Git child-process events observed through the job, then writes results.json and results.md.
/// </summary>
internal static class RunCommand
{
    // R32, the real WPF build the baseline runs, still has the old names: its own settings variable and assemblies.
    private const string R32SettingsVariable = "GIT_WORKTREE_CLIENT_SETTINGS_PATH";
    private static readonly string[] R32Assemblies = ["GitWorktreeClient.dll", "GitWorktreeClient.Core.dll"];

    private sealed record Variant(string Key, string Label, string Target, string? Hook, string OutDir, JsonObject Meta);

    public static int Execute(Options o)
    {
        var scenario = o.Require("scenario");
        var runs = int.Parse(o.Get("runs") ?? "10");
        var outDir = Path.GetFullPath(o.Require("out"));
        var timeout = TimeSpan.FromSeconds(double.Parse(o.Get("timeout") ?? "900"));
        var fresh = o.Get("fresh-disposable") is { } freshDir ? Path.GetFullPath(freshDir) : null;
        var repo = o.Get("repo") is { } r ? Path.GetFullPath(r) : fresh != null ? Path.Combine(fresh, "work") : throw new ArgumentException("--repo is required");
        var privateDesktop = !o.Has("no-private-desktop");
        var cooldown = TimeSpan.FromSeconds(double.Parse(o.Get("cooldown") ?? "2"));
        var maxLoad = o.Get("max-load") is { } ml ? double.Parse(ml) : (double?)null;
        var maxWait = TimeSpan.FromSeconds(double.Parse(o.Get("max-wait") ?? "600"));
        var options = new Dictionary<string, string>();
        var extraEnvironment = new Dictionary<string, string>();
        foreach (var pair in o.All("env"))
        {
            var equals = pair.IndexOf('=');
            if (equals <= 0)
                throw new ArgumentException("--env expects KEY=VALUE");
            extraEnvironment[pair[..equals]] = pair[(equals + 1)..];
        }
        foreach (var pair in o.All("set"))
        {
            var equals = pair.IndexOf('=');
            if (equals <= 0)
                throw new ArgumentException("--set expects key=value");
            options[pair[..equals]] = pair[(equals + 1)..];
        }
        var recent = o.All("recent").Select(Path.GetFullPath).ToList();
        Directory.CreateDirectory(outDir);

        // One target, or two (--target-b) run interleaved A, B, A, B ... in the same session for paired comparison.
        var paired = o.Get("target-b") != null;
        var variants = new List<Variant> { MakeVariant("A", o.Require("target"), o.Get("hook"), o.Get("label")) };
        if (paired)
            variants.Add(MakeVariant("B", o.Require("target-b"), o.Get("hook-b") ?? o.Get("hook"), o.Get("label-b")));

        Variant MakeVariant(string key, string targetArg, string? hookArg, string? label)
        {
            var target = Path.GetFullPath(targetArg);
            if (!File.Exists(target))
                throw new ArgumentException("Target not found: " + target);
            // --hook none: the target writes trace contract v1 itself (reads SIMPLE_GIT_DESKTOP_BENCH_TRACE).
            string? hook = hookArg is "none" ? null : Path.GetFullPath(hookArg ?? DefaultHook());
            if (hook != null && !File.Exists(hook))
                throw new ArgumentException("Probe (startup hook) not found: " + hook + ". Build tools/SimpleGit.WpfProbe, pass --hook, or --hook none.");
            var dir = paired ? Path.Combine(outDir, key) : outDir;
            Directory.CreateDirectory(dir);
            var meta = new JsonObject
            {
                ["contract"] = 1,
                ["tool"] = "simplegit-bench/1",
                ["scenario"] = scenario,
                ["label"] = label ?? (paired ? $"{Path.GetFileName(outDir)}-{key}" : Path.GetFileName(outDir)),
                ["variant"] = paired ? key : null,
                ["interleaved"] = paired,
                ["target"] = new JsonObject { ["path"] = target, ["sha256"] = Sha256(target) },
                ["targetFiles"] = HashSiblings(target),
                ["hook"] = hook == null ? null : new JsonObject { ["path"] = hook, ["sha256"] = Sha256(hook) },
                ["repo"] = repo,
                ["freshDisposable"] = fresh,
                ["recent"] = new JsonArray(recent.Select(p => (JsonNode)p).ToArray()),
                ["environment"] = new JsonObject(extraEnvironment.Select(pair => KeyValuePair.Create(pair.Key, (JsonNode?)pair.Value))),
                ["options"] = new JsonObject(options.Select(pair => KeyValuePair.Create(pair.Key, (JsonNode?)pair.Value))),
                ["runsRequested"] = runs,
                ["privateDesktop"] = privateDesktop && OperatingSystem.IsWindows(),
                ["machine"] = Machine.Describe(),
                ["startedUtc"] = DateTime.UtcNow.ToString("O"),
            };
            File.WriteAllText(Path.Combine(dir, "run-meta.json"), meta.ToJsonString(Json.Indented));
            return new Variant(key, meta["label"]!.GetValue<string>(), target, hook, dir, meta);
        }

        for (var run = 1; run <= runs; run++)
        {
            // --abba flips the order on even rounds (A B B A ...) so neither target always runs second.
            foreach (var variant in o.Has("abba") && run % 2 == 0 ? Enumerable.Reverse(variants) : variants)
            {
                if (fresh != null)
                {
                    var watch = Stopwatch.StartNew();
                    DisposableFixture.Create(fresh, quiet: true);
                    Log($"run {run}{(paired ? variant.Key : "")}: regenerated disposable fixture in {watch.Elapsed.TotalSeconds:F1} s");
                }
                var preLoad = WaitForLoad(maxLoad, maxWait);
                var runDir = Path.Combine(variant.OutDir, $"run-{run:D2}");
                if (Directory.Exists(runDir))
                    Directory.Delete(runDir, recursive: true);
                Directory.CreateDirectory(runDir);
                var summary = RunOnce(run, runDir, variant.Target, variant.Hook, repo, scenario, options, recent, timeout, privateDesktop, preLoad, extraEnvironment);
                Log($"run {run}/{runs}{(paired ? " " + variant.Key : "")}: {summary}");
                Thread.Sleep(cooldown);
            }
        }

        var reports = new List<string>();
        foreach (var variant in variants)
        {
            variant.Meta["finishedUtc"] = DateTime.UtcNow.ToString("O");
            File.WriteAllText(Path.Combine(variant.OutDir, "run-meta.json"), variant.Meta.ToJsonString(Json.Indented));
            var results = Analysis.Analyze(variant.OutDir, variant.Meta);
            File.WriteAllText(Path.Combine(variant.OutDir, "results.json"), results.ToJsonString(Json.Indented));
            File.WriteAllText(Path.Combine(variant.OutDir, "results.md"), Report.Markdown(results));
            reports.Add(Report.Markdown(results));
        }
        foreach (var report in reports)
            Console.WriteLine(report);
        if (paired)
            Compare.Execute(Path.Combine(variants[0].OutDir, "results.json"), Path.Combine(variants[1].OutDir, "results.json"),
                Path.Combine(outDir, "compare.md"));
        return 0;
    }

    /// <summary>Recomputes results.json and results.md from run-meta.json and the run-NN traces.</summary>
    public static int Reanalyze(string outDir)
    {
        outDir = Path.GetFullPath(outDir);
        var meta = JsonNode.Parse(File.ReadAllText(Path.Combine(outDir, "run-meta.json")))!.AsObject();
        var results = Analysis.Analyze(outDir, meta);
        File.WriteAllText(Path.Combine(outDir, "results.json"), results.ToJsonString(Json.Indented));
        File.WriteAllText(Path.Combine(outDir, "results.md"), Report.Markdown(results));
        Console.WriteLine(Report.Markdown(results));
        return 0;
    }

    private static string RunOnce(int run, string runDir, string target, string? hook, string repo, string scenario,
        Dictionary<string, string> options, List<string> recent, TimeSpan timeout, bool privateDesktop, double? preLoad,
        Dictionary<string, string> extraEnvironment)
    {
        var trace = Path.Combine(runDir, "trace.jsonl");
        var settings = Path.Combine(runDir, "settings.json");
        File.WriteAllText(settings, SeedSettings(recent));

        var environment = Environment.GetEnvironmentVariables().Cast<System.Collections.DictionaryEntry>()
            .ToDictionary(e => (string)e.Key, e => (string?)e.Value ?? "", StringComparer.OrdinalIgnoreCase);
        foreach (var key in environment.Keys.Where(k => k.StartsWith("GIT_TRACE", StringComparison.OrdinalIgnoreCase) ||
                                                         k.StartsWith("SIMPLE_GIT_DESKTOP_BENCH_", StringComparison.OrdinalIgnoreCase) ||
                                                         k is "DOTNET_STARTUP_HOOKS" or "GIT_DIR" or "GIT_WORK_TREE").ToList())
            environment.Remove(key);
        if (hook != null)
            environment["DOTNET_STARTUP_HOOKS"] = hook;
        // Each target reads only its own variable: Simple Git Desktop's, or R32's.
        environment["SIMPLE_GIT_DESKTOP_SETTINGS_PATH"] = settings;
        environment[R32SettingsVariable] = settings;
        environment["SIMPLE_GIT_DESKTOP_BENCH_TRACE"] = trace;
        environment["SIMPLE_GIT_DESKTOP_BENCH_SCENARIO"] = scenario;
        environment["SIMPLE_GIT_DESKTOP_BENCH_OPTIONS"] = JsonSerializer.Serialize(options);
        foreach (var (key, value) in extraEnvironment)
            environment[key] = value.Replace("{run}", run.ToString("D2")).Replace("{runDir}", runDir);

        var launchUtc = Now();
        File.WriteAllText(trace, Line(launchUtc, "launch", scenario, w =>
        {
            w.WriteNumber("run", run);
            w.WriteString("target", target);
            w.WriteString("repo", repo);
        }));

        var watch = Stopwatch.StartNew();
        string outcome;
        IReadOnlyList<ChildProcess> processes = [];
        int appPid;
        JsonObject load;
        if (OperatingSystem.IsWindows())
        {
            using var launcher = new WindowsLauncher(privateDesktop);
            launcher.Start(target, [repo], environment, Path.GetDirectoryName(target)!);
            appPid = launcher.ProcessId;
#pragma warning disable CA1416 // inside OperatingSystem.IsWindows()
            outcome = WaitForEnd(trace, timeout, () => launcher.HasExited);
#pragma warning restore CA1416
            if (!launcher.WaitForExit(TimeSpan.FromSeconds(15)))
            {
                outcome += "; killed after end";
                launcher.Kill();
                launcher.WaitForExit(TimeSpan.FromSeconds(10));
            }
            Thread.Sleep(300); // let the job port report the last exits
            var cpu = launcher.CpuLoad();
            load = new JsonObject
            {
                ["machineBusyPercent"] = Math.Round(cpu.MachineBusyPercent, 1),
                ["targetPercent"] = Math.Round(cpu.TargetPercent, 1),
                ["otherPercent"] = Math.Round(cpu.OtherPercent, 1),
                ["targetCpuSeconds"] = Math.Round(cpu.TargetCpuSeconds, 2),
                ["logicalProcessors"] = Environment.ProcessorCount,
            };
            processes = launcher.Processes();
            launcher.Kill();
        }
        else
        {
            var info = new ProcessStartInfo(target) { UseShellExecute = false };
            info.ArgumentList.Add(repo);
            info.Environment.Clear();
            foreach (var (key, value) in environment)
                info.Environment[key] = value;
            using var process = Process.Start(info)!;
            appPid = process.Id;
            outcome = WaitForEnd(trace, timeout, () => process.HasExited);
            if (!process.WaitForExit(15_000))
            {
                outcome += "; killed after end";
                process.Kill(entireProcessTree: true);
            }
            load = new JsonObject { ["note"] = "CPU load and Git child processes are only observed on Windows" };
        }

        var lines = new StringBuilder();
        foreach (var p in processes)
        {
            var image = Path.GetFileName(p.Image);
            var isGit = image.StartsWith("git", StringComparison.OrdinalIgnoreCase) && image.EndsWith(".exe", StringComparison.OrdinalIgnoreCase);
            var role = p.Pid == appPid ? "app" : isGit ? "git" : "proc";
            lines.Append(Line(p.StartUtc ?? launchUtc, role == "git" ? "git" : "proc", scenario, w =>
            {
                if (role == "git")
                    w.WriteString("args", Arguments(p.CommandLine));
                w.WriteNumber("pid", p.Pid);
                w.WriteNumber("ppid", p.ParentPid);
                w.WriteString("image", image);
                w.WriteString("role", role);
                w.WriteBoolean("top", p.ParentPid == appPid);
                if (p.StartUtc is { } start && p.EndUtc is { } end)
                    w.WriteNumber("ms", Math.Round(end - start, 1));
                if (p.EndUtc is { } endUtc)
                    w.WriteNumber("endUtc", Math.Round(endUtc, 3));
                if (p.ExitCode is { } exit)
                    w.WriteNumber("exit", exit);
                w.WriteBoolean("observed", p.StartUtc != null);
            }));
        }
        lines.Append(Line(Now(), "load", scenario, w =>
        {
            foreach (var (key, value) in load)
                if (value is JsonValue v && (v.TryGetValue<double>(out var number) || v.TryGetValue<int>(out var whole) && (number = whole) == whole))
                    w.WriteNumber(key, number);
                else
                    w.WriteString(key, value?.ToString());
            w.WriteNumber("wallSeconds", Math.Round(watch.Elapsed.TotalSeconds, 2));
            if (preLoad is { } busy)
                w.WriteNumber("preRunBusyPercent", busy);
            w.WriteString("outcome", outcome);
        }));
        File.AppendAllText(trace, lines.ToString());
        var error = trace + ".error.txt";
        return $"{outcome}, {watch.Elapsed.TotalSeconds:F1} s, other load {load["otherPercent"]}%" +
               (File.Exists(error) ? " (probe error file present)" : "");
    }

    /// <summary>Samples machine CPU for 2 s; with --max-load, waits (up to --max-wait) for a quieter machine.</summary>
    private static double? WaitForLoad(double? maxLoad, TimeSpan maxWait)
    {
        var watch = Stopwatch.StartNew();
        while (true)
        {
            var busy = Machine.BusyPercent(TimeSpan.FromSeconds(2));
            if (maxLoad == null || busy == null || busy <= maxLoad || watch.Elapsed > maxWait)
            {
                if (maxLoad != null && busy > maxLoad)
                    Log($"machine still {busy}% busy after waiting {watch.Elapsed.TotalSeconds:F0} s; running anyway");
                return busy;
            }
            Thread.Sleep(5000);
        }
    }

    private static string WaitForEnd(string trace, TimeSpan timeout, Func<bool> exited)
    {
        var watch = Stopwatch.StartNew();
        long position = 0;
        var tail = new StringBuilder();
        while (watch.Elapsed < timeout)
        {
            using (var stream = new FileStream(trace, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete))
            {
                if (stream.Length > position)
                {
                    stream.Position = position;
                    using var reader = new StreamReader(stream, Encoding.UTF8, false, 1 << 16, leaveOpen: true);
                    tail.Append(reader.ReadToEnd());
                    position = stream.Length;
                    if (tail.ToString().Contains("\"ev\":\"end\"", StringComparison.Ordinal))
                        return "ended";
                    if (tail.Length > 4096)
                        tail.Remove(0, tail.Length - 4096);
                }
            }
            if (exited())
                return "exited before end";
            Thread.Sleep(100);
        }
        return "timeout";
    }

    private static string SeedSettings(List<string> recent)
    {
        var entries = new JsonArray();
        foreach (var checkout in recent)
        {
            var common = GitCli.Run(checkout, "rev-parse", "--path-format=absolute", "--git-common-dir").Trim().Replace('/', '\\');
            var main = Path.GetFileName(common).Equals(".git", StringComparison.OrdinalIgnoreCase) ? Path.GetDirectoryName(common)! : checkout;
            entries.Add(new JsonObject { ["CommonDirectory"] = common, ["MainPath"] = main, ["CheckoutPath"] = checkout, ["Alias"] = null });
        }
        return new JsonObject { ["Recent"] = entries }.ToJsonString();
    }

    private static string Arguments(string commandLine)
    {
        var line = commandLine.TrimStart();
        if (line.StartsWith('"'))
        {
            var close = line.IndexOf('"', 1);
            return close > 0 ? line[(close + 1)..].Trim() : line;
        }
        var space = line.IndexOf(' ');
        return space > 0 ? line[(space + 1)..].Trim() : "";
    }

    internal static double Now() => (DateTime.UtcNow.Ticks - DateTime.UnixEpoch.Ticks) / 10_000.0;

    private static string Line(double utc, string ev, string scenario, Action<Utf8JsonWriter> fields)
    {
        using var buffer = new MemoryStream();
        using (var w = new Utf8JsonWriter(buffer, new JsonWriterOptions { Encoder = Json.Compact.Encoder }))
        {
            w.WriteStartObject();
            w.WriteNumber("utc", Math.Round(utc, 3));
            w.WriteString("ev", ev);
            w.WriteString("scenario", scenario);
            fields(w);
            w.WriteEndObject();
        }
        return Encoding.UTF8.GetString(buffer.ToArray()) + "\n";
    }

    private static string DefaultHook()
    {
        var bin = AppContext.BaseDirectory;
        var candidate = Path.GetFullPath(Path.Combine(bin, "..", "..", "SimpleGit.WpfProbe", "release", "SimpleGit.WpfProbe.dll"));
        return candidate;
    }

    internal static string Sha256(string file)
    {
        using var stream = File.OpenRead(file);
        return Convert.ToHexString(SHA256.HashData(stream));
    }

    private static JsonObject HashSiblings(string target)
    {
        var dir = Path.GetDirectoryName(target)!;
        var result = new JsonObject();
        foreach (var name in new[] { "SimpleGit.Desktop.dll", "SimpleGit.Core.dll" }.Concat(R32Assemblies).Append("LibGit2Sharp.dll"))
        {
            var path = Path.Combine(dir, name);
            if (File.Exists(path))
                result[name] = Sha256(path);
        }
        return result;
    }

    private static void Log(string text) => Console.Error.WriteLine($"[{DateTime.Now:HH:mm:ss}] {text}");
}