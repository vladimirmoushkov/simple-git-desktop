using System.Globalization;
using System.Text;
using System.Text.Json.Nodes;

namespace GitWorktreeClient.Bench.Runner;

internal static class Report
{
    public static int Rewrite(string resultsPath)
    {
        var results = JsonNode.Parse(File.ReadAllText(resultsPath))!.AsObject();
        var markdown = Markdown(results);
        File.WriteAllText(Path.Combine(Path.GetDirectoryName(Path.GetFullPath(resultsPath))!, "results.md"), markdown);
        Console.WriteLine(markdown);
        return 0;
    }

    public static string Markdown(JsonObject r)
    {
        var s = new StringBuilder();
        s.AppendLine($"# {r["scenario"]} — {r["label"]}");
        s.AppendLine();
        s.AppendLine($"- Target: `{r["target"]?["path"]}` (SHA-256 {r["target"]?["sha256"]})");
        s.AppendLine($"- Repository: `{r["repo"]}`");
        s.AppendLine($"- Runs: {r["runs"]} (disturbed by other load: {r["disturbedRuns"]}; other-process CPU median {Num(r["otherLoadPercent"]?["median"])}%, max {Num(r["otherLoadPercent"]?["max"])}% of all logical CPUs)");
        s.AppendLine($"- p95: {r["p95Method"]}");
        s.AppendLine("- min is the best-of-n run: the closest estimate of unloaded behaviour." + (r["disturbedRuns"]?.GetValue<int>() > 0 ? " p95 and max are load-affected (disturbed runs present); verdicts use p95." : ""));
        s.AppendLine();
        s.AppendLine("| Milestone | n | best (min) | median | p95 | max | target | verdict |");
        s.AppendLine("| --- | ---: | ---: | ---: | ---: | ---: | --- | --- |");
        foreach (var m in r["milestones"]!.AsArray())
        {
            var target = m!["targetMs"] is { } t ? $"≤ {Num(t)}" : "";
            s.AppendLine($"| {m["name"]} | {m["n"]} | {Num(m["min"])} | {Num(m["median"])} | {Num(m["p95"])} | {Num(m["max"])} | {target} | {m["verdict"]} |");
        }
        s.AppendLine();
        var stalls = r["stalls"]!;
        s.AppendLine($"UI stalls (> 50 ms): {stalls["total"]} in total; worst {Num(stalls["worstMs"])} ms ({stalls["worstPhase"]}); " +
                     $"startup worst {Num(stalls["startupWorstMs"])} ms; after startup worst {Num(stalls["interactionWorstMs"])} ms over {stalls["interactionCount"]} stalls; " +
                     $"per-run worst median {Num(stalls["perRunWorst"]?["median"])} ms.");
        s.AppendLine();
        if (r["memory"] is JsonObject memory && memory.Count > 0)
        {
            s.AppendLine("| Memory (MB, median / max) | working set | private | managed |");
            s.AppendLine("| --- | ---: | ---: | ---: |");
            foreach (var (phase, m) in memory)
                s.AppendLine($"| {phase} | {Num(m!["workingSetMb"]?["median"])} / {Num(m["workingSetMb"]?["max"])} | {Num(m["privateMb"]?["median"])} / {Num(m["privateMb"]?["max"])} | {Num(m["managedMb"]?["median"])} / {Num(m["managedMb"]?["max"])} |");
            s.AppendLine();
        }
        if (r["attributes"] is JsonObject attributes && attributes.Count > 0)
        {
            s.AppendLine("Recorded outcomes: " + string.Join("; ", attributes.Select(a =>
                $"{a.Key}: " + string.Join(", ", a.Value!.AsObject().Select(c => $"{c.Key} ×{c.Value}")))));
            s.AppendLine();
        }
        var missed = r["milestones"]!.AsArray().Where(m => m!["verdict"]?.GetValue<string>() == "missed").ToList();
        if (missed.Count > 0 && r["profile"] is JsonObject profile)
        {
            s.AppendLine("Where the time went for missed targets (medians across samples; UI busy = exclusive dispatcher time by category; Git = wall time of the app's Git child processes overlapping the interval):");
            s.AppendLine();
            s.AppendLine("| Milestone | median | UI render | UI continuations | UI input handler | UI other | frames | Git wall (procs) | worst stall | Git commands | longest UI operations |");
            s.AppendLine("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- | --- |");
            foreach (var m in missed)
            {
                if (profile[m!["name"]!.GetValue<string>()] is not JsonObject p)
                    continue;
                var busy = p["uiBusyMedianMs"]!;
                s.AppendLine($"| {m["name"]} | {Num(p["medianMs"])} | {Num(busy["render"])} | {Num(busy["continuations"])} | {Num(Sum(busy["input"], busy["inputHandler"]))} | {Num(Sum(busy["other"], busy["timers"]))} | {Num(p["framesMedian"])} | {Num(p["gitWallMedianMs"])} ({Num(p["gitProcessesMedian"])}) | {Num(p["maxStallMedianMs"])} | {string.Join(", ", p["gitCommands"]!.AsArray().Select(x => x!.GetValue<string>()))} | {string.Join("; ", p["longestOps"]!.AsArray().Select(x => x!.GetValue<string>()))} |");
            }
            s.AppendLine();
        }
        s.AppendLine("| Run | outcome | wall s | other CPU % | stalls | worst stall | Git procs | errors / timeouts |");
        s.AppendLine("| ---: | --- | ---: | ---: | ---: | ---: | ---: | --- |");
        foreach (var run in r["runsDetail"]!.AsArray())
        {
            var problems = run!["errors"]!.AsArray().Concat(run["timeouts"]!.AsArray()).Select(x => x!.GetValue<string>()).ToList();
            s.AppendLine($"| {run["run"]} | {run["outcome"]}{(run["disturbed"]?.GetValue<bool>() == true ? " (disturbed)" : "")} | {Num(run["wallSeconds"])} | {Num(run["otherLoadPercent"])} | {run["stallCount"]} | {Num(run["worstStallMs"])} | {run["gitProcesses"]} | {Escape(string.Join("; ", problems))} |");
        }
        return s.ToString();
    }

