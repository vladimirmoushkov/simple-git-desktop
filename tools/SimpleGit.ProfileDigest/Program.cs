using System.Globalization;
using System.Text;
using System.Text.Json;
using Microsoft.Diagnostics.Tracing.Etlx;

// simplegit-profile-digest <run-dir>... [--action <name>] [--milestone ack|first|done|<mark>] [--top N]
//
// Each run directory holds trace.jsonl (trace contract v1) and profile.nettrace (EventPipe with
// Microsoft-DotNETCore-SampleProfiler). For every interval it classifies the UI thread's samples (≈1 ms each):
// startup (process start → window → usable) and, with --action, action → milestone.

var dirs = new List<string>();
string? actionName = null, milestone = "first";
var top = 12;
for (var i = 0; i < args.Length; i++)
{
    switch (args[i])
    {
        case "--action": actionName = args[++i]; break;
        case "--milestone": milestone = args[++i]; break;
        case "--top": top = int.Parse(args[++i], CultureInfo.InvariantCulture); break;
        default: dirs.Add(args[i]); break;
    }
}
if (dirs.Count == 0)
{
    Console.Error.WriteLine("usage: simplegit-profile-digest <run-dir>... [--action <name>] [--milestone first] [--top 12]");
    return 2;
}

var intervals = new Dictionary<string, List<Dictionary<string, double>>>();
var gcByLabel = new Dictionary<string, List<string>>();
var frames = new Dictionary<string, Dictionary<string, int>>();
var backgroundFrames = new Dictionary<string, Dictionary<string, int>>();
foreach (var dir in dirs)
{
    var nettrace = Path.Combine(dir, "profile.nettrace");
    var traceFile = Path.Combine(dir, "trace.jsonl");
    if (!File.Exists(nettrace) || !File.Exists(traceFile))
    {
        Console.Error.WriteLine($"skip {dir}: needs profile.nettrace and trace.jsonl");
        continue;
    }
    var windows = Windows(traceFile, actionName, milestone);
    var (samples, background) = ThreadSamples(nettrace);
    var gcs = GcPauses(nettrace);
    Console.Error.WriteLine($"{dir}: {samples.Count} UI-thread samples, {windows.Count} intervals");
    foreach (var (label, start, end) in windows)
    {
        var pauses = gcs.Where(g => g.Start < end && g.End > start).ToList();
        if (!gcByLabel.TryGetValue(label, out var gcList))
            gcByLabel[label] = gcList = [];
        gcList.Add($"{Path.GetFileName(dir)}: {pauses.Count} GC pause(s), {pauses.Sum(g => g.End - g.Start):0.0} ms" +
                   (pauses.Count == 0 ? "" : " — " + string.Join(", ", pauses.Select(g => $"gen{g.Gen} {g.Reason} {g.End - g.Start:0.0} ms"))));
        var inside = samples.Where(s => s.Utc >= start && s.Utc < end).ToList();
        var categories = new Dictionary<string, double> { ["(interval ms)"] = end - start, ["(samples)"] = inside.Count };
        foreach (var sample in inside)
        {
            var category = Classify(sample.Frames);
            categories[category] = categories.GetValueOrDefault(category) + 1;
        }
        if (!intervals.TryGetValue(label, out var list))
            intervals[label] = list = [];
        list.Add(categories);
        if (!frames.TryGetValue(label, out var counts))
            frames[label] = counts = new();
        foreach (var sample in inside)
            foreach (var name in sample.Frames.Where(Interesting).Distinct())
                counts[name] = counts.GetValueOrDefault(name) + 1;
        // Background threads: samples whose stack contains app code, keyed by the innermost app/LibGit2Sharp frame.
        if (!backgroundFrames.TryGetValue(label, out var bg))
            backgroundFrames[label] = bg = new();
        foreach (var sample in background.Where(s => s.Utc >= start && s.Utc < end))
        {
            var key = sample.Frames.FirstOrDefault(f => IsAppFrame(f) && !f.Contains("WpfProbe"))
                      ?? sample.Frames.FirstOrDefault(f => f.StartsWith("LibGit2Sharp.", StringComparison.Ordinal));
            if (key == null)
                continue;
            var native = sample.Frames.FirstOrDefault(f => f.StartsWith("LibGit2Sharp.", StringComparison.Ordinal));
            var label2 = Shorten(key) + (native != null && !key.StartsWith("LibGit2Sharp", StringComparison.Ordinal) ? " → " + Shorten(native) : "");
            bg[label2] = bg.GetValueOrDefault(label2) + 1;
        }
    }
}

