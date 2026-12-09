using System.Diagnostics;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.ApplicationLifetimes;
using Avalonia.Threading;
using SimpleGit.Desktop.Views;
using SimpleGit.Workspace.Comparison;
using SimpleGit.Workspace.Diagnostics;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Desktop.Bench;

/// <summary>
/// In-app bench driver (<c>SIMPLE_GIT_DESKTOP_BENCH=&lt;scenario&gt;</c>). It performs the scenario through real input
/// (<see cref="InputInjector"/>), records trace contract v1 milestones and exits.
/// Milestone times are presented frames (<see cref="FrameProbe"/>).
/// </summary>
internal sealed partial class BenchDriver
{
    private static readonly TimeSpan StepTimeout = TimeSpan.FromSeconds(60);
    private readonly MainWindow _window;
    private readonly string _scenario;
    private readonly IClassicDesktopStyleApplicationLifetime _lifetime;
    private InputInjector? _input;

    private BenchDriver(MainWindow window, string scenario, IClassicDesktopStyleApplicationLifetime lifetime)
    {
        _window = window;
        _scenario = Normalize(scenario);
        _lifetime = lifetime;
    }

    public static string Normalize(string scenario) => scenario switch
    {
        "cold-launch" => "cold-first-diff",
        "history" => "history-enter-return",
        "tabs" => "tab-switch",
        "select-file" => "file-select",
        // R32's large-diff is History-based (BenchDriver.History.cs); the prototype's Changes-based variant needs a file.
        "large-diff" => PerfTrace.Option("file") != null ? "large-diff-scroll" : "history-large-diff",
        "refresh" => "refresh-unchanged",
        // History feature: R32's History-based large-diff and search scenarios (BenchDriver.History.cs).
        "history-large-diff" => "history-large-diff",
        "search" => "history-search",
        _ => scenario
    };

    private Task<Presented>? _launchFirst;
    private Task<Presented>? _launchDone;
    private Task<bool>? _usable;

    public static void Start(MainWindow window, string scenario, IClassicDesktopStyleApplicationLifetime lifetime)
    {
        var driver = new BenchDriver(window, scenario, lifetime);
        // Subscribe before the checkout opens so no launch milestone can be missed.
        var pane = window.ChangesComparison;
        driver._launchFirst = driver.RowsPresented(h => pane.Diff.FirstRowsRendered += h, h => pane.Diff.FirstRowsRendered -= h);
        driver._launchDone = driver.RowsPresented(h => pane.Diff.CompleteRendered += h, h => pane.Diff.CompleteRendered -= h);
        driver._usable = Signal(h => window.Controller.Opened += h, h => window.Controller.Opened -= h);
        var started = false;
        window.Opened += (_, _) =>
        {
            if (started)
                return;
            started = true;
            Dispatcher.UIThread.Post(() => _ = driver.RunAsync(), DispatcherPriority.Background);
        };
    }

    private async Task RunAsync()
    {
        var exit = 0;
        try
        {
            // The cold launch injects no input, so it runs where no injection path exists (macOS: the release smoke test).
            _input = _scenario == "cold-first-diff" ? null : InputInjector.Create(_window);
            PerfTrace.Write("bench", w =>
            {
                w.WriteString("input", _input?.Kind ?? "none");
                w.WriteString("name", _scenario);
                w.WriteNumber("scaling", _window.RenderScaling);
            });
            var launch = await ColdFirstDiffAsync();
            // Frame cadence with nothing changing: shows whether this desktop throttles presentation.
            var idle = new FrameSampler(_window);
            idle.Start();
            await Settle(500);
            WriteFrames("idle-raf", idle.Stop(), null);
            switch (_scenario)
            {
                case "cold-first-diff":
                    break;
                case "history-enter-return":
                    await HistoryEnterReturnAsync();
                    break;
                case "tab-switch":
                    await TabSwitchAsync(launch);
                    break;
                case "file-select":
                    await FileSelectAsync();
                    break;
                case "large-diff-scroll":
                    await LargeDiffScrollAsync();
                    break;
                case "refresh-unchanged":
                    await RefreshUnchangedAsync();
                    break;
                case "history-large-diff":
                    await HistoryLargeDiffAsync();
                    break;
                case "history-search":
                    await HistorySearchAsync();
                    break;
                default:
                    throw new InvalidOperationException($"Unknown bench scenario '{_scenario}'.");
            }
        }
        catch (Exception ex)
        {
            exit = 1;
            PerfTrace.Write("error", w =>
            {
                w.WriteString("what", "scenario");
                w.WriteString("exception", ex.GetType().Name + ": " + ex.Message);
                w.WriteString("stack", ex.StackTrace ?? "");
            });
        }
        finally
        {
            await Settle(300);
            PerfTrace.Memory("end");
            PerfTrace.Write("end", w =>
            {
                w.WriteNumber("exit", exit);
                w.WriteNumber("stallCount", StallMonitor.StallCount);
                w.WriteNumber("stalls", StallMonitor.StallCount);
                w.WriteNumber("worstStallMs", Math.Round(StallMonitor.WorstStallMs, 1));
            });
            StallMonitor.Stop();
            _lifetime.Shutdown(exit);
        }
    }