    private static double? Sum(JsonNode? a, JsonNode? b) => (a?.GetValue<double>() ?? 0) + (b?.GetValue<double>() ?? 0);

    internal static string Num(JsonNode? node) => node == null ? "–" : Num(node.GetValue<double>());

    internal static string Num(double? value) => value == null ? "–"
        : Math.Abs(value.Value) >= 100 ? value.Value.ToString("N0", CultureInfo.InvariantCulture)
        : value.Value.ToString("0.#", CultureInfo.InvariantCulture);

    private static string Escape(string text) => text.Replace("|", "\\|").Replace("\n", " ");
}

internal static class Compare
{
    public static int Execute(string a, string b, string? output)
    {
        var left = JsonNode.Parse(File.ReadAllText(a))!.AsObject();
        var right = JsonNode.Parse(File.ReadAllText(b))!.AsObject();
        var s = new StringBuilder();
        s.AppendLine($"# Compare: {left["label"]} → {right["label"]} ({left["scenario"]})");
        s.AppendLine();
        s.AppendLine($"A: `{left["target"]?["path"]}` {left["target"]?["sha256"]}  ");
        s.AppendLine($"B: `{right["target"]?["path"]}` {right["target"]?["sha256"]}");
        s.AppendLine();
        s.AppendLine("| Milestone | A n | A median | A p95 | B n | B median | B p95 | Δ median | Δ p95 | target | A | B |");
        s.AppendLine("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- | --- | --- |");
        var leftMap = left["milestones"]!.AsArray().ToDictionary(m => m!["name"]!.GetValue<string>(), m => m!);
        var rightMap = right["milestones"]!.AsArray().ToDictionary(m => m!["name"]!.GetValue<string>(), m => m!);
        foreach (var name in leftMap.Keys.Concat(rightMap.Keys.Where(k => !leftMap.ContainsKey(k))))
        {
            leftMap.TryGetValue(name, out var l);
            rightMap.TryGetValue(name, out var r);
            double? D(string key) => l?[key] != null && r?[key] != null ? r[key]!.GetValue<double>() - l[key]!.GetValue<double>() : null;
            var target = (l ?? r)!["targetMs"] is { } t ? $"≤ {Report.Num(t)}" : "";
            s.AppendLine($"| {name} | {l?["n"]} | {Report.Num(l?["median"])} | {Report.Num(l?["p95"])} | {r?["n"]} | {Report.Num(r?["median"])} | {Report.Num(r?["p95"])} | {Signed(D("median"))} | {Signed(D("p95"))} | {target} | {l?["verdict"]} | {r?["verdict"]} |");
        }
        var text = s.ToString();
        if (output != null)
            File.WriteAllText(output, text);
        Console.WriteLine(text);
        return 0;
    }

    private static string Signed(double? value) => value == null ? "" : (value > 0 ? "+" : "") + Report.Num(value);
}
