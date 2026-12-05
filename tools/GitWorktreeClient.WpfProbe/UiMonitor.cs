using System;
using System.Collections.Generic;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Text.Json;
using System.Threading;
using System.Threading.Tasks;
using System.Windows.Threading;

namespace GitWorktreeClient.WpfProbe;

/// <summary>Cumulative UI-thread time (exclusive per dispatcher operation) by category, in ms.</summary>
internal sealed class Busy
{
    public double Render, Continuation, Input, Timer, Other, Probe;
    public int Frames;

    public void Write(Utf8JsonWriter w)
    {
        w.WriteStartObject("busy");
        w.WriteNumber("render", Math.Round(Render, 2));
        w.WriteNumber("cont", Math.Round(Continuation, 2));
        w.WriteNumber("input", Math.Round(Input, 2));
        w.WriteNumber("timer", Math.Round(Timer, 2));
        w.WriteNumber("other", Math.Round(Other, 2));
        w.WriteNumber("probe", Math.Round(Probe, 2));
        w.WriteNumber("frames", Frames);
        w.WriteEndObject();
    }
}

/// <summary>
/// Observes the WPF dispatcher through Dispatcher.Hooks. A "rendered frame" is the completion of a
/// MediaContext render operation (RenderMessageHandler / AnimatedRenderMessageHandler), which runs layout and
/// commits the frame to the render thread. Frame waiters resolve at the end of the first such operation that
/// started after the waiter was registered and whose end state satisfies the condition.
/// </summary>
internal sealed class UiMonitor
{
    private sealed class Waiter
    {
        public required Func<bool> Condition;
        public required bool NeedsFrame;
        public required double RegisteredUtc;
        public required Action<double> OnResolved;
        public readonly TaskCompletionSource<double> Done = new(TaskCreationOptions.RunContinuationsAsynchronously);
    }

    private sealed class Frame
    {
        public double StartUtc;
        public double ChildMs;
        public DispatcherOperation Operation = null!;
    }

    private static readonly FieldInfo? MethodField =
        typeof(DispatcherOperation).GetField("_method", BindingFlags.Instance | BindingFlags.NonPublic);
    private static readonly FieldInfo? ArgsField =
        typeof(DispatcherOperation).GetField("_args", BindingFlags.Instance | BindingFlags.NonPublic);
    private static readonly Assembly ProbeAssembly = typeof(UiMonitor).Assembly;

    private readonly Dispatcher _dispatcher;
    private readonly Stack<Frame> _stack = new();
    private readonly List<Waiter> _waiters = new();
    private readonly Dictionary<Task<double>, Task<double>[]> _composites = new();
    private readonly Dictionary<MethodInfo, (string Category, string Name)> _methodNames = new();
    private readonly Dictionary<Type, string> _continuationNames = new();
    private double _renderStartUtc;
    private Delegate? _heartbeatCallback;

    public Busy Busy { get; } = new();
    public string Phase { get; set; } = "startup";
    public double OpLogThresholdMs { get; set; } = 8;
    public int StallCount { get; private set; }
    public double WorstStallMs { get; private set; }
    public bool CanNameOperations => MethodField != null;

    public UiMonitor(Dispatcher dispatcher) => _dispatcher = dispatcher;

    public void Install()
    {
        var hooks = _dispatcher.Hooks;
        hooks.OperationStarted += OnStarted;
        hooks.OperationCompleted += OnCompleted;
        hooks.OperationAborted += OnAborted;
    }

    public void Uninstall()
    {
        var hooks = _dispatcher.Hooks;
        hooks.OperationStarted -= OnStarted;
        hooks.OperationCompleted -= OnCompleted;
        hooks.OperationAborted -= OnAborted;
    }

