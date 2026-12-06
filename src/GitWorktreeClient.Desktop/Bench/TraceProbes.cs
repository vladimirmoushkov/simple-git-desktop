using System.Diagnostics;
using Avalonia.Controls;
using Avalonia.Rendering.Composition;
using Avalonia.Threading;
using GitWorktreeClient.Workspace.Diagnostics;

namespace GitWorktreeClient.Desktop.Bench;

/// <summary>
/// "Presented frame" probe. After a UI change, <see cref="NextPresentedAsync"/> asks the compositor for the
/// next composition batch (<c>Compositor.RequestCompositionBatchCommitAsync</c>) and completes when that batch's
/// <c>Rendered</c> task completes, i.e. after the render thread drew the frame containing the change and
/// presented it. The timestamp is taken in the continuation on the render thread.
/// </summary>
internal readonly record struct Presented(double Utc, bool TimedOut, double ProcessedUtc);

internal static class FrameProbe
{
    public static Task<Presented> NextPresentedAsync(TopLevel top, int timeoutMs = 5000, string? label = null)
    {
        var completion = new TaskCompletionSource<Presented>(TaskCreationOptions.RunContinuationsAsynchronously);
        var compositor = ElementComposition.GetElementVisual(top)?.Compositor;
        if (compositor == null)
        {
            completion.SetResult(new Presented(PerfTrace.UtcNow(), true, 0));
            return completion.Task;
        }
        return FromBatch(compositor.RequestCompositionBatchCommitAsync(), timeoutMs, label);
    }

    /// <summary>Completes when <paramref name="batch"/> (requested earlier, for example inside a render pass) was presented.</summary>
    public static Task<Presented> FromBatch(Avalonia.Rendering.Composition.Transport.CompositionBatch batch, int timeoutMs = 5000, string? label = null)
    {
        var completion = new TaskCompletionSource<Presented>(TaskCreationOptions.RunContinuationsAsynchronously);
        var requested = PerfTrace.UtcNow();
        if (label != null)
        {
            batch.Processed.ContinueWith(_ => PerfTrace.Write("frame-trace", w => { w.WriteString("label", label); w.WriteString("stage", "processed"); w.WriteNumber("requested", Math.Round(requested, 3)); }), TaskContinuationOptions.ExecuteSynchronously);
            batch.Rendered.ContinueWith(_ => PerfTrace.Write("frame-trace", w => { w.WriteString("label", label); w.WriteString("stage", "rendered"); w.WriteNumber("requested", Math.Round(requested, 3)); }), TaskContinuationOptions.ExecuteSynchronously);
        }
        // Processed: the render thread picked up the batch the UI thread committed (the nearest point to the
        // R32 probe's "committed by the UI thread"). Rendered: the frame was drawn and presented.
        var processed = 0.0;
        batch.Processed.ContinueWith(_ => processed = PerfTrace.UtcNow(), TaskContinuationOptions.ExecuteSynchronously);
        batch.Rendered.ContinueWith(_ => completion.TrySetResult(new Presented(PerfTrace.UtcNow(), false, processed)),
            TaskContinuationOptions.ExecuteSynchronously);
        _ = Task.Delay(timeoutMs).ContinueWith(_ => completion.TrySetResult(new Presented(PerfTrace.UtcNow(), true, processed)));
        return completion.Task;
    }
}

/// <summary>
/// Background heartbeat: posts a no-op to the UI thread at input priority and reports any wait over 50 ms
/// as a <c>stall</c> event (<c>ms</c>, and <c>at</c> = Unix ms when the post was made).
/// </summary>
internal sealed class StallMonitor
{
    private static StallMonitor? _current;
    private volatile bool _running = true;
    private readonly Thread _thread;

    private StallMonitor()
    {
        _thread = new Thread(Run) { IsBackground = true, Name = "Stall monitor" };
        _thread.Start();
    }

    public static int StallCount;
    public static double WorstStallMs;

    public static void Start() => _current ??= new StallMonitor();