    // ------------------------------------------------------------------ scenarios

    /// <summary>Launch → window → usable → first rows of the auto-selected Changes diff → its completion.</summary>
    private async Task<int> ColdFirstDiffAsync()
    {
        var id = PerfTrace.NextActionId();
        using var process = Process.GetCurrentProcess();
        PerfTrace.Action(id, "launch", (process.StartTime.ToUniversalTime() - DateTime.UnixEpoch).TotalMilliseconds);
        var first = _launchFirst!;
        var done = _launchDone!;
        await _usable!.WaitAsync(StepTimeout);
        if (_window.Controller.Changes.Count == 0)
        {
            PerfTrace.Write("note", w => w.WriteString("text", "checkout has no changes; no first diff"));
            return id;
        }
        EmitStartup("first", await first.WaitAsync(StepTimeout));
        EmitStartup("done", await done.WaitAsync(StepTimeout));
        await Settle(500);
        return id;
    }

    /// <summary>Enter History → first commit row, first file, first diff; return to Changes; re-enter History.</summary>
    private async Task HistoryEnterReturnAsync()
    {
        var history = _window.Controller.History;
        var pane = _window.HistoryComparison;

        // Enter History.
        var id = PerfTrace.NextActionId();
        var ack = TabPresented();
        var firstRow = Presented(h => history.CommitsApplied += h, h => history.CommitsApplied -= h);
        var firstFile = Presented(h => history.FilesApplied += h, h => history.FilesApplied -= h);
        var firstDiff = RowsPresented(h => pane.Diff.FirstRowsRendered += h, h => pane.Diff.FirstRowsRendered -= h);
        var done = RowsPresented(h => pane.Diff.CompleteRendered += h, h => pane.Diff.CompleteRendered -= h);
        Inject(id, "history.enter", () => _input!.Click(_window.HistoryTab));
        Emit("ack", id, await ack.WaitAsync(StepTimeout));
        Emit("first", id, await firstRow.WaitAsync(StepTimeout), "commit-row");
        Emit("mark", id, await firstFile.WaitAsync(StepTimeout), "file");
        Emit("mark", id, await firstDiff.WaitAsync(StepTimeout), "diff");
        Emit("done", id, await done.WaitAsync(StepTimeout), "diff-complete");
        await Settle(500);

        // Return to Changes: the completed comparison is retained, so its rows are in the tab's frame.
        await SwitchAndMeasureAsync("history.toChanges", _window.ChangesTab, _window.ChangesComparison);
        await Settle(500);

        // Re-enter History: completed page, file list and comparison are reused.
        await SwitchAndMeasureAsync("history.reenter", _window.HistoryTab, pane);
    }

    /// <summary>Tab click → ack (tab and pane switched, presented); first/done when the pane's diff is visible.</summary>
    private async Task SwitchAndMeasureAsync(string name, Control tab, ComparisonPane pane)
    {
        var id = PerfTrace.NextActionId();
        var ack = TabPresented();
        var firstRows = RowsPresented(h => pane.Diff.FirstRowsRendered += h, h => pane.Diff.FirstRowsRendered -= h);
        var complete = RowsPresented(h => pane.Diff.CompleteRendered += h, h => pane.Diff.CompleteRendered -= h);
        Inject(id, name, () => _input!.Click(tab));
        var acked = await ack.WaitAsync(StepTimeout);
        Emit("ack", id, acked);
        // A retained comparison is drawn in the same frame as the tab; otherwise wait for its first rows.
        var retained = pane.Diff.Document is { Before.Count: > 0 } document && document.IsComplete;
        var first = retained ? acked : await firstRows.WaitAsync(StepTimeout);
        Emit("first", id, first, retained ? "retained-diff" : "diff");
        if (!retained)
            first = await complete.WaitAsync(StepTimeout);
        else
            await WaitIdleAsync(pane);
        Emit("done", id, retained ? await FrameProbe.NextPresentedAsync(_window) : first);
    }

