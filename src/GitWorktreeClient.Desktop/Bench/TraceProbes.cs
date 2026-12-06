using System.Diagnostics;
using System.Runtime.CompilerServices;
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
/// <param name="Utc">The frame was drawn and presented (render thread).</param>
/// <param name="ProcessedUtc">The render thread picked up the batch.</param>
/// <param name="CommittedUtc">
/// The UI thread committed the batch carrying the change (end of Avalonia's UI-thread render pass: layout, control
/// rendering and serialization to the render thread). This is the point R32's probe stops at (WPF's UI-thread commit),
/// so <c>committedUtc</c> milestones compare like for like with R32. 0 when unknown.
/// </param>
internal readonly record struct Presented(double Utc, bool TimedOut, double ProcessedUtc, double CommittedUtc = 0);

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
        CommitProbe.Hook(compositor);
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
        // Committed: the UI thread handed the batch to the render thread (R32's measuring point). Processed: the render
        // thread picked it up. Rendered: the frame was drawn and presented.
        var processed = 0.0;
        var committed = 0.0;
        CommitProbe.Track(batch, utc => committed = utc);
        batch.Processed.ContinueWith(_ => processed = PerfTrace.UtcNow(), TaskContinuationOptions.ExecuteSynchronously);
        batch.Rendered.ContinueWith(_ => completion.TrySetResult(new Presented(PerfTrace.UtcNow(), false, processed, Volatile.Read(ref committed))),
            TaskContinuationOptions.ExecuteSynchronously);
        _ = Task.Delay(timeoutMs).ContinueWith(_ => completion.TrySetResult(new Presented(PerfTrace.UtcNow(), true, processed, Volatile.Read(ref committed))));
        return completion.Task;
    }

    /// <summary>Completes on the UI thread when <paramref name="batch"/> was committed; the value is the commit time (0 if unknown).</summary>
    public static Task<double> CommittedAsync(Avalonia.Rendering.Composition.Transport.CompositionBatch batch)
    {
        var completion = new TaskCompletionSource<double>(TaskCreationOptions.RunContinuationsAsynchronously);
        CommitProbe.Track(batch, utc => completion.TrySetResult(utc));
        return completion.Task;
    }
}

/// <summary>
/// UI-thread commit times of composition batches, for tracing only. Avalonia raises the internal
/// <c>Compositor.AfterCommit</c> event on the UI thread right after a batch was serialized and handed to the render
/// thread; the probe subscribes to it by reflection and stamps the batch just committed (<c>_pendingBatch</c>).
/// If Avalonia's internals change, every lookup fails softly and <c>committedUtc</c> is simply not written.
/// </summary>
internal static class CommitProbe
{
    private const System.Reflection.BindingFlags Internal = System.Reflection.BindingFlags.Instance | System.Reflection.BindingFlags.NonPublic;
    private static readonly System.Reflection.EventInfo? AfterCommit = typeof(Compositor).GetEvent("AfterCommit", Internal);
    private static readonly System.Reflection.FieldInfo? PendingBatch = typeof(Compositor).GetField("_pendingBatch", Internal);
    private static readonly System.Reflection.PropertyInfo? CommittedAt =
        typeof(Avalonia.Rendering.Composition.Transport.CompositionBatch).GetProperty("CommittedAt", Internal);
    private static readonly System.Runtime.CompilerServices.ConditionalWeakTable<Avalonia.Rendering.Composition.Transport.CompositionBatch, StrongBox<double>> Committed = new();
    private static readonly List<(Avalonia.Rendering.Composition.Transport.CompositionBatch Batch, Action<double> Done)> Waiting = [];
    private static readonly HashSet<Compositor> Hooked = [];

    public static bool Available => AfterCommit != null && PendingBatch != null && CommittedAt != null;

    /// <summary>Subscribes to the compositor's commits (UI thread; idempotent).</summary>
    public static void Hook(Compositor compositor)
    {
        if (!Available || !Hooked.Add(compositor))
            return;
        try
        {
            AfterCommit!.GetAddMethod(nonPublic: true)!.Invoke(compositor, [(Action)(() => OnAfterCommit(compositor))]);
        }
        catch (Exception)
        {
            // Internals changed: no commit times.
        }
    }

    public static void Hook(TopLevel top)
    {
        if (ElementComposition.GetElementVisual(top)?.Compositor is { } compositor)
            Hook(compositor);
    }

