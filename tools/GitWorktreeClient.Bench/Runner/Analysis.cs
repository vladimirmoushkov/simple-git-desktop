using System.Text.Json;
using System.Text.Json.Nodes;

namespace GitWorktreeClient.Bench.Runner;

/// <summary>
/// Turns per-run traces into milestone statistics. Startup milestones are measured from the runner's launch
/// event; action milestones (ack, first, mark, done) from their action event. p95 uses the nearest-rank method:
/// the value at rank ceil(0.95 × n) of the sorted samples, so with n &lt; 20 it equals the maximum.
/// </summary>
internal static class Analysis
{
    public const string P95Method = "nearest-rank: sorted sample at rank ceil(0.95 × n); for n < 20 this is the maximum";
    public const double DisturbedOtherLoadPercent = 25;

    private sealed record Event(double Utc, string Ev, JsonElement E);
    private sealed record Sample(int Run, double Value);
    private sealed record Busy(double Render, double Cont, double Input, double Timer, double Other, double Frames);
    private sealed record Interval(double Start, double End, string Args, bool Top);

    private sealed class ProfileRow
    {
        public double Ms, Render, Cont, Input, Handler, Timer, Other, Frames, GitWallMs, GitCount, MaxStallMs;
        public string? LongestOp;
        public double LongestOpMs;
        public List<string> GitArgs = [];
    }

    public static readonly (string Pattern, double Ms, string Label)[] Targets =
    [
        ("startup.usable", 2000, "usable window ≤ 2 s from cold launch"),
        ("startup.firstDiff", 3000, "first small diff ≤ 3 s from cold launch"),
        ("history.enter.first", 300, "first History row ≤ 300 ms"),
        ("tab.toHistory.first.first", 300, "first History row ≤ 300 ms"),
        ("history.enter.diff", 500, "small History diff ≤ 500 ms"),
        ("tab.toHistory.first.diff", 500, "small History diff ≤ 500 ms"),
        ("history.selectFile.first", 500, "small History diff ≤ 500 ms"),
        ("history.selectCommit.diff", 500, "small History diff ≤ 500 ms"),
        ("history.reenter.content", 100, "return to unchanged History ≤ 100 ms to visible content"),
        ("tab.toHistory.content", 100, "return to unchanged History ≤ 100 ms to visible content"),
        ("history.toChanges.first", 100, "return to unchanged diff ≤ 100 ms to visible content"),
        ("tab.toChanges.first", 100, "return to unchanged diff ≤ 100 ms to visible content"),
        ("refresh.done", 350, "refresh of an unchanged checkout with a diff open ≤ 350 ms"),
        ("search.cancel.ack", 50, "Cancel acknowledgement ≤ 50 ms"),
        ("search.switchAway.ack", 50, "switch-away acknowledgement ≤ 50 ms"),
        ("*.ack", 50, "input response ≤ 50 ms"),
    ];

    public static (double Ms, string Label)? TargetFor(string milestone)
    {
        foreach (var (pattern, ms, label) in Targets)
        {
            if (pattern == milestone)
                return (ms, label);
            if (pattern.StartsWith("*.", StringComparison.Ordinal) && milestone.EndsWith(pattern[1..], StringComparison.Ordinal) &&
                !milestone.StartsWith("startup.", StringComparison.Ordinal))
                return (ms, label);
        }
        return null;
    }