var output = new StringBuilder();
foreach (var (label, list) in intervals)
{
    output.AppendLine($"### {label} ({list.Count} intervals; UI-thread samples, ~1 ms each; medians)");
    output.AppendLine();
    output.AppendLine("| Category | median samples | share |");
    output.AppendLine("| --- | ---: | ---: |");
    var totalMedian = Median(list.Select(c => c["(samples)"]));
    output.AppendLine($"| interval length (ms) | {Median(list.Select(c => c["(interval ms)"])):0} | |");
    foreach (var key in list.SelectMany(c => c.Keys).Where(k => !k.StartsWith('(')).Distinct()
                 .OrderByDescending(k => list.Sum(c => c.GetValueOrDefault(k))))
    {
        var median = Median(list.Select(c => c.GetValueOrDefault(key)));
        var share = list.Sum(c => c.GetValueOrDefault(key)) / Math.Max(1, list.Sum(c => c["(samples)"]));
        output.AppendLine($"| {key} | {median:0} | {share:P0} |");
    }
    output.AppendLine();
    output.AppendLine($"Top inclusive frames (samples summed over {list.Count} intervals):");
    output.AppendLine();
    var total = list.Sum(c => c["(samples)"]);
    foreach (var (name, count) in frames[label].Where(f => f.Value < total * 0.97).OrderByDescending(f => f.Value).Take(top))
        output.AppendLine($"- {count} ({count / Math.Max(1, total):P0}) {name}");
    output.AppendLine();
    if (gcByLabel.TryGetValue(label, out var gcLines))
    {
        output.AppendLine("Garbage collections overlapping the interval (suspension to restart):");
        output.AppendLine();
        foreach (var line in gcLines)
            output.AppendLine($"- {line}");
        output.AppendLine();
    }
    if (backgroundFrames.TryGetValue(label, out var bgCounts) && bgCounts.Count > 0)
    {
        output.AppendLine($"Background threads running app or LibGit2Sharp code (samples summed over {list.Count} intervals; innermost app frame → innermost LibGit2Sharp frame):");
        output.AppendLine();
        foreach (var (name, count) in bgCounts.OrderByDescending(f => f.Value).Take(top))
            output.AppendLine($"- {count} {name}");
        output.AppendLine();
    }
}
Console.WriteLine(output);
return 0;

static List<(string Label, double Start, double End)> Windows(string traceFile, string? action, string? milestone)
{
    var events = File.ReadLines(traceFile).Where(l => l.Length > 0).Select(l => JsonDocument.Parse(l).RootElement).ToList();
    double? Utc(string ev) => events.FirstOrDefault(e => e.GetProperty("ev").GetString() == ev) is { ValueKind: JsonValueKind.Object } e ? e.GetProperty("utc").GetDouble() : null;
    var result = new List<(string, double, double)>();
    // WPF probe: "hook" carries the process start; the Avalonia frontend writes it on "start".
    var hook = events.FirstOrDefault(e => e.GetProperty("ev").GetString() is "hook" or "start" && e.TryGetProperty("processStartUtc", out _));
    var processStart = hook.ValueKind == JsonValueKind.Object ? hook.GetProperty("processStartUtc").GetDouble() : (double?)null;
    if (processStart is { } ps && Utc("window") is { } window)
    {
        result.Add(("startup: process start → window", ps, window));
        if (Utc("usable") is { } usable)
            result.Add(("startup: window → usable", window, usable));
    }
    if (action != null)
    {
        foreach (var a in events.Where(e => e.GetProperty("ev").GetString() == "action" && e.GetProperty("name").GetString() == action))
        {
            var id = a.GetProperty("id").GetRawText();
            var end = events.FirstOrDefault(e => e.TryGetProperty("id", out var x) && x.GetRawText() == id &&
                (e.GetProperty("ev").GetString() == milestone ||
                 e.GetProperty("ev").GetString() == "mark" && e.TryGetProperty("mark", out var m) && m.GetString() == milestone));
            if (end.ValueKind == JsonValueKind.Object)
                result.Add(($"{action} → {milestone}", a.GetProperty("utc").GetDouble(), end.GetProperty("utc").GetDouble()));
        }
    }
    return result;
}

