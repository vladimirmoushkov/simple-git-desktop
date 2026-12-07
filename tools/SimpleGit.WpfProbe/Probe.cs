using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text.Json;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Media;
using System.Windows.Threading;
using SimpleGit.WpfProbe;

/// <summary>Entry point for DOTNET_STARTUP_HOOKS. Does nothing unless SIMPLE_GIT_DESKTOP_BENCH_TRACE is set.</summary>
internal static class StartupHook
{
    public static void Initialize()
    {
        try { Probe.Start(); }
        catch (Exception ex)
        {
            try { System.IO.File.AppendAllText((Environment.GetEnvironmentVariable("SIMPLE_GIT_DESKTOP_BENCH_TRACE") ?? "probe") + ".error.txt", ex.ToString()); }
            catch { }
        }
    }
}

namespace SimpleGit.WpfProbe
{
    internal static class Probe
    {
        public const string Version = "wpf-probe/1";
        public static Dictionary<string, string> Options { get; private set; } = new();
        public static Task<double> WindowShown = Task.FromResult(0d);
        public static TaskCompletionSource<double> Usable = new(TaskCreationOptions.RunContinuationsAsynchronously);
        public static Task<double> StartupFirst = Task.FromResult(0d);
        public static Task<double> StartupDone = Task.FromResult(0d);

        public static void Start()
        {
            var tracePath = Environment.GetEnvironmentVariable("SIMPLE_GIT_DESKTOP_BENCH_TRACE");
            if (string.IsNullOrEmpty(tracePath))
                return;
            var scenario = Environment.GetEnvironmentVariable("SIMPLE_GIT_DESKTOP_BENCH_SCENARIO") ?? "cold-launch";
            var options = Environment.GetEnvironmentVariable("SIMPLE_GIT_DESKTOP_BENCH_OPTIONS");
            if (!string.IsNullOrEmpty(options))
                Options = JsonSerializer.Deserialize<Dictionary<string, string>>(options) ?? new();
            Trace.Open(tracePath, scenario);
            Trace.Emit("hook", Trace.Now(), w =>
            {
                w.WriteNumber("pid", Environment.ProcessId);
                w.WriteString("probe", Version);
                w.WriteNumber("processStartUtc", (Process.GetCurrentProcess().StartTime.ToUniversalTime().Ticks - DateTime.UnixEpoch.Ticks) / 10_000.0);
            });
            new Thread(Attach) { IsBackground = true, Name = "bench-attach" }.Start();
        }

        private static void Attach()
        {
            var timer = CreateWaitableTimerExW(IntPtr.Zero, null, 0x2, 0x1F0003);
            var watch = Stopwatch.StartNew();
            Application? app;
            while ((app = Application.Current) == null)
            {
                if (watch.Elapsed > TimeSpan.FromSeconds(120))
                {
                    Trace.Error("Application.Current never appeared");
                    Trace.Drain();
                    return;
                }
                long due = -10_000; // 1 ms
                if (timer != IntPtr.Zero && SetWaitableTimer(timer, ref due, 0, IntPtr.Zero, IntPtr.Zero, false))
                    WaitForSingleObject(timer, 50);
                else
                    Thread.Sleep(1);
            }
            var dispatcher = app.Dispatcher;
            var monitor = new UiMonitor(dispatcher);
            monitor.Install();
            Trace.Emit("attached", Trace.Now(), w => w.WriteBoolean("namedOperations", monitor.CanNameOperations));
            RegisterStartup(monitor, dispatcher);
            new Heartbeat(dispatcher, monitor).Start();
            dispatcher.BeginInvoke(DispatcherPriority.Normal, () => _ = RunScenarioAsync(monitor));
        }