    public static JsonObject Analyze(string outDir, JsonObject meta)
    {
        var samples = new Dictionary<string, List<Sample>>(StringComparer.Ordinal);
        var order = new List<string>();
        var profiles = new Dictionary<string, List<ProfileRow>>(StringComparer.Ordinal);
        var attributes = new Dictionary<string, Dictionary<string, int>>(StringComparer.Ordinal);
        var memory = new Dictionary<string, List<(double Ws, double Priv, double Managed)>>(StringComparer.Ordinal);
        var allStalls = new List<(int Run, double Ms, double At, string Phase)>();
        var gitSlowest = new List<(int Run, double Ms, string Args, int Exit)>();
        var gitPerRun = new List<(int Count, double WallMs)>();
        var runsDetail = new JsonArray();

        void Add(string name, int run, double value)
        {
            if (!samples.TryGetValue(name, out var list))
            {
                samples[name] = list = [];
                order.Add(name);
            }
            list.Add(new Sample(run, Math.Round(value, 1)));
        }

        var runDirs = Directory.GetDirectories(outDir, "run-*").OrderBy(d => d, StringComparer.Ordinal).ToList();
        foreach (var runDir in runDirs)
        {
            var run = int.Parse(Path.GetFileName(runDir)["run-".Length..]);
            var tracePath = Path.Combine(runDir, "trace.jsonl");
            if (!File.Exists(tracePath))
                continue;
            var events = Read(tracePath);
            var launch = events.FirstOrDefault(e => e.Ev == "launch")?.Utc ?? events.FirstOrDefault()?.Utc ?? 0;
            var actions = new Dictionary<string, (string Name, double Utc, Busy Busy)>();
            // The app's synchronous handlers for an injected input run inside the probe's own dispatcher operation;
            // the probe stamps `input` when injection returns, so input.utc - action.utc is that handler time.
            var handlerEnd = events.Where(e => e.Ev == "input").GroupBy(e => Id(e.E)).ToDictionary(g => g.Key, g => g.First().Utc);
            var stalls = events.Where(e => e.Ev == "stall")
                .Select(e => (Ms: e.E.GetProperty("ms").GetDouble(), At: e.E.GetProperty("at").GetDouble(), Phase: Str(e.E, "phase") ?? "")).ToList();
            // Traces without a stall phase (Avalonia frontend before trace phases): a stall that began before the
            // usable milestone belongs to startup, not to the first interaction.
            if (events.FirstOrDefault(e => e.Ev == "usable") is { } usableEvent)
                stalls = stalls.Select(s => s.Phase.Length == 0 && s.At < usableEvent.Utc ? s with { Phase = "startup" } : s).ToList();
            var ops = events.Where(e => e.Ev == "op")
                .Select(e => (Start: e.Utc, Ms: e.E.GetProperty("ms").GetDouble(), Name: Str(e.E, "name") ?? "?", Cat: Str(e.E, "cat") ?? "")).ToList();
            var gits = events.Where(e => e.Ev == "git" && e.E.TryGetProperty("ms", out _))
                .Select(e => new Interval(e.Utc, e.Utc + e.E.GetProperty("ms").GetDouble(), Str(e.E, "args") ?? "", e.E.TryGetProperty("top", out var top) && top.GetBoolean()))
                .ToList();
            var errors = new JsonArray();
            var timeouts = new JsonArray();
            JsonObject? load = null;
            var ended = false;

            // "@commit" milestones: the UI-thread commit of the frame. The WPF probe's frame time already is WPF's
            // UI-thread commit (trace has a "hook" event), so its @commit value is utc; Avalonia frontends write
            // committedUtc next to the presented-frame utc. See tools/README.md, "Commit and presented times".
            var commitIsUtc = events.Any(e => e.Ev == "hook");
            double? CommitOf(Event e) =>
                e.E.TryGetProperty("committedUtc", out var c) && c.ValueKind == JsonValueKind.Number && c.GetDouble() > 0 ? c.GetDouble()
                : commitIsUtc && !e.E.TryGetProperty("noFrame", out _) ? e.Utc : null;

            foreach (var e in events)
            {
                switch (e.Ev)
                {
                    case "hook": Add("startup.hook", run, e.Utc - launch); break;
                    case "window":
                        Add("startup.window", run, e.Utc - launch);
                        if (CommitOf(e) is { } windowCommit)
                            Add("startup.window@commit", run, windowCommit - launch);
                        break;
                    case "usable":
                        Add("startup.usable", run, e.Utc - launch);
                        if (CommitOf(e) is { } usableCommit)
                            Add("startup.usable@commit", run, usableCommit - launch);
                        break;
                    case "proc" when Str(e.E, "role") == "app": Add("startup.processCreated", run, e.Utc - launch); break;
                    case "action":
                        actions[Id(e.E)] = (Str(e.E, "name")!, e.Utc, BusyOf(e.E));
                        break;
                    case "ack" or "first" or "done" or "mark":
                    {
                        var id = Id(e.E);
                        if (id == "startup")
                        {
                            if (e.Ev is "first" or "done")
                            {
                                var startupName = e.Ev == "first" ? "startup.firstDiff" : "startup.diffDone";
                                Add(startupName, run, e.Utc - launch);
                                if (CommitOf(e) is { } startupCommit)
                                    Add(startupName + "@commit", run, startupCommit - launch);
                            }
                            break;
                        }
                        if (!actions.TryGetValue(id, out var action))
                            break;
                        var milestone = $"{action.Name}.{(e.Ev == "mark" ? Str(e.E, "mark") : e.Ev)}";
                        var elapsed = e.Utc - action.Utc;
                        Add(milestone, run, elapsed);
                        if (CommitOf(e) is { } committed)
                            Add(milestone + "@commit", run, committed - action.Utc);
                        if (e.Ev == "done")
                            foreach (var property in e.E.EnumerateObject())
                                if (property.Value.ValueKind is JsonValueKind.True or JsonValueKind.False)
                                {
                                    if (!attributes.TryGetValue(action.Name, out var counts))
                                        attributes[action.Name] = counts = new();
                                    var key = $"{property.Name}={property.Value.GetBoolean().ToString().ToLowerInvariant()}";
                                    counts[key] = counts.GetValueOrDefault(key) + 1;
                                }
                        var busy = BusyOf(e.E);
                        var row = new ProfileRow
                        {
                            Ms = elapsed,
                            Render = busy.Render - action.Busy.Render,
                            Cont = busy.Cont - action.Busy.Cont,
                            Input = busy.Input - action.Busy.Input,
                            Timer = busy.Timer - action.Busy.Timer,
                            Other = busy.Other - action.Busy.Other,
                            Frames = busy.Frames - action.Busy.Frames,
                            Handler = handlerEnd.TryGetValue(id, out var inputUtc) ? Math.Max(0, Math.Min(inputUtc, e.Utc) - action.Utc) : 0,
                        };
                        var window = (action.Utc, e.Utc);
                        var overlapping = gits.Where(g => g.Top && g.Start < window.Item2 && g.End > window.Item1).ToList();
                        row.GitCount = overlapping.Count;
                        row.GitWallMs = UnionMs(overlapping.Select(g => (Math.Max(g.Start, window.Item1), Math.Min(g.End, window.Item2))));
                        row.GitArgs = overlapping.Select(g => Verb(g.Args)).ToList();
                        row.MaxStallMs = stalls.Where(s => s.At < window.Item2 && s.At + s.Ms > window.Item1).Select(s => s.Ms).DefaultIfEmpty(0).Max();
                        var longest = ops.Where(o => o.Start >= window.Item1 && o.Start < window.Item2).OrderByDescending(o => o.Ms).FirstOrDefault();
                        row.LongestOp = longest.Name;
                        row.LongestOpMs = longest.Ms;
                        if (!profiles.TryGetValue(milestone, out var rows))
                            profiles[milestone] = rows = [];
                        rows.Add(row);
                        break;
                    }
                    case "mem":
                    {
                        var phase = Str(e.E, "phase") ?? "?";
                        if (!memory.TryGetValue(phase, out var list))
                            memory[phase] = list = [];
                        list.Add((e.E.GetProperty("workingSetMb").GetDouble(), e.E.GetProperty("privateMb").GetDouble(), e.E.GetProperty("managedMb").GetDouble()));
                        break;
                    }
                    case "error":
                        errors.Add($"{Str(e.E, "what")} {Str(e.E, "exception")}".Trim());
                        break;
                    case "timeout":
                        timeouts.Add($"{Str(e.E, "name")} #{Id(e.E)} ack={Bool(e.E, "ack")} first={Bool(e.E, "first")} done={Bool(e.E, "done")} busy=[{Str(e.E, "busyReasons")}]");
                        break;
                    case "load":
                        load = JsonNode.Parse(e.E.GetRawText())!.AsObject();
                        break;
                    case "end":
                        ended = true;
                        break;
                }
            }

            // Cancellation reaches Git: time from the cancelling input until the running `git log` exits.
            foreach (var (_, action) in actions)
            {
                if (!action.Name.EndsWith(".cancel", StringComparison.Ordinal) && !action.Name.EndsWith(".switchAway", StringComparison.Ordinal))
                    continue;
                var running = gits.Where(g => g.Top && g.Start < action.Utc && g.End > action.Utc && Verb(g.Args) == "log").ToList();
                if (running.Count > 0)
                    Add($"{action.Name}.gitExit", run, running.Max(g => g.End) - action.Utc);
            }

            foreach (var stall in stalls)
                allStalls.Add((run, stall.Ms, stall.At, stall.Phase));
            var topGits = gits.Where(g => g.Top).ToList();
            gitPerRun.Add((topGits.Count, topGits.Sum(g => g.End - g.Start)));
            foreach (var g in events.Where(e => e.Ev == "git" && e.E.TryGetProperty("ms", out _) && e.E.TryGetProperty("top", out var t) && t.GetBoolean()))
                gitSlowest.Add((run, g.E.GetProperty("ms").GetDouble(), Str(g.E, "args") ?? "", g.E.TryGetProperty("exit", out var x) ? x.GetInt32() : -1));
            var other = load?["otherPercent"]?.GetValue<double>();
            runsDetail.Add(new JsonObject
            {
                ["run"] = run,
                ["trace"] = Path.GetRelativePath(outDir, tracePath),
                ["ended"] = ended,
                ["outcome"] = load?["outcome"]?.GetValue<string>(),
                ["wallSeconds"] = load?["wallSeconds"]?.GetValue<double>(),
                ["machineBusyPercent"] = load?["machineBusyPercent"]?.GetValue<double>(),
                ["otherLoadPercent"] = other,
                ["disturbed"] = other > DisturbedOtherLoadPercent,
                ["stallCount"] = stalls.Count,
                ["worstStallMs"] = stalls.Select(s => s.Ms).DefaultIfEmpty(0).Max(),
                ["gitProcesses"] = topGits.Count,
                ["errors"] = errors,
                ["timeouts"] = timeouts,
            });
        }

        var milestones = new JsonArray();
        foreach (var name in order)
        {
            var values = samples[name].Select(s => s.Value).ToList();
            var stats = Stats(values);
            var target = TargetFor(name);
            stats["name"] = name;
            if (target is { } t)
            {
                stats["targetMs"] = t.Ms;
                stats["target"] = t.Label;
                stats["verdict"] = values.Count == 0 ? "no data" : stats["p95"]!.GetValue<double>() <= t.Ms ? "met" : "missed";
            }
            stats["firstRun"] = new JsonArray(samples[name].Where(s => s.Run == samples[name].Min(x => x.Run)).Select(s => (JsonNode)s.Value).ToArray());
            stats["samples"] = new JsonArray(samples[name].Select(s => (JsonNode)new JsonArray(s.Run, s.Value)).ToArray());
            milestones.Add(Reorder(stats));
        }

        var profile = new JsonObject();
        foreach (var (name, rows) in profiles)
        {
            profile[name] = new JsonObject
            {
                ["n"] = rows.Count,
                ["medianMs"] = Median(rows.Select(r => r.Ms)),
                ["uiBusyMedianMs"] = new JsonObject
                {
                    ["render"] = Median(rows.Select(r => r.Render)),
                    ["continuations"] = Median(rows.Select(r => r.Cont)),
                    ["input"] = Median(rows.Select(r => r.Input)),
                    ["inputHandler"] = Median(rows.Select(r => r.Handler)),
                    ["timers"] = Median(rows.Select(r => r.Timer)),
                    ["other"] = Median(rows.Select(r => r.Other)),
                },
                ["framesMedian"] = Median(rows.Select(r => r.Frames)),
                ["gitWallMedianMs"] = Median(rows.Select(r => r.GitWallMs)),
                ["gitProcessesMedian"] = Median(rows.Select(r => r.GitCount)),
                ["gitCommands"] = new JsonArray(rows.SelectMany(r => r.GitArgs).GroupBy(a => a).OrderByDescending(g => g.Count())
                    .Take(5).Select(g => (JsonNode)$"{g.Key} ×{g.Count()}").ToArray()),
                ["maxStallMedianMs"] = Median(rows.Select(r => r.MaxStallMs)),
                ["longestOps"] = new JsonArray(rows.Where(r => r.LongestOp != null).GroupBy(r => r.LongestOp!)
                    .OrderByDescending(g => g.Count()).Take(3)
                    .Select(g => (JsonNode)$"{g.Key} (×{g.Count()}, median {Median(g.Select(r => r.LongestOpMs))} ms)").ToArray()),
            };
        }

        var stallsNode = new JsonObject
        {
            ["thresholdMs"] = 50,
            ["method"] = "Input-priority dispatcher heartbeat from a background thread every ~4 ms; stall = queue wait > 50 ms",
            ["total"] = allStalls.Count,
            ["worstMs"] = allStalls.Select(s => s.Ms).DefaultIfEmpty(0).Max(),
            ["worstPhase"] = allStalls.OrderByDescending(s => s.Ms).Select(s => s.Phase).FirstOrDefault(),
            ["perRunWorst"] = Stats(runsDetail.Select(r => r!["worstStallMs"]!.GetValue<double>()).ToList()),
            ["perRunCount"] = Stats(runsDetail.Select(r => (double)r!["stallCount"]!.GetValue<int>()).ToList()),
            ["startupWorstMs"] = allStalls.Where(s => s.Phase.StartsWith("startup", StringComparison.Ordinal)).Select(s => s.Ms).DefaultIfEmpty(0).Max(),
            ["interactionWorstMs"] = allStalls.Where(s => !s.Phase.StartsWith("startup", StringComparison.Ordinal)).Select(s => s.Ms).DefaultIfEmpty(0).Max(),
            ["interactionCount"] = allStalls.Count(s => !s.Phase.StartsWith("startup", StringComparison.Ordinal)),
            ["byPhase"] = new JsonObject(allStalls.GroupBy(s => s.Phase).OrderByDescending(g => g.Max(s => s.Ms))
                .Select(g => KeyValuePair.Create(g.Key, (JsonNode?)new JsonObject
                {
                    ["count"] = g.Count(), ["worstMs"] = g.Max(s => s.Ms), ["medianMs"] = Median(g.Select(s => s.Ms))
                }))),
        };

        var memoryNode = new JsonObject();
        foreach (var (phase, list) in memory)
            memoryNode[phase] = new JsonObject
            {
                ["workingSetMb"] = Stats(list.Select(m => m.Ws).ToList()),
                ["privateMb"] = Stats(list.Select(m => m.Priv).ToList()),
                ["managedMb"] = Stats(list.Select(m => m.Managed).ToList()),
            };

        var attributesNode = new JsonObject();
        foreach (var (name, counts) in attributes)
            attributesNode[name] = new JsonObject(counts.OrderBy(c => c.Key).Select(c => KeyValuePair.Create(c.Key, (JsonNode?)c.Value)));

        var result = JsonNode.Parse(meta.ToJsonString())!.AsObject();
        result["p95Method"] = P95Method;
        result["runs"] = runsDetail.Count;
        result["disturbedRuns"] = runsDetail.Count(r => r!["disturbed"]?.GetValue<bool>() == true);
        result["otherLoadPercent"] = Stats(runsDetail.Where(r => r!["otherLoadPercent"] != null)
            .Select(r => r!["otherLoadPercent"]!.GetValue<double>()).ToList());
        result["milestones"] = milestones;
        result["stalls"] = stallsNode;
        result["memory"] = memoryNode;
        result["git"] = new JsonObject
        {
            ["method"] = OperatingSystem.IsWindows()
                ? "Job object completion port (JOB_OBJECT_MSG_NEW_PROCESS/EXIT_PROCESS) + GetProcessTimes; top = direct child of the app"
                : "not observed on this platform",
            ["perRunCount"] = Stats(gitPerRun.Select(g => (double)g.Count).ToList()),
            ["perRunWallMs"] = Stats(gitPerRun.Select(g => g.WallMs).ToList()),
            ["slowest"] = new JsonArray(gitSlowest.OrderByDescending(g => g.Ms).Take(12)
                .Select(g => (JsonNode)new JsonObject { ["run"] = g.Run, ["ms"] = Math.Round(g.Ms, 1), ["exit"] = g.Exit, ["args"] = Shorten(g.Args, 160) }).ToArray()),
        };
        result["attributes"] = attributesNode;
        result["profile"] = profile;
        result["runsDetail"] = runsDetail;
        return result;
    }