    /// <summary>Registers a waiter. State waiters are checked immediately and after every dispatcher operation.</summary>
    public Task<double> When(Func<bool> condition, bool needsFrame, Action<double>? onResolved = null)
    {
        var waiter = new Waiter
        {
            Condition = condition, NeedsFrame = needsFrame, RegisteredUtc = Trace.Now(), OnResolved = onResolved ?? (_ => { })
        };
        if (!needsFrame && _dispatcher.CheckAccess() && Safe(condition))
        {
            Resolve(waiter, waiter.RegisteredUtc);
            return waiter.Done.Task;
        }
        lock (_waiters)
            _waiters.Add(waiter);
        return waiter.Done.Task;
    }

    public void Cancel(Task<double> task)
    {
        lock (_waiters)
        {
            _waiters.RemoveAll(w => w.Done.Task == task);
            if (_composites.Remove(task, out var parts))
                foreach (var part in parts)
                    _waiters.RemoveAll(w => w.Done.Task == part);
        }
    }

    public Task<double> NextFrame() => When(() => true, needsFrame: true);

    /// <summary>
    /// Completion milestone: the first rendered frame whose end state satisfies the condition. If the state is
    /// reached but nothing visible changes (no render pass follows within graceMs), resolves with the time the
    /// state was observed and reports noFrame = true.
    /// </summary>
    public Task<double> WhenDone(Func<bool> condition, Action<double, bool> onResolved, double graceMs = 1000)
    {
        var result = new TaskCompletionSource<double>(TaskCreationOptions.RunContinuationsAsynchronously);
        Task<double>? frame = null;
        frame = When(condition, needsFrame: true, utc =>
        {
            if (result.TrySetResult(utc))
                onResolved(utc, false);
        });
        var state = When(condition, needsFrame: false, stateUtc =>
        {
            _ = Task.Delay(TimeSpan.FromMilliseconds(graceMs)).ContinueWith(_ =>
                _dispatcher.BeginInvoke(DispatcherPriority.Send, () =>
                {
                    if (result.Task.IsCompleted)
                        return;
                    Cancel(frame!);
                    if (result.TrySetResult(stateUtc))
                        onResolved(stateUtc, true);
                }), TaskScheduler.Default);
        });
        lock (_waiters)
            _composites[result.Task] = [frame, state];
        return result.Task;
    }

    private void OnStarted(object? sender, DispatcherHookEventArgs e)
    {
        var now = Trace.Now();
        if (_stack.Count > 0)
            _stack.Peek().ChildMs -= now; // paused; resumed in OnCompleted of the child
        _stack.Push(new Frame { StartUtc = now, Operation = e.Operation });
        if (IsRender(e.Operation))
            _renderStartUtc = now;
    }

    private void OnAborted(object? sender, DispatcherHookEventArgs e) { }

    private void OnCompleted(object? sender, DispatcherHookEventArgs e)
    {
        var now = Trace.Now();
        if (_stack.Count == 0 || !ReferenceEquals(_stack.Peek().Operation, e.Operation))
        {
            // Hooks attached mid-operation; resynchronize.
            _stack.Clear();
            EvaluateWaiters(now, isRender: false, renderStart: 0);
            return;
        }
        var frame = _stack.Pop();
        var total = now - frame.StartUtc;
        var exclusive = total + frame.ChildMs; // ChildMs holds -(sum of child start) + (sum of child end) adjustments
        if (_stack.Count > 0)
            _stack.Peek().ChildMs += now; // parent resumes
        var (category, name) = Describe(e.Operation);
        Account(category, Math.Max(0, Math.Min(exclusive, total)));
        if (total >= OpLogThresholdMs && category != "probe")
        {
            var priority = e.Operation.Priority.ToString();
            var phase = Phase;
            Trace.Emit("op", frame.StartUtc, w =>
            {
                w.WriteNumber("ms", Math.Round(total, 2));
                w.WriteString("cat", category);
                w.WriteString("prio", priority);
                w.WriteString("name", name);
                w.WriteString("phase", phase);
            });
        }
        var isRender = category == "render";
        if (isRender)
            Busy.Frames++;
        EvaluateWaiters(now, isRender, isRender ? frame.StartUtc : 0);
    }

