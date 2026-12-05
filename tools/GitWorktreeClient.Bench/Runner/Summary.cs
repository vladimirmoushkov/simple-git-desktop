using System.Text;
using System.Text.Json.Nodes;
using System.Text.RegularExpressions;

namespace GitWorktreeClient.Bench.Runner;

/// <summary>`summary`: one Markdown digest over every results.json below a directory.</summary>
internal static class Summary
{
    public static int Execute(string root, string? include, string? output)
    {
        var extra = include == null ? null : new Regex(include);
        var files = Directory.GetFiles(Path.GetFullPath(root), "results.json", SearchOption.AllDirectories)
            .Where(f => !f.Contains(Path.DirectorySeparatorChar + "_tools" + Path.DirectorySeparatorChar) &&
                        !f.Contains(Path.DirectorySeparatorChar + "profiles" + Path.DirectorySeparatorChar))
            .OrderBy(f => f, StringComparer.Ordinal).ToList();
        var results = files.Select(f => JsonNode.Parse(File.ReadAllText(f))!.AsObject()).ToList();
        var s = new StringBuilder();

        s.AppendLine("| Set | Milestone | n | best (min) | median | p95 | max | target | verdict |");
        s.AppendLine("| --- | --- | ---: | ---: | ---: | ---: | ---: | --- | --- |");
        foreach (var r in results)
            foreach (var m in r["milestones"]!.AsArray())
            {
                var name = m!["name"]!.GetValue<string>();
                if (m["targetMs"] == null && extra?.IsMatch(name) != true)
                    continue;
                var target = m["targetMs"] is { } t ? $"≤ {Report.Num(t)}" : "";
                var affected = r["disturbedRuns"]?.GetValue<int>() > 0 && m["verdict"] != null ? " (p95 load-affected)" : "";
                s.AppendLine($"| {r["label"]} | {name} | {m["n"]} | {Report.Num(m["min"])} | {Report.Num(m["median"])} | {Report.Num(m["p95"])} | {Report.Num(m["max"])} | {target} | {m["verdict"]}{affected} |");
            }
        s.AppendLine();

        s.AppendLine("| Set | runs | disturbed | other CPU % (median) | stalls total | worst stall ms (phase) | worst after startup ms | per-run worst median ms | Git procs / run (median) |");
        s.AppendLine("| --- | ---: | ---: | ---: | ---: | --- | ---: | ---: | ---: |");
        foreach (var r in results)
        {
            var st = r["stalls"]!;
            s.AppendLine($"| {r["label"]} | {r["runs"]} | {r["disturbedRuns"]} | {Report.Num(r["otherLoadPercent"]?["median"])} | {st["total"]} | {Report.Num(st["worstMs"])} ({st["worstPhase"]}) | {Report.Num(st["interactionWorstMs"])} | {Report.Num(st["perRunWorst"]?["median"])} | {Report.Num(r["git"]?["perRunCount"]?["median"])} |");
        }
        s.AppendLine();

        s.AppendLine("| Set | phase | working set MB median / max | private MB median / max | managed MB median / max |");
        s.AppendLine("| --- | --- | ---: | ---: | ---: |");
        foreach (var r in results)
            if (r["memory"] is JsonObject memory)
                foreach (var (phase, m) in memory)
                    s.AppendLine($"| {r["label"]} | {phase} | {Report.Num(m!["workingSetMb"]?["median"])} / {Report.Num(m["workingSetMb"]?["max"])} | {Report.Num(m["privateMb"]?["median"])} / {Report.Num(m["privateMb"]?["max"])} | {Report.Num(m["managedMb"]?["median"])} / {Report.Num(m["managedMb"]?["max"])} |");
        s.AppendLine();

        var problems = results.SelectMany(r => r["runsDetail"]!.AsArray().SelectMany(run =>
            run!["errors"]!.AsArray().Concat(run["timeouts"]!.AsArray()).Select(x => $"{r["label"]} run {run["run"]}: {x}"))).ToList();
        if (problems.Count > 0)
        {
            s.AppendLine("Errors and timeouts:");
            s.AppendLine();
            foreach (var problem in problems)
                s.AppendLine("- " + problem.Replace("|", "\\|"));
            s.AppendLine();
        }
        var text = s.ToString();
        if (output != null)
            File.WriteAllText(output, text);
        Console.WriteLine(text);
        return 0;
    }
}
