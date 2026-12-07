using System.Diagnostics;
using System.Text;
using System.Text.Json;
using System.Threading.Channels;
using SimpleGit.Core;

namespace SimpleGit.Workspace.Diagnostics;

/// <summary>
/// Trace contract v1 writer. One JSON object per line with <c>utc</c> (Unix ms, precise system clock),
/// <c>ev</c> and <c>scenario</c>. Enabled only when <c>SIMPLE_GIT_DESKTOP_PERF_TRACE=&lt;file&gt;</c> is set; every entry point
/// returns immediately otherwise. Lines are queued and written by a background task.
/// </summary>
public static class PerfTrace
{
    private static readonly Channel<string>? Lines;
    private static readonly Task? Writer;
    private static int _nextAction;

    static PerfTrace()
    {
        // SIMPLE_GIT_DESKTOP_PERF_TRACE/SIMPLE_GIT_DESKTOP_BENCH, or the simplegit-bench runner's SIMPLE_GIT_DESKTOP_BENCH_TRACE/SIMPLE_GIT_DESKTOP_BENCH_SCENARIO.
        var path = Environment.GetEnvironmentVariable("SIMPLE_GIT_DESKTOP_PERF_TRACE") is { Length: > 0 } own ? own
            : Environment.GetEnvironmentVariable("SIMPLE_GIT_DESKTOP_BENCH_TRACE");
        if (string.IsNullOrWhiteSpace(path))
            return;
        Scenario = BenchScenario ?? "manual";
        Lines = Channel.CreateUnbounded<string>(new UnboundedChannelOptions { SingleReader = true });
        var fullPath = Path.GetFullPath(path);
        Directory.CreateDirectory(Path.GetDirectoryName(fullPath)!);
        Writer = Task.Run(async () =>
        {
            await using var stream = new FileStream(fullPath, FileMode.Append, FileAccess.Write, FileShare.ReadWrite);
            await using var output = new StreamWriter(stream, new UTF8Encoding(false));
            while (await Lines.Reader.WaitToReadAsync().ConfigureAwait(false))
            {
                while (Lines.Reader.TryRead(out var line))
                    await output.WriteLineAsync(line).ConfigureAwait(false);
                await output.FlushAsync().ConfigureAwait(false);
            }
        });
        GitProcessObserver.Completed = (args, ms, exit) =>
            Write("git", w =>
            {
                w.WriteString("args", string.Join(' ', args));
                w.WriteNumber("ms", Math.Round(ms, 2));
                w.WriteNumber("exit", exit);
            });
        Enabled = true;
    }

    public static bool Enabled { get; }

    /// <summary>The in-app bench scenario, from SIMPLE_GIT_DESKTOP_BENCH or SIMPLE_GIT_DESKTOP_BENCH_SCENARIO.</summary>
    public static string? BenchScenario =>
        Environment.GetEnvironmentVariable("SIMPLE_GIT_DESKTOP_BENCH") is { Length: > 0 } bench ? bench
        : Environment.GetEnvironmentVariable("SIMPLE_GIT_DESKTOP_BENCH_SCENARIO") is { Length: > 0 } runner ? runner : null;

    /// <summary>Scenario option: SIMPLE_GIT_DESKTOP_BENCH_OPTIONS (JSON object from simplegit-bench --set key=value), else SIMPLE_GIT_DESKTOP_BENCH_&lt;KEY&gt;.</summary>
    public static string? Option(string key)
    {
        if (Environment.GetEnvironmentVariable("SIMPLE_GIT_DESKTOP_BENCH_OPTIONS") is { Length: > 0 } json)
        {
            try
            {
                using var document = JsonDocument.Parse(json);
                if (document.RootElement.TryGetProperty(key, out var value) && value.ValueKind == JsonValueKind.String)
                    return value.GetString();
            }
            catch (JsonException) { }
        }
        return Environment.GetEnvironmentVariable("SIMPLE_GIT_DESKTOP_BENCH_" + key.ToUpperInvariant()) is { Length: > 0 } variable ? variable : null;
    }
    public static string Scenario { get; } = "manual";

    private static readonly DateTime Epoch = DateTime.UnixEpoch;

    /// <summary>Unix milliseconds from the precise system clock (GetSystemTimePreciseAsFileTime on Windows).</summary>
    public static double UtcNow() => (DateTime.UtcNow - Epoch).Ticks / (double)TimeSpan.TicksPerMillisecond;

    public static int NextActionId() => Interlocked.Increment(ref _nextAction);

    public static void Write(string ev, Action<Utf8JsonWriter>? fields = null, double? utc = null)
    {
        if (Lines == null)
            return;
        var buffer = new MemoryStream(160);
        using (var writer = new Utf8JsonWriter(buffer))
        {
            writer.WriteStartObject();
            writer.WriteNumber("utc", Math.Round(utc ?? UtcNow(), 3));
            writer.WriteString("ev", ev);
            writer.WriteString("scenario", Scenario);
            fields?.Invoke(writer);
            writer.WriteEndObject();
        }
        Lines.Writer.TryWrite(Encoding.UTF8.GetString(buffer.GetBuffer(), 0, (int)buffer.Length));
    }

    public static void Action(int id, string name, double? utc = null) =>
        Write("action", w => { w.WriteNumber("id", id); w.WriteString("name", name); }, utc);

    public static void Milestone(string ev, int id, double utc, string? detail = null) =>
        Write(ev, w =>
        {
            w.WriteNumber("id", id);
            if (detail != null)
                w.WriteString(ev == "mark" ? "mark" : "name", detail);
        }, utc);

    /// <summary>Startup milestones use the id "startup"; simplegit-bench measures them from its launch event.</summary>
    public static void StartupMilestone(string ev, double utc, string detail) =>
        Write(ev, w =>
        {
            w.WriteString("id", "startup");
            w.WriteString("name", detail);
        }, utc);

    public static void Memory(string at)
    {
        if (!Enabled)
            return;
        using var process = Process.GetCurrentProcess();
        process.Refresh();
        var working = process.WorkingSet64 / 1048576.0;
        var priv = process.PrivateMemorySize64 / 1048576.0;
        var managed = GC.GetTotalMemory(false) / 1048576.0;
        // GC-committed memory separates the managed heap's share of private bytes from native allocations
        // (graphics, Skia, HarfBuzz, libgit2) and the runtime.
        var gc = GC.GetGCMemoryInfo();
        Write("mem", w =>
        {
            w.WriteString("phase", at);
            w.WriteNumber("workingSetMb", Math.Round(working, 1));
            w.WriteNumber("privateMb", Math.Round(priv, 1));
            w.WriteNumber("managedMb", Math.Round(managed, 1));
            w.WriteNumber("gcCommittedMb", Math.Round(gc.TotalCommittedBytes / 1048576.0, 1));
        });
    }

    /// <summary>Startup and internal phase marks (only when tracing).</summary>
    public static void Phase(string name)
    {
        if (Lines != null)
            Write("phase", w => w.WriteString("name", name));
    }

    public static async Task FlushAsync()
    {
        if (Lines == null || Writer == null)
            return;
        Lines.Writer.TryComplete();
        await Writer.ConfigureAwait(false);
    }
}