/// <summary>GC pauses from the runtime provider: SuspendEEStart → RestartEEStop, with the GC's generation and reason.</summary>
static List<(double Start, double End, int Gen, string Reason)> GcPauses(string nettrace)
{
    var result = new List<(double, double, int, string)>();
    var etlx = TraceLog.CreateFromEventPipeDataFile(nettrace);
    using var log = new TraceLog(etlx);
    double? suspended = null;
    var gen = -1;
    var reason = "";
    foreach (var e in log.Events)
    {
        if (!e.ProviderName.Contains("DotNETRuntime", StringComparison.Ordinal))
            continue;
        var utc = (e.TimeStamp.ToUniversalTime() - DateTime.UnixEpoch).TotalMilliseconds;
        switch (e.EventName)
        {
            case "GC/SuspendEEStart":
                suspended ??= utc;
                break;
            case "GC/Start":
                gen = e.PayloadByName("Depth") is { } depth ? Convert.ToInt32(depth, CultureInfo.InvariantCulture) : -1;
                reason = e.PayloadByName("Reason")?.ToString() ?? "";
                break;
            case "GC/RestartEEStop":
                // Suspensions without a GC (the sample profiler's own, about every millisecond) are not GC pauses.
                if (suspended is { } start && gen >= 0)
                    result.Add((start, utc, gen, reason));
                suspended = null;
                gen = -1;
                reason = "";
                break;
        }
    }
    return result;
}

static (List<(double Utc, List<string> Frames)> Ui, List<(double Utc, List<string> Frames)> Background) ThreadSamples(string nettrace)
{
    var etlx = TraceLog.CreateFromEventPipeDataFile(nettrace);
    using var log = new TraceLog(etlx);
    var byThread = new Dictionary<int, List<(double, List<string>)>>();
    foreach (var e in log.Events)
    {
        if (!e.ProviderName.Contains("SampleProfiler", StringComparison.Ordinal))
            continue;
        var stack = e.CallStack();
        var names = new List<string>();
        for (var frame = stack; frame != null; frame = frame.Caller)
            names.Add(frame.CodeAddress.FullMethodName is { Length: > 0 } n ? n : "?" + frame.CodeAddress.ModuleName);
        var utc = (e.TimeStamp.ToUniversalTime() - DateTime.UnixEpoch).TotalMilliseconds;
        if (!byThread.TryGetValue(e.ThreadID, out var list))
            byThread[e.ThreadID] = list = [];
        list.Add((utc, names));
    }
    // The UI thread is the one running the dispatcher loop.
    var ui = byThread.OrderByDescending(t => t.Value.Count(s => s.Item2.Any(f => f.Contains("Dispatcher.PushFrameImpl", StringComparison.Ordinal) ||
                                                                                 f.Contains("Application.Run", StringComparison.Ordinal) ||
                                                                                 f.Contains("Avalonia.Threading.Dispatcher.MainLoop", StringComparison.Ordinal) ||
                                                                                 f.Contains("StartWithClassicDesktopLifetime", StringComparison.Ordinal))))
        .FirstOrDefault();
    var others = byThread.Where(t => t.Key != ui.Key).SelectMany(t => t.Value).ToList();
    return (ui.Value ?? [], others);
}