    private void Account(string category, double ms)
    {
        switch (category)
        {
            case "render": Busy.Render += ms; break;
            case "continuation": Busy.Continuation += ms; break;
            case "input": Busy.Input += ms; break;
            case "timer": Busy.Timer += ms; break;
            case "probe": Busy.Probe += ms; break;
            default: Busy.Other += ms; break;
        }
    }

    private void EvaluateWaiters(double now, bool isRender, double renderStart)
    {
        List<Waiter>? resolved = null;
        lock (_waiters)
        {
            for (var i = _waiters.Count - 1; i >= 0; i--)
            {
                var waiter = _waiters[i];
                if (waiter.NeedsFrame && (!isRender || renderStart < waiter.RegisteredUtc))
                    continue;
                if (!Safe(waiter.Condition))
                    continue;
                _waiters.RemoveAt(i);
                (resolved ??= new()).Add(waiter);
            }
        }
        if (resolved == null)
            return;
        for (var i = resolved.Count - 1; i >= 0; i--)
            Resolve(resolved[i], now);
    }

    private static void Resolve(Waiter waiter, double utc)
    {
        try { waiter.OnResolved(utc); }
        catch (Exception ex) { Trace.Error("waiter callback", ex); }
        waiter.Done.TrySetResult(utc);
    }

    private static bool Safe(Func<bool> condition)
    {
        try { return condition(); }
        catch { return false; }
    }

    private static bool IsRender(DispatcherOperation op) =>
        op.Priority == DispatcherPriority.Render && MethodField?.GetValue(op) is Delegate d &&
        d.Method.Name.Contains("RenderMessageHandler", StringComparison.Ordinal);

    internal void MarkHeartbeat(Delegate callback) => _heartbeatCallback = callback;

    private (string Category, string Name) Describe(DispatcherOperation op)
    {
        if (MethodField?.GetValue(op) is not Delegate method)
            return ("other", "?");
        if (ReferenceEquals(method, _heartbeatCallback))
            return ("probe", "heartbeat");
        var args = ArgsField?.GetValue(op);
        if (args is Delegate inner)
        {
            // SynchronizationContext.Post / await continuations: the interesting target is the posted delegate.
            if (inner.Target?.GetType() is { } targetType && targetType.FullName?.Contains("AsyncStateMachineBox", StringComparison.Ordinal) == true)
            {
                if (!_continuationNames.TryGetValue(targetType, out var stateMachine))
                {
                    var args2 = targetType.GetGenericArguments();
                    var machine = args2.Length > 0 ? args2[^1] : targetType;
                    stateMachine = (machine.Assembly == ProbeAssembly ? "probe:" : "") + Friendly(machine);
                    _continuationNames[targetType] = stateMachine;
                }
                return (stateMachine.StartsWith("probe:", StringComparison.Ordinal) ? "probe" : "continuation", stateMachine);
            }
            if (inner.Method.DeclaringType?.Assembly == ProbeAssembly)
                return ("probe", inner.Method.Name);
            return (op.Priority == DispatcherPriority.Input ? "input" : "continuation",
                Friendly(inner.Method.DeclaringType) + "." + inner.Method.Name);
        }
        if (!_methodNames.TryGetValue(method.Method, out var described))
        {
            var type = method.Method.DeclaringType;
            var name = Friendly(type) + "." + method.Method.Name;
            var category = type?.Assembly == ProbeAssembly ? "probe"
                : method.Method.Name.Contains("RenderMessageHandler", StringComparison.Ordinal) ? "render"
                : type?.Name == "DispatcherTimer" ? "timer"
                : "other";
            described = (category, name);
            _methodNames[method.Method] = described;
        }
        if (described.Category == "other" && op.Priority == DispatcherPriority.Input)
            return ("input", described.Name);
        return described;
    }