    private async Task TabSwitchAsync(int launch)
    {
        // Warm both views once, then alternate.
        await SwitchAndMeasureAsync("history.enter", _window.HistoryTab, _window.HistoryComparison);
        await Settle(400);
        for (var round = 0; round < 10; round++)
        {
            var toHistory = round % 2 == 1;
            await SwitchAndMeasureAsync(toHistory ? "tab.toHistory" : "tab.toChanges",
                toHistory ? _window.HistoryTab : _window.ChangesTab,
                toHistory ? _window.HistoryComparison : _window.ChangesComparison);
            await Settle(300);
        }
    }

    /// <summary>Click other files in Changes, then in a commit's file list; first = first diff rows presented.</summary>
    private async Task FileSelectAsync()
    {
        var changes = _window.Controller.Changes;
        var unstaged = changes.Unstaged.ToArray();
        for (var index = 1; index < Math.Min(unstaged.Length, 11); index++)
            await SelectFileAsync("changes.selectFile", _window.UnstagedList, unstaged[index], _window.ChangesComparison);
        if (unstaged.Length > 1)
            await SelectFileAsync("changes.selectFile", _window.UnstagedList, unstaged[0], _window.ChangesComparison);

        await SwitchAndMeasureAsync("history.enter", _window.HistoryTab, _window.HistoryComparison);
        await Settle(400);
        var files = _window.Controller.History.Files.ToArray();
        for (var index = 1; index < Math.Min(files.Length, 11); index++)
            await SelectFileAsync("history.selectFile", _window.CommitFiles, files[index], _window.HistoryComparison);
    }

    private async Task<double> SelectFileAsync(string name, ListBox list, FileItem item, ComparisonPane pane)
    {
        list.ScrollIntoView(item);
        await Settle(150);
        if (list.ContainerFromItem(item) is not Control row)
            throw new InvalidOperationException($"Row for {item.Path} is not realized.");
        var id = PerfTrace.NextActionId();
        var ack = Presented<object?>(h => list.SelectionChanged += (s, e) => h(null), _ => { });
        var firstRows = RowsPresented(h => pane.Diff.FirstRowsRendered += h, h => pane.Diff.FirstRowsRendered -= h);
        var complete = RowsPresented(h => pane.Diff.CompleteRendered += h, h => pane.Diff.CompleteRendered -= h);
        var start = Inject(id, name, () => _input!.Click(row, new Point(row.Bounds.Width / 3, row.Bounds.Height / 2)));
        Emit("ack", id, await ack.WaitAsync(StepTimeout));
        var first = await Task.WhenAny(firstRows, complete);
        Emit("first", id, await first.WaitAsync(StepTimeout), "diff");
        var finished = await complete.WaitAsync(StepTimeout);
        Emit("done", id, finished);
        await Settle(250);
        return finished.Utc - start;
    }