static string Classify(List<string> frames)
{
    bool Has(string text) => frames.Any(f => f.Contains(text, StringComparison.Ordinal));
    // Avalonia (frames are leaf-first; the checks go from the most specific to the least).
    if (Has("Avalonia."))
    {
        if (Has("GC.") && Has("Collect") || Has("WaitForGCCompletion"))
            return "Avalonia: garbage collection wait";
        if (Has("Avalonia.Media.MediaContext.Render") || Has("MediaContext.RenderCore") || Has("MediaContext.ImmediateRenderRequested"))
        {
            if (Has("Layout.LayoutManager.ExecuteLayoutPass") || Has("LayoutManager.ExecuteInitialLayoutPass"))
                return Has("ApplyTemplate") ? "Avalonia render pass: layout (template application)" : "Avalonia render pass: layout (measure/arrange)";
            if (Has("CompositingRenderer.UpdateCore") || Has("CompositingRenderer.Update"))
                return Has("SimpleGit.Desktop.Controls.DiffView.Render") ? "Avalonia render pass: DiffView.Render" : "Avalonia render pass: control rendering";
            if (Has("Compositor.Commit"))
                return "Avalonia render pass: commit";
            return "Avalonia render pass: other";
        }
        if (Has("LayoutManager.ExecuteInitialLayoutPass") || Has("LayoutManager.ExecuteLayoutPass"))
            return "Avalonia layout outside a render pass";
        if (Has("AppBuilder.SetupWithLifetime") || Has("AppBuilder.Setup") || Has("Win32Platform.Initialize") || Has("AppBuilder.StartWithClassicDesktopLifetime") && !Has("OnFrameworkInitializationCompleted") && !Has("ClassicDesktopStyleApplicationLifetime.Start"))
        {
            if (Has("App.Initialize") || Has("AvaloniaXamlLoader"))
                return "Avalonia setup: App.axaml (styles and resources)";
            if (Has("FontManager") || Has("Typeface") || Has("Fonts"))
                return "Avalonia setup: fonts";
            if (Has("Angle") || Has("Egl") || Has("D3D") || Has("Direct3D"))
                return "Avalonia setup: graphics (ANGLE/D3D)";
            return "Avalonia setup: platform";
        }
        if (Has("MainWindow..ctor"))
            return Has("InitializeComponent") || Has("!XamlIl") || Has("XamlIlPopulate") ? "main window construction: XAML" : "main window construction: code";
        if (Has("Window.Show") || Has("WindowImpl..ctor") || Has("WindowBase.Show"))
            return "window creation and show";
        if (Has("Avalonia.Threading.Dispatcher.MainLoop") && frames.Count > 0 && (frames[0].StartsWith('?') || frames[0].Contains("GetMessage") || frames[0].Contains("MsgWait")))
            return "idle: waiting for messages";
    }
    if (Has("RenderMessageHandler"))
    {
        if (Has("ContextLayoutManager.UpdateLayout"))
            return "WPF render pass: layout (measure/arrange)";
        return "WPF render pass: render/commit";
    }
    if (Has("ContextLayoutManager.UpdateLayout"))
        return "WPF layout outside a render pass";
    if (Has("InitializeComponent") || Has("Baml") || Has("XamlReader"))
        return "XAML/BAML load";
    if (Has("Window.Show") || Has("Window.ShowHelper") || Has("Window.CreateSourceWindow"))
        return "window creation and show";
    // Outermost app frame below App.Main (frames are leaf-first).
    var app = frames.LastOrDefault(f => IsAppFrame(f) && !f.StartsWith("SimpleGit.WpfProbe", StringComparison.Ordinal) &&
                                        !f.StartsWith("GitWorktreeClient.App.App.Main", StringComparison.Ordinal));
    if (frames.Any(f => f.StartsWith("SimpleGit.WpfProbe", StringComparison.Ordinal)) && app == null)
        return "benchmark probe";
    if (app != null)
        return "app code: " + Shorten(app);
    if (Has("Dispatcher.GetMessage") || Has("Dispatcher.PushFrameImpl") && frames.Count > 0 && frames[0].StartsWith('?'))
        return "idle: waiting for messages";
    if (Has("HwndWrapper.WndProc") || Has("HwndSource"))
        return "window messages";
    if (!Has("Application.Run") && !Has("Main"))
        return "runtime start before Main";
    return "other: " + Shorten(frames.LastOrDefault(f => !f.StartsWith('?') && !f.Contains("Main")) ?? frames[0]);
}

// App code: Simple Git Desktop's namespaces (SimpleGit.*), or R32's when the profile is of the real WPF build, which keeps the old ones.
static bool IsAppFrame(string frame)
{
    const string R32Namespace = "GitWorktreeClient.";
    return frame.StartsWith("SimpleGit.", StringComparison.Ordinal) || frame.StartsWith(R32Namespace, StringComparison.Ordinal);
}

static bool Interesting(string frame) =>
    !frame.StartsWith('?') && !frame.Contains("ExecutionContext") && !frame.Contains("ExceptionWrapper") &&
    !frame.Contains("DispatcherOperation.Invoke") && !frame.Contains("Dispatcher.WrappedInvoke") &&
    !frame.Contains("Dispatcher.LegacyInvokeImpl") && !frame.Contains("HwndSubclass") && !frame.Contains("ThreadPool");

static string Shorten(string method)
{
    var paren = method.IndexOf('(');
    return paren > 0 ? method[..paren] : method;
}

static double Median(IEnumerable<double> values)
{
    var sorted = values.OrderBy(v => v).ToList();
    if (sorted.Count == 0)
        return 0;
    return sorted.Count % 2 == 1 ? sorted[sorted.Count / 2] : (sorted[sorted.Count / 2 - 1] + sorted[sorted.Count / 2]) / 2;
}