    private static string Friendly(Type? type)
    {
        if (type == null)
            return "?";
        var name = type.FullName ?? type.Name;
        if (type.Namespace is { Length: > 0 } ns && name.StartsWith(ns + ".", StringComparison.Ordinal))
            name = name[(ns.Length + 1)..];
        var tick = name.IndexOf('`');
        if (tick > 0)
            name = name[..tick];
        // MainWindow+<RefreshCommitFilesAsync>d__76 -> MainWindow.RefreshCommitFilesAsync
        var open = name.IndexOf("+<", StringComparison.Ordinal);
        if (open > 0)
        {
            var close = name.IndexOf('>', open);
            if (close > open)
                name = name[..open] + "." + name[(open + 2)..close];
        }
        return name.Replace('+', '.');
    }

    public void RecordStall(double ms) { StallCount++; WorstStallMs = Math.Max(WorstStallMs, ms); }
}

/// <summary>
/// Background heartbeat: posts an Input-priority operation, measures how long it waits to run, sleeps ~4 ms with a
/// high-resolution waitable timer and repeats. A wait above 50 ms is reported as a stall (UI thread could not
/// process input for that long). Accuracy is about ±5 ms.
/// </summary>
internal sealed class Heartbeat
{
    private const double StallThresholdMs = 50;
    private readonly Dispatcher _dispatcher;
    private readonly UiMonitor _monitor;
    private readonly ManualResetEventSlim _ran = new(false);
    private readonly Action _tick;
    private double _ranUtc;
    private volatile bool _stop;

    public Heartbeat(Dispatcher dispatcher, UiMonitor monitor)
    {
        _dispatcher = dispatcher;
        _monitor = monitor;
        _tick = Tick;
        monitor.MarkHeartbeat(_tick);
    }

    public void Start() => new Thread(Loop) { IsBackground = true, Name = "bench-heartbeat", Priority = ThreadPriority.AboveNormal }.Start();
    public void Stop() => _stop = true;

    private void Tick()
    {
        _ranUtc = Trace.Now();
        _ran.Set();
    }

    private void Loop()
    {
        var timer = CreateWaitableTimerExW(IntPtr.Zero, null, 0x2 /* HIGH_RESOLUTION */, 0x1F0003);
        while (!_stop && !_dispatcher.HasShutdownStarted)
        {
            _ran.Reset();
            var posted = Trace.Now();
            try { _dispatcher.BeginInvoke(DispatcherPriority.Input, _tick); }
            catch { return; }
            while (!_ran.Wait(1000))
            {
                if (_stop || _dispatcher.HasShutdownStarted)
                    return;
            }
            var latency = _ranUtc - posted;
            if (latency > StallThresholdMs)
            {
                var phase = _monitor.Phase;
                _dispatcher.BeginInvoke(DispatcherPriority.Send, () => _monitor.RecordStall(latency));
                Trace.Emit("stall", _ranUtc, w =>
                {
                    w.WriteNumber("ms", Math.Round(latency, 1));
                    w.WriteNumber("at", Math.Round(posted, 3));
                    w.WriteString("phase", phase);
                });
            }
            Sleep(timer, 4);
        }
    }

    private static void Sleep(IntPtr timer, int ms)
    {
        if (timer == IntPtr.Zero)
        {
            Thread.Sleep(1);
            return;
        }
        long due = -ms * 10_000L;
        if (SetWaitableTimer(timer, ref due, 0, IntPtr.Zero, IntPtr.Zero, false))
            WaitForSingleObject(timer, 100);
    }

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr CreateWaitableTimerExW(IntPtr attributes, string? name, uint flags, uint access);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool SetWaitableTimer(IntPtr timer, ref long dueTime, int period, IntPtr completion, IntPtr arg, bool resume);

    [DllImport("kernel32.dll")]
    private static extern uint WaitForSingleObject(IntPtr handle, uint ms);
}