    /// <summary>Open the ~60,000-line patch, then wheel-scroll it, jump with the thumb, and scroll long lines sideways.</summary>
    private async Task LargeDiffScrollAsync()
    {
        var changes = _window.Controller.Changes;
        var largePath = PerfTrace.Option("file");
        var longPath = PerfTrace.Option("long_file") ?? PerfTrace.Option("longFile");
        var all = changes.Unstaged.Concat(changes.Staged).ToArray();
        var large = all.FirstOrDefault(item => item.Path == largePath) ?? throw new InvalidOperationException(
            $"SIMPLE_GIT_DESKTOP_BENCH_FILE '{largePath}' is not among the changed files.");
        var pane = _window.ChangesComparison;
        var diff = pane.Diff;

        PerfTrace.Memory("large-before");
        if (!ReferenceEquals(changes.Selected, large))
            await SelectFileAsync("largeDiff.select", _window.UnstagedList, large, pane);
        else
            PerfTrace.Write("note", w => w.WriteString("text", "large file was auto-selected at launch; select timing is the launch diff"));
        PerfTrace.Memory("large-loaded");
        PerfTrace.Write("document", w =>
        {
            var document = diff.Document!;
            w.WriteNumber("rows", document.Before.Count);
            w.WriteNumber("unifiedRows", document.Unified.Count);
            w.WriteNumber("additions", document.Additions);
            w.WriteNumber("removals", document.Removals);
            w.WriteNumber("buildMs", Math.Round(document.BuildMilliseconds, 1));
            w.WriteNumber("estimatedMb", Math.Round(document.EstimatedBytes / 1048576.0, 1));
        });

        // Wheel: 3 lines per notch, one notch per frame, 400 notches down.
        await ScrollPhaseAsync("wheel", diff, 400, () => _input!.Wheel(diff, -1, horizontal: false));

        // Thumb jumps: click the vertical track at 30 spread positions.
        var random = new Random(4242);
        var sampler = new FrameSampler(_window);
        sampler.Start();
        var jumps = new List<double>();
        for (var jump = 0; jump < 30; jump++)
        {
            // Alternate between the lower and upper half of the track so the click never lands on the thumb.
            var half = (diff.Bounds.Height - 40) / 2;
            var y = 12 + (jump % 2 == 0 ? half : 0) + random.NextDouble() * (half - 24);
            var id = PerfTrace.NextActionId();
            var moved = Presented(h => diff.ViewportChanged += h, h => diff.ViewportChanged -= h);
            var start = Inject(id, "largeDiff.thumbJump", () => _input!.Click(diff, diff.Bounds.Width - 6, y));
            var shown = await moved.WaitAsync(StepTimeout);
            Emit("ack", id, shown);
            Emit("done", id, shown);
            jumps.Add(shown.Utc - start);
            await Settle(60);
        }
        WriteFrames("thumb", sampler.Stop(), jumps);

        // Keyboard paging through the file.
        diff.Focus();
        await Settle(100);

        PerfTrace.Memory("large-after-scroll");

        // Very long lines: horizontal wheel across 10k+ character lines.
        if (longPath != null && all.FirstOrDefault(item => item.Path == longPath) is { } longFile)
        {
            await SelectFileAsync("longLines.select", _window.UnstagedList, longFile, pane);
            await ScrollPhaseAsync("long-vertical", diff, 60, () => _input!.Wheel(diff, -1, horizontal: false));
            diff.ScrollTo(0);
            await Settle(100);
            await ScrollPhaseAsync("long-horizontal", diff, 300, () => _input!.Wheel(diff, 1, horizontal: true));
        }
        PerfTrace.Memory("large-after");
    }

    private async Task ScrollPhaseAsync(string phase, Control target, int steps, Action step)
    {
        var sampler = new FrameSampler(_window);
        var stallsBefore = StallMonitor.StallCount;
        var worstBefore = StallMonitor.WorstStallMs;
        sampler.Start();
        var id = PerfTrace.NextActionId();
        PerfTrace.Action(id, $"scroll.{phase}");
        StallMonitor.Phase = $"scroll.{phase}";
        for (var count = 0; count < steps; count++)
        {
            step();
            await NextFrame();
        }
        var stats = sampler.Stop();
        Emit("done", id, await FrameProbe.NextPresentedAsync(_window));
        WriteFrames(phase, stats, null, StallMonitor.StallCount - stallsBefore);
    }

    private static void WriteFrames(string phase, (int Count, double Median, double P95, double Max) stats,
        IReadOnlyList<double>? latencies, int? stalls = null)
    {
        PerfTrace.Write("frame", w =>
        {
            w.WriteString("phase", phase);
            w.WriteNumber("count", stats.Count);
            w.WriteNumber("median", Math.Round(stats.Median, 2));
            w.WriteNumber("p95", Math.Round(stats.P95, 2));
            w.WriteNumber("max", Math.Round(stats.Max, 2));
            if (stalls is { } value)
                w.WriteNumber("stalls", value);
            if (latencies is { Count: > 0 })
            {
                var sorted = latencies.OrderBy(v => v).ToArray();
                w.WriteNumber("inputToPresentMedian", Math.Round(FrameSampler.Percentile(sorted, 50), 2));
                w.WriteNumber("inputToPresentP95", Math.Round(FrameSampler.Percentile(sorted, 95), 2));
                w.WriteNumber("inputToPresentMax", Math.Round(sorted[^1], 2));
            }
        });
    }

    // ------------------------------------------------------------------ helpers

    private static void Emit(string ev, int id, Presented frame, string? detail = null) =>
        PerfTrace.Write(ev, w =>
        {
            w.WriteNumber("id", id);
            if (detail != null)
                w.WriteString(ev == "mark" ? "mark" : "name", detail);
            if (frame.ProcessedUtc > 0)
                w.WriteNumber("processedUtc", Math.Round(frame.ProcessedUtc, 3));
            if (frame.CommittedUtc > 0)
                w.WriteNumber("committedUtc", Math.Round(frame.CommittedUtc, 3));
            if (frame.TimedOut)
                w.WriteBoolean("presentTimedOut", true);
        }, frame.Utc);