    /// <summary>Calls <paramref name="done"/> with the batch's commit time once it is known (UI thread), or 0 if it cannot be known.</summary>
    public static void Track(Avalonia.Rendering.Composition.Transport.CompositionBatch batch, Action<double> done)
    {
        if (!Available || Hooked.Count == 0 || !Dispatcher.UIThread.CheckAccess())
        {
            done(0);
            return;
        }
        if (Committed.TryGetValue(batch, out var known))
        {
            done(known.Value);
            return;
        }
        // Committed before the probe saw it (and not stamped): unknown rather than wrong.
        if (CommittedAt!.GetValue(batch) is TimeSpan at && at != TimeSpan.Zero)
        {
            done(0);
            return;
        }
        Waiting.Add((batch, done));
    }

    private static void OnAfterCommit(Compositor compositor)
    {
        var now = PerfTrace.UtcNow();
        if (PendingBatch!.GetValue(compositor) is Avalonia.Rendering.Composition.Transport.CompositionBatch batch)
            Committed.AddOrUpdate(batch, new StrongBox<double>(now));
        for (var index = Waiting.Count - 1; index >= 0; index--)
        {
            var (waiting, done) = Waiting[index];
            if (CommittedAt!.GetValue(waiting) is TimeSpan at && at != TimeSpan.Zero)
            {
                Waiting.RemoveAt(index);
                done(now);
            }
        }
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

    /// <summary>
    /// What the app is doing, written with each stall as <c>phase</c> (as the WPF probe does): "startup" until the
    /// usable milestone, then the last injected action's name ("idle" between the two).
    /// </summary>
    public static volatile string Phase = "startup";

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
            // The phase when the wait began (a startup stall ends after usable has already moved the phase on).
            var phase = Phase;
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
                    w.WriteString("phase", phase);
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
            CommitProbe.Hook(window);
            window.RequestAnimationFrame(_ => PerfTrace.Phase("first-animation-frame"));
            var frame = await FrameProbe.NextPresentedAsync(window);
            PerfTrace.Write("window", w =>
            {
                w.WriteNumber("openedUtc", Math.Round(opened, 3));
                w.WriteBoolean("presentTimedOut", frame.TimedOut);
                w.WriteNumber("scaling", window.RenderScaling);
                if (frame.CommittedUtc > 0)
                    w.WriteNumber("committedUtc", Math.Round(frame.CommittedUtc, 3));
            }, frame.Utc);
        };
        window.Controller.Opened += async () =>
        {
            // Contract: the workspace frame is rendered and an input-priority callback queued after it has run.
            // committedUtc: the same with the frame's UI-thread commit instead of its presentation (R32's point).
            var compositor = Avalonia.Rendering.Composition.ElementComposition.GetElementVisual(window)?.Compositor;
            Task<double> acceptedAfterCommit = Task.FromResult(0.0);
            Task<Presented> presentedTask;
            if (compositor != null)
            {
                CommitProbe.Hook(compositor);
                var batch = compositor.RequestCompositionBatchCommitAsync();
                acceptedAfterCommit = AcceptedAfterCommitAsync(batch);
                presentedTask = FrameProbe.FromBatch(batch);
            }
            else
                presentedTask = FrameProbe.NextPresentedAsync(window);
            var presented = await presentedTask;
            var accepted = await Dispatcher.UIThread.InvokeAsync(PerfTrace.UtcNow, DispatcherPriority.Input);
            var commitAccepted = await acceptedAfterCommit;
            PerfTrace.Write("usable", w =>
            {
                w.WriteNumber("presentedUtc", Math.Round(presented.Utc, 3));
                w.WriteBoolean("presentTimedOut", presented.TimedOut);
                if (commitAccepted > 0)
                    w.WriteNumber("committedUtc", Math.Round(commitAccepted, 3));
            }, accepted);
            StallMonitor.Phase = "idle";
            PerfTrace.Memory("usable");
        };
    }

    private static async Task<double> AcceptedAfterCommitAsync(Avalonia.Rendering.Composition.Transport.CompositionBatch batch)
    {
        if (await FrameProbe.CommittedAsync(batch) <= 0)
            return 0;
        return await Dispatcher.UIThread.InvokeAsync(PerfTrace.UtcNow, DispatcherPriority.Input);
    }
}