        /// <summary>Startup milestones are armed before the app's first frame so none can be missed.</summary>
        private static void RegisterStartup(UiMonitor monitor, Dispatcher dispatcher)
        {
            WindowShown = monitor.When(() => Application.Current?.MainWindow is { IsVisible: true }, needsFrame: true,
                utc => Trace.Emit("window", utc));

            monitor.When(() => R32App.Current is { } app && app.Repository != null && app.Status != null && app.OpenRead == null &&
                                app.Tabs.IsVisible, needsFrame: true, frameUtc =>
            {
                // Input accepted: the next Input-priority operation after that frame actually runs.
                dispatcher.BeginInvoke(DispatcherPriority.Input, () =>
                {
                    var utc = Trace.Now();
                    Trace.Emit("usable", utc, w => w.WriteNumber("frameUtc", Math.Round(frameUtc, 3)));
                    EmitMemory("usable");
                    monitor.Phase = "startup.diff";
                    Usable.TrySetResult(utc);
                });
            });

            static bool StartupDiff(Func<FrameworkElement?, bool> test) => R32App.Current is { } app &&
                (app.ChangesTab.IsSelected && test(app.ChangesPatch) || app.HistoryTab.IsSelected && test(app.HistoryPatch));
            StartupFirst = monitor.When(() => StartupDiff(view => R32App.DiffShown(view)), needsFrame: true,
                utc => Trace.Emit("first", utc, w => { w.WriteString("id", "startup"); w.WriteString("name", "startup"); }));
            StartupDone = monitor.WhenDone(() => StartupDiff(view => R32App.DiffDone(view)),
                (utc, noFrame) => Trace.Emit("done", utc, w =>
                {
                    w.WriteString("id", "startup");
                    w.WriteString("name", "startup");
                    if (noFrame)
                        w.WriteBoolean("noFrame", true);
                    w.WriteString("tab", R32App.Current!.ChangesTab.IsSelected ? "changes" : "history");
                    w.WriteNumber("rows", R32App.DisplayedRows(R32App.Current.VisiblePatch));
                }));
        }

        public static void EmitMemory(string phase)
        {
            using var process = Process.GetCurrentProcess();
            process.Refresh();
            Trace.Emit("mem", Trace.Now(), w =>
            {
                w.WriteString("phase", phase);
                w.WriteNumber("workingSetMb", Math.Round(process.WorkingSet64 / 1048576.0, 1));
                w.WriteNumber("privateMb", Math.Round(process.PrivateMemorySize64 / 1048576.0, 1));
                w.WriteNumber("managedMb", Math.Round(GC.GetTotalMemory(false) / 1048576.0, 1));
            });
        }

        private static async Task RunScenarioAsync(UiMonitor monitor)
        {
            var session = new Session(monitor);
            var scenario = Trace.Scenario;
            try
            {
                if (await Task.WhenAny(WindowShown, Task.Delay(120_000)) != WindowShown)
                    throw new TimeoutException("window was not shown");
                var app = R32App.Current ?? throw new InvalidOperationException("MainWindow is not a Git Worktree Client window");
                app.Window.Activated += (_, _) => Trace.Emit("mark", Trace.Now(), w => { w.WriteString("id", "window"); w.WriteString("mark", "activated"); });
                var dpi = VisualTreeHelper.GetDpi(app.Window);
                Trace.Emit("env", Trace.Now(), w =>
                {
                    w.WriteNumber("dpiScale", dpi.DpiScaleX);
                    w.WriteNumber("windowWidth", app.Window.ActualWidth);
                    w.WriteNumber("windowHeight", app.Window.ActualHeight);
                    w.WriteNumber("renderTier", RenderCapability.Tier >> 16);
                    w.WriteString("processRenderMode", RenderOptions.ProcessRenderMode.ToString());
                    w.WriteString("runtime", RuntimeInformation.FrameworkDescription);
                    w.WriteString("os", RuntimeInformation.OSDescription);
                    w.WriteString("app", app.Window.GetType().Assembly.GetName().Version?.ToString());
                    w.WriteStartArray("missingStateFields");
                    foreach (var field in app.MissingFields())
                        w.WriteStringValue(field);
                    w.WriteEndArray();
                });
                await Scenarios.Run(scenario, session, app);
            }
            catch (Exception ex)
            {
                Trace.Error("scenario " + scenario, ex);
            }
            finally
            {
                EmitMemory("end");
                Trace.Emit("end", Trace.Now(), w =>
                {
                    w.WriteNumber("stallCount", monitor.StallCount);
                    w.WriteNumber("worstStallMs", Math.Round(monitor.WorstStallMs, 1));
                    monitor.Busy.Write(w);
                });
                Trace.Drain();
                monitor.Uninstall();
                try { Application.Current?.MainWindow?.Close(); }
                catch { }
            }
        }

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern IntPtr CreateWaitableTimerExW(IntPtr attributes, string? name, uint flags, uint access);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool SetWaitableTimer(IntPtr timer, ref long dueTime, int period, IntPtr completion, IntPtr arg, bool resume);

        [DllImport("kernel32.dll")]
        private static extern uint WaitForSingleObject(IntPtr handle, uint ms);
    }
}