    private static void EmitStartup(string ev, Presented frame) =>
        PerfTrace.Write(ev, w =>
        {
            w.WriteString("id", "startup");
            w.WriteString("name", "startup");
            if (frame.ProcessedUtc > 0)
                w.WriteNumber("processedUtc", Math.Round(frame.ProcessedUtc, 3));
            if (frame.CommittedUtc > 0)
                w.WriteNumber("committedUtc", Math.Round(frame.CommittedUtc, 3));
        }, frame.Utc);

    private double Inject(int id, string name, Action inject)
    {
        var utc = PerfTrace.UtcNow();
        PerfTrace.Action(id, name, utc);
        StallMonitor.Phase = name;
        inject();
        return utc;
    }

    private static string? Label => Environment.GetEnvironmentVariable("SIMPLE_GIT_DESKTOP_FRAME_TRACE") == "1" ? "milestone" : null;

    private Task<Presented> TabPresented() =>
        Presented<object?>(h => _window.Tabs.SelectionChanged += (s, e) => h(null), _ => { });

    /// <summary>Completes with the presented-frame time after the event first fires.</summary>
    private Task<Presented> Presented<T>(Action<Action<T>> add, Action<Action<T>> remove)
    {
        var completion = new TaskCompletionSource<Presented>(TaskCreationOptions.RunContinuationsAsynchronously);
        var fired = 0;
        Action<T>? handler = null;
        handler = _ =>
        {
            if (Interlocked.Exchange(ref fired, 1) != 0)
                return;
            remove(handler!);
            // Requested inside the handler, so the batch is the one carrying this change.
            FrameProbe.NextPresentedAsync(_window, label: Label).ContinueWith(task => completion.TrySetResult(task.Result));
        };
        add(handler);
        return completion.Task;
    }

    /// <summary>
    /// Completes with the presented time of the frame that drew the rows: the diff view requested that composition
    /// batch inside its render pass and raises the event after the pass (it never raises events during rendering).
    /// </summary>
    private Task<Presented> RowsPresented(Action<Action<Controls.DiffView.RenderedRows>> add, Action<Action<Controls.DiffView.RenderedRows>> remove)
    {
        var completion = new TaskCompletionSource<Presented>(TaskCreationOptions.RunContinuationsAsynchronously);
        var fired = 0;
        Action<Controls.DiffView.RenderedRows>? handler = null;
        handler = signal =>
        {
            if (Interlocked.Exchange(ref fired, 1) != 0)
                return;
            remove(handler!);
            var probe = signal.Batch is { } batch ? FrameProbe.FromBatch(batch, label: Label) : FrameProbe.NextPresentedAsync(_window, label: Label);
            probe.ContinueWith(task => completion.TrySetResult(task.Result));
        };
        add(handler);
        return completion.Task;
    }

    private Task<Presented> Presented(Action<Action> add, Action<Action> remove)
    {
        var completion = new TaskCompletionSource<Presented>(TaskCreationOptions.RunContinuationsAsynchronously);
        var fired = 0;
        Action? handler = null;
        handler = () =>
        {
            if (Interlocked.Exchange(ref fired, 1) != 0)
                return;
            remove(handler!);
            FrameProbe.NextPresentedAsync(_window, label: Label).ContinueWith(task => completion.TrySetResult(task.Result));
        };
        add(handler);
        return completion.Task;
    }

    private static Task<bool> Signal(Action<Action> add, Action<Action> remove)
    {
        var completion = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        Action? handler = null;
        handler = () =>
        {
            remove(handler!);
            completion.TrySetResult(true);
        };
        add(handler);
        return completion.Task;
    }

    private Task NextFrame()
    {
        var completion = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        _window.RequestAnimationFrame(_ => completion.TrySetResult());
        return completion.Task;
    }

    private static Task Settle(int milliseconds) => Task.Delay(milliseconds);

    private static async Task WaitIdleAsync(ComparisonPane pane)
    {
        var deadline = Stopwatch.GetTimestamp();
        while (pane.Diff.Document is { Status: ComparisonStatus.Loading } && Stopwatch.GetElapsedTime(deadline) < StepTimeout)
            await Task.Delay(10);
    }
}