    private static JsonObject Reorder(JsonObject stats)
    {
        var ordered = new JsonObject();
        foreach (var key in new[] { "name", "n", "min", "median", "p95", "max", "mean", "targetMs", "target", "verdict", "firstRun", "samples" })
            if (stats.ContainsKey(key))
            {
                var value = stats[key];
                stats.Remove(key);
                ordered[key] = value;
            }
        return ordered;
    }

    public static JsonObject Stats(List<double> values)
    {
        if (values.Count == 0)
            return new JsonObject { ["n"] = 0 };
        var sorted = values.OrderBy(v => v).ToList();
        return new JsonObject
        {
            ["n"] = sorted.Count,
            ["min"] = Math.Round(sorted[0], 1),
            ["median"] = Median(sorted),
            ["p95"] = Math.Round(sorted[(int)Math.Ceiling(0.95 * sorted.Count) - 1], 1),
            ["max"] = Math.Round(sorted[^1], 1),
            ["mean"] = Math.Round(sorted.Average(), 1),
        };
    }

    public static double Median(IEnumerable<double> source)
    {
        var sorted = source.OrderBy(v => v).ToList();
        if (sorted.Count == 0)
            return 0;
        var middle = sorted.Count / 2;
        return Math.Round(sorted.Count % 2 == 1 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2, 1);
    }

