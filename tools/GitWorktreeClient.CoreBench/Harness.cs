using System.Diagnostics;
using System.Globalization;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace GitWorktreeClient.CoreBench;

/// <summary>One way of performing an operation. <see cref="Run"/> returns a canonical text of the result.</summary>
internal sealed record Strategy(string Name, Func<CancellationToken, Task<string>> Run);

internal sealed record Operation(string Repository, string Name, string Detail, IReadOnlyList<Strategy> Strategies);

internal sealed class Sample
{
    public required double Ms { get; init; }
    public required double? Load { get; init; }
    public required int Iteration { get; init; }
}

internal sealed class Series(Operation operation, Strategy strategy)
{
    public Operation Operation { get; } = operation;
    public Strategy Strategy { get; } = strategy;
    public List<Sample> Samples { get; } = [];
    public double? FirstMs { get; set; }
    public string? Result { get; set; }
    public string? Error { get; set; }

    public static double NearestRank(IReadOnlyList<double> sorted, double percentile) =>
        sorted.Count == 0 ? double.NaN : sorted[Math.Clamp((int)Math.Ceiling(percentile * sorted.Count) - 1, 0, sorted.Count - 1)];
}

internal static class Harness
{
    /// <summary>
    /// Runs every operation <paramref name="iterations"/> times (plus one discarded warm-up). Within each
    /// iteration all strategies of an operation run back to back in a rotated order, so a load change on
    /// the machine affects every strategy of a round alike.
    /// </summary>
    public static async Task<List<Series>> RunAsync(IReadOnlyList<Operation> operations, int iterations, TextWriter log,
        CancellationToken token)
    {
        var all = new List<Series>();
        var byOperation = operations.Select(operation => operation.Strategies.Select(strategy =>
        {
            var series = new Series(operation, strategy);
            all.Add(series);
            return series;
        }).ToArray()).ToArray();

        for (var iteration = 0; iteration <= iterations; iteration++)
        {
            for (var index = 0; index < operations.Count; index++)
            {
                var row = byOperation[index];
                for (var turn = 0; turn < row.Length; turn++)
                {
                    var series = row[(turn + iteration) % row.Length];
                    if (series.Error != null)
                        continue;
                    var cpu = Cpu.Read();
                    var started = Stopwatch.GetTimestamp();
                    try
                    {
                        var result = await series.Strategy.Run(token).ConfigureAwait(false);
                        var ms = Stopwatch.GetElapsedTime(started).TotalMilliseconds;
                        var load = Cpu.BusyPercent(cpu, Cpu.Read());
                        if (iteration == 0)
                        {
                            series.FirstMs = ms;
                            series.Result = result;
                        }
                        else
                        {
                            series.Samples.Add(new Sample { Ms = ms, Load = load, Iteration = iteration });
                            if (series.Result != result)
                                series.Error = $"result changed in iteration {iteration}";
                        }
                    }
                    catch (Exception ex) when (ex is not OperationCanceledException || !token.IsCancellationRequested)
                    {
                        series.Error = $"{ex.GetType().Name}: {ex.Message}";
                    }
                }
            }
            log.WriteLine($"  iteration {iteration}/{iterations} done (load {Cpu.Snapshot():F0} %)");
        }
        return all;
    }

    public static string Markdown(IReadOnlyList<Series> all)
    {
        var text = new StringBuilder();
        text.AppendLine("| Repository | Operation | Detail | Strategy | n | Median ms | p95 ms | Best ms | First ms | Load % | Same result |");
        text.AppendLine("| --- | --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |");
        foreach (var group in all.GroupBy(series => series.Operation))
        {
            var reference = group.First().Result;
            foreach (var series in group)
            {
                var sorted = series.Samples.Select(sample => sample.Ms).Order().ToArray();
                var loads = series.Samples.Where(sample => sample.Load != null).Select(sample => sample.Load!.Value).ToArray();
                var same = series.Error != null ? "error: " + series.Error.Replace('|', '/') : series.Result == reference ? "yes" : "**NO**";
                text.AppendLine(string.Join(" | ",
                    "| " + group.Key.Repository, group.Key.Name, group.Key.Detail.Replace('|', '/'), series.Strategy.Name,
                    sorted.Length.ToString(CultureInfo.InvariantCulture),
                    Format(sorted.Length == 0 ? double.NaN : Median(sorted)),
                    Format(Series.NearestRank(sorted, 0.95)),
                    Format(sorted.Length == 0 ? double.NaN : sorted[0]),
                    Format(series.FirstMs ?? double.NaN),
                    loads.Length == 0 ? "–" : loads.Average().ToString("F0", CultureInfo.InvariantCulture),
                    same) + " |");
            }
        }
        return text.ToString();
    }

    public static JsonObject Json(IReadOnlyList<Series> all, JsonObject machine) => new()
    {
        ["machine"] = machine,
        ["p95"] = "nearest rank: sorted sample at rank ceil(0.95 n)",
        ["series"] = new JsonArray(all.Select(series => (JsonNode)new JsonObject
        {
            ["repository"] = series.Operation.Repository,
            ["operation"] = series.Operation.Name,
            ["detail"] = series.Operation.Detail,
            ["strategy"] = series.Strategy.Name,
            ["firstMs"] = series.FirstMs,
            ["error"] = series.Error,
            ["result"] = series.Result is { Length: > 300 } text ? text[..300] + "…" : series.Result,
            ["samples"] = new JsonArray(series.Samples.Select(sample => (JsonNode)new JsonArray(
                sample.Iteration, Math.Round(sample.Ms, 3), sample.Load)).ToArray())
        }).ToArray())
    };

    public static double Median(IReadOnlyList<double> sorted) => sorted.Count % 2 == 1
        ? sorted[sorted.Count / 2]
        : (sorted[sorted.Count / 2 - 1] + sorted[sorted.Count / 2]) / 2;

    private static string Format(double value) => double.IsNaN(value) ? "–"
        : value >= 100 ? value.ToString("F0", CultureInfo.InvariantCulture)
        : value.ToString("F1", CultureInfo.InvariantCulture);

    public static string WriteJson(JsonObject json) => json.ToJsonString(new JsonSerializerOptions { WriteIndented = true });
}

/// <summary>Whole-machine CPU busy share from the OS counters (Windows GetSystemTimes, Linux /proc/stat).</summary>
internal static class Cpu
{
    public readonly record struct Counters(long Idle, long Total);

    public static Counters? Read()
    {
        if (OperatingSystem.IsWindows())
            return GetSystemTimes(out var idle, out var kernel, out var user) ? new Counters(idle, kernel + user) : null;
        if (OperatingSystem.IsLinux())
        {
            try
            {
                var line = File.ReadLines("/proc/stat").First();
                var fields = line.Split(' ', StringSplitOptions.RemoveEmptyEntries).Skip(1)
                    .Select(value => long.Parse(value, CultureInfo.InvariantCulture)).ToArray();
                return new Counters(fields[3] + (fields.Length > 4 ? fields[4] : 0), fields.Sum());
            }
            catch (IOException) { return null; }
        }
        return null;
    }

    public static double? BusyPercent(Counters? before, Counters? after)
    {
        if (before is not { } a || after is not { } b || b.Total - a.Total <= 0)
            return null;
        return 100.0 * (b.Total - a.Total - (b.Idle - a.Idle)) / (b.Total - a.Total);
    }

    public static double Snapshot()
    {
        var before = Read();
        Thread.Sleep(250);
        return BusyPercent(before, Read()) ?? double.NaN;
    }

    [DllImport("kernel32.dll")]
    private static extern bool GetSystemTimes(out long idle, out long kernel, out long user);
}