    public static void Stop()
    {
        if (_current != null)
            _current._running = false;
    }

    private void Run()
    {
        using var executed = new ManualResetEventSlim(false);
        while (_running)
        {
            executed.Reset();
            var at = PerfTrace.UtcNow();
            var posted = Stopwatch.GetTimestamp();
            Dispatcher.UIThread.Post(() => executed.Set(), DispatcherPriority.Input);
            executed.Wait();
            var waited = Stopwatch.GetElapsedTime(posted).TotalMilliseconds;
            if (waited > 50)
            {
                Interlocked.Increment(ref StallCount);
                if (waited > WorstStallMs)
                    WorstStallMs = waited;
                PerfTrace.Write("stall", w =>
                {
                    w.WriteNumber("ms", Math.Round(waited, 1));
                    w.WriteNumber("at", Math.Round(at, 3));
                    w.WriteNumber("gcPauseTotalMs", Math.Round(GC.GetTotalPauseDuration().TotalMilliseconds, 1));
                    w.WriteNumber("gen2", GC.CollectionCount(2));
                });
            }
            Thread.Sleep(10);
        }
    }
}

/// <summary>Frame interval statistics from consecutive <c>RequestAnimationFrame</c> callbacks while sampling.</summary>
internal sealed class FrameSampler(TopLevel top)
{
    private readonly List<double> _intervals = [];
    private long _last;
    private bool _running;

    public void Start()
    {
        _intervals.Clear();
        _last = 0;
        _running = true;
        top.RequestAnimationFrame(Tick);
    }

    private void Tick(TimeSpan _)
    {
        if (!_running)
            return;
        var now = Stopwatch.GetTimestamp();
        if (_last != 0)
            _intervals.Add(Stopwatch.GetElapsedTime(_last, now).TotalMilliseconds);
        _last = now;
        top.RequestAnimationFrame(Tick);
    }

    public (int Count, double Median, double P95, double Max) Stop()
    {
        _running = false;
        if (_intervals.Count == 0)
            return (0, 0, 0, 0);
        var sorted = _intervals.OrderBy(value => value).ToArray();
        return (sorted.Length, Percentile(sorted, 50), Percentile(sorted, 95), sorted[^1]);
    }

    /// <summary>Nearest-rank percentile.</summary>
    public static double Percentile(double[] sorted, double percent)
    {
        var rank = (int)Math.Ceiling(percent / 100 * sorted.Length);
        return sorted[Math.Clamp(rank - 1, 0, sorted.Length - 1)];
    }
}

/// <summary>Always-on probes when tracing: first window frame, usable, stalls, memory.</summary>
internal static class TraceProbes
{
    public static void Attach(MainWindow window)
    {
        StallMonitor.Start();
        var shown = false;
        window.Opened += async (_, _) =>
        {
            if (shown)
                return;
            shown = true;
            var opened = PerfTrace.UtcNow();
            PerfTrace.Phase("window-opened");
            window.RequestAnimationFrame(_ => PerfTrace.Phase("first-animation-frame"));
            var (utc, timedOut, _) = await FrameProbe.NextPresentedAsync(window);
            PerfTrace.Write("window", w =>
            {
                w.WriteNumber("openedUtc", Math.Round(opened, 3));
                w.WriteBoolean("presentTimedOut", timedOut);
                w.WriteNumber("scaling", window.RenderScaling);
            }, utc);
        };
        window.Controller.Opened += async () =>
        {
            // Contract: the workspace frame is rendered and an input-priority callback queued after it has run.
            var (presented, timedOut, _) = await FrameProbe.NextPresentedAsync(window);
            var accepted = await Dispatcher.UIThread.InvokeAsync(PerfTrace.UtcNow, DispatcherPriority.Input);
            PerfTrace.Write("usable", w =>
            {
                w.WriteNumber("presentedUtc", Math.Round(presented, 3));
                w.WriteBoolean("presentTimedOut", timedOut);
            }, accepted);
            PerfTrace.Memory("usable");
        };
    }
}
