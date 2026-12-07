using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Linq;
using System.Text.Json;
using System.Threading.Tasks;

namespace SimpleGit.WpfProbe;

internal sealed class ActSpec
{
    public required string Name;
    public required Func<string> Inject;
    /// <summary>Frame condition for visible feedback; default: the first frame after the input.</summary>
    public Func<bool>? Ack;
    /// <summary>Frame condition for the first useful content.</summary>
    public Func<bool>? First;
    /// <summary>Frame condition for completion.</summary>
    public Func<bool>? Done;
    /// <summary>State that must be observed before Done is armed (for inputs that are queued, like Invoke).</summary>
    public Func<bool>? Started;
    public (string Name, Func<bool> Condition)[] Marks = [];
    public Action<Utf8JsonWriter>? DoneFields;
    public double TimeoutMs = 60_000;
}

internal sealed record ActResult(int Id, double ActionUtc, double? Ack, double? First, double? Done, bool TimedOut);

/// <summary>Runs one user action and records action/ack/first/mark/done events (trace contract v1).</summary>
internal sealed class Session(UiMonitor monitor)
{
    private int _nextId;
    public UiMonitor Monitor => monitor;

    public void Emit(string ev, double utc, int id, string name, Action<Utf8JsonWriter>? extra = null)
    {
        var busy = monitor.Busy;
        Trace.Emit(ev, utc, w =>
        {
            w.WriteNumber("id", id);
            w.WriteString("name", name);
            extra?.Invoke(w);
            busy.Write(w);
        });
    }

    public async Task<ActResult> Act(ActSpec spec)
    {
        var id = ++_nextId;
        var name = spec.Name;
        var pending = new List<Task<double>>();
        double? ack = null, first = null, done = null;

        var ackTask = monitor.When(spec.Ack ?? (() => true), needsFrame: true, utc => { ack = utc; Emit("ack", utc, id, name); });
        pending.Add(ackTask);
        if (spec.First is { } firstCondition)
            pending.Add(monitor.When(firstCondition, needsFrame: true, utc => { first = utc; Emit("first", utc, id, name); }));
        foreach (var (markName, condition) in spec.Marks)
            pending.Add(monitor.When(condition, needsFrame: true, utc => Emit("mark", utc, id, name, w => w.WriteString("mark", markName))));

        Task<double>? doneTask = null;
        // Completion implies the first useful content is visible: some loads have async gaps with no busy flag.
        var doneCondition = spec.Done == null ? null : spec.First is { } needsFirst ? () => needsFirst() && spec.Done() : spec.Done;
        void ArmDone() => doneTask = monitor.WhenDone(doneCondition!, (utc, noFrame) =>
        {
            done = utc;
            Emit("done", utc, id, name, w =>
            {
                if (noFrame)
                    w.WriteBoolean("noFrame", true);
                spec.DoneFields?.Invoke(w);
            });
        });

        var actionUtc = Trace.Now();
        monitor.Phase = name;
        string route;
        try
        {
            Emit("action", actionUtc, id, name);
            route = spec.Inject();
        }
        catch (Exception ex)
        {
            Trace.Error($"inject {name}", ex);
            foreach (var task in pending)
                monitor.Cancel(task);
            return new ActResult(id, actionUtc, null, null, null, TimedOut: true);
        }
        Trace.Emit("input", Trace.Now(), w => { w.WriteNumber("id", id); w.WriteString("route", route); });

        Task<double>? started = null;
        if (spec.Done != null)
        {
            if (spec.Started is { } startedCondition)
                started = monitor.When(startedCondition, needsFrame: false, _ => ArmDone());
            else
                ArmDone();
        }

        var deadline = Stopwatch.StartNew();
        var timedOut = false;
        async Task<bool> Await(Task task)
        {
            var remaining = spec.TimeoutMs - deadline.Elapsed.TotalMilliseconds;
            if (remaining <= 0 || await Task.WhenAny(task, Task.Delay(TimeSpan.FromMilliseconds(remaining))) != task)
            {
                timedOut = true;
                return false;
            }
            return true;
        }

        if (started != null && !await Await(started))
            Trace.Error($"{name} #{id}: never started");
        else if (doneTask != null)
            await Await(doneTask);
        // After completion, a milestone whose state was reached without a later frame will not resolve; give the
        // remaining ack/first/marks a short grace instead of the full timeout and record what was missing.
        var finished = doneTask is { IsCompleted: true };
        foreach (var task in pending)
        {
            if (task.IsCompleted)
                continue;
            if (finished)
            {
                if (await Task.WhenAny(task, Task.Delay(1000)) != task)
                    Trace.Emit("missing", Trace.Now(), w => { w.WriteNumber("id", id); w.WriteString("name", name); });
            }
            else if (!await Await(task))
                break;
        }
        foreach (var task in pending.Where(t => !t.IsCompleted))
            monitor.Cancel(task);
        if (doneTask is { IsCompleted: false })
            monitor.Cancel(doneTask);
        if (started is { IsCompleted: false })
            monitor.Cancel(started);
        if (timedOut)
            Trace.Emit("timeout", Trace.Now(), w =>
            {
                w.WriteNumber("id", id);
                w.WriteString("name", name);
                w.WriteBoolean("ack", ack != null);
                w.WriteBoolean("first", first != null);
                w.WriteBoolean("done", done != null);
                w.WriteString("busyReasons", R32App.Current?.BusyReasons() ?? "");
                w.WriteString("changesDiff", R32App.DiffDebug(R32App.Current?.ChangesPatch));
                w.WriteString("historyDiff", R32App.DiffDebug(R32App.Current?.HistoryPatch));
            });
        return new ActResult(id, actionUtc, ack, first, done, timedOut);
    }

    /// <summary>Waits until the app has been quiet for settleMs (polled every 15 ms on the dispatcher).</summary>
    public async Task<bool> Quiet(double settleMs = 300, double timeoutMs = 180_000)
    {
        var watch = Stopwatch.StartNew();
        double? since = null;
        while (watch.Elapsed.TotalMilliseconds < timeoutMs)
        {
            var now = watch.Elapsed.TotalMilliseconds;
            if (R32App.Current?.Quiet() == true)
            {
                since ??= now;
                if (now - since >= settleMs)
                    return true;
            }
            else
                since = null;
            await Task.Delay(15);
        }
        Trace.Error("quiet timeout: " + (R32App.Current?.BusyReasons() ?? "no window"));
        return false;
    }

    public async Task<bool> WaitState(Func<bool> condition, double timeoutMs, string what)
    {
        var task = monitor.When(condition, needsFrame: false);
        if (await Task.WhenAny(task, Task.Delay(TimeSpan.FromMilliseconds(timeoutMs))) == task)
            return true;
        monitor.Cancel(task);
        Trace.Error("timeout waiting for " + what);
        return false;
    }

    public async Task Frame()
    {
        var task = monitor.NextFrame();
        if (await Task.WhenAny(task, Task.Delay(2000)) != task)
            monitor.Cancel(task);
    }
}