    private static double UnionMs(IEnumerable<(double Start, double End)> intervals)
    {
        double total = 0, currentStart = double.NaN, currentEnd = double.NaN;
        foreach (var (start, end) in intervals.Where(i => i.End > i.Start).OrderBy(i => i.Start))
        {
            if (double.IsNaN(currentStart) || start > currentEnd)
            {
                if (!double.IsNaN(currentStart))
                    total += currentEnd - currentStart;
                (currentStart, currentEnd) = (start, end);
            }
            else
                currentEnd = Math.Max(currentEnd, end);
        }
        if (!double.IsNaN(currentStart))
            total += currentEnd - currentStart;
        return Math.Round(total, 1);
    }

    /// <summary>The Git subcommand: first argument after the global options the app always passes.</summary>
    private static string Verb(string args)
    {
        var tokens = args.Split(' ', StringSplitOptions.RemoveEmptyEntries);
        for (var i = 0; i < tokens.Length; i++)
        {
            var token = tokens[i];
            if (token == "-c" || token == "-C") { i++; continue; }
            if (token.StartsWith('-'))
                continue;
            return token;
        }
        return "?";
    }

    private static string Shorten(string text, int max) => text.Length <= max ? text : text[..max] + "…";

    private static List<Event> Read(string path)
    {
        var list = new List<Event>();
        foreach (var line in File.ReadLines(path))
        {
            if (string.IsNullOrWhiteSpace(line))
                continue;
            try
            {
                var element = JsonDocument.Parse(line).RootElement;
                list.Add(new Event(element.GetProperty("utc").GetDouble(), element.GetProperty("ev").GetString() ?? "", element));
            }
            catch (JsonException) { }
        }
        return list.Select((e, index) => (e, index)).OrderBy(x => x.e.Utc).ThenBy(x => x.index).Select(x => x.e).ToList();
    }

    private static string Id(JsonElement e) => e.TryGetProperty("id", out var id)
        ? id.ValueKind == JsonValueKind.Number ? id.GetRawText() : id.GetString() ?? ""
        : "";

    private static string? Str(JsonElement e, string name) =>
        e.TryGetProperty(name, out var value) && value.ValueKind == JsonValueKind.String ? value.GetString() : null;

    private static bool Bool(JsonElement e, string name) => e.TryGetProperty(name, out var value) && value.ValueKind == JsonValueKind.True;

    private static Busy BusyOf(JsonElement e)
    {
        if (!e.TryGetProperty("busy", out var b))
            return new Busy(0, 0, 0, 0, 0, 0);
        double G(string n) => b.TryGetProperty(n, out var v) ? v.GetDouble() : 0;
        return new Busy(G("render"), G("cont"), G("input"), G("timer"), G("other"), G("frames"));
    }
}
