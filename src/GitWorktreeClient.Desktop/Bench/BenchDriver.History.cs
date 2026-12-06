using System.Runtime.InteropServices;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Input;
using GitWorktreeClient.Workspace.Comparison;
using GitWorktreeClient.Workspace.Diagnostics;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Desktop.Bench;

/// <summary>
/// History scenarios paired with R32's probe (tools/GitWorktreeClient.WpfProbe/Scenarios.cs): <c>large-diff</c> (select the
/// 60,005-line rewrite and the long-line commit in History, scroll, next change, the 5,000-file commit) and <c>search</c>
/// (commit ID and message searches, Cancel and switching away during a full-history search). Same action names and
/// options as R32, plus frame sampling while scrolling and memory points. Owner: history feature.
/// </summary>
internal sealed partial class BenchDriver
{
    private static string Opt(string name, string fallback) => PerfTrace.Option(name) ?? fallback;
    private static int OptInt(string name, int fallback) => int.TryParse(PerfTrace.Option(name), out var value) ? value : fallback;

    private async Task EnterHistoryAsync(string name)
    {
        if (_window.Controller.View == WorkspaceView.History)
            return;
        var history = _window.Controller.History;
        var id = PerfTrace.NextActionId();
        var ack = TabPresented();
        var firstRow = Presented(h => history.CommitsApplied += h, h => history.CommitsApplied -= h);
        var retained = history.Commits.Count > 0;
        Inject(id, name, () => _input!.Click(_window.HistoryTab));
        var acked = await ack.WaitAsync(StepTimeout);
        Emit("ack", id, acked);
        Emit("first", id, retained ? acked : await firstRow.WaitAsync(StepTimeout), "commit-row");
        await WaitQuietAsync();
        Emit("done", id, await FrameProbe.NextPresentedAsync(_window));
        await Settle(300);
    }

    /// <summary>Waits until no read is running (history, files, comparison) for 300 ms, like R32's driver.</summary>
    private async Task WaitQuietAsync(int quietMs = 300)
    {
        var history = _window.Controller.History;
        var quietSince = System.Diagnostics.Stopwatch.GetTimestamp();
        var deadline = System.Diagnostics.Stopwatch.GetTimestamp();
        while (System.Diagnostics.Stopwatch.GetElapsedTime(deadline) < StepTimeout)
        {
            var busy = history.IsLoadingCommits || history.IsLoadingFiles || _window.Shell.Operations.IsBusy ||
                       history.Comparison.Document is { Status: ComparisonStatus.Loading } ||
                       _window.Controller.Changes.Comparison.Document is { Status: ComparisonStatus.Loading };
            if (busy)
                quietSince = System.Diagnostics.Stopwatch.GetTimestamp();
            else if (System.Diagnostics.Stopwatch.GetElapsedTime(quietSince).TotalMilliseconds >= quietMs)
                return;
            await Task.Delay(15);
        }
    }

    // ------------------------------------------------------------------ large-diff (R32 pairing)

    private async Task HistoryLargeDiffAsync()
    {
        await WaitQuietAsync();
        await EnterHistoryAsync("history.enter");
        PerfTrace.Memory("large-before");
        var diff = _window.HistoryComparison.Diff;

        if (await SelectCommitAsync("largeDiff", Opt("largeSubject", "bench: rewrite 60k-line file")))
        {
            WriteDocument(diff.Document);
            PerfTrace.Memory("large-loaded");
            await ProgrammaticScrollAsync("largeDiff.scroll", OptInt("scrollSteps", 25), vertical: true);
            await NextChangesAsync("largeDiff.nextChange", OptInt("pages", 6));
            // Frame intervals while scrolling the whole document (beyond R32's steps).
            await ScrollPhaseAsync("wheel", diff, 400, () => _input!.Wheel(diff, -1, horizontal: false));
            await ThumbJumpsAsync(diff, 30);
            PerfTrace.Memory("large-after-scroll");
        }
        if (await SelectCommitAsync("longLines", Opt("longSubject", "bench: edit long-line file")))
        {
            WriteDocument(diff.Document);
            await ProgrammaticScrollAsync("longLines.hscroll", OptInt("hscrollSteps", 12), vertical: false);
            diff.ScrollTo(0, 0);
            await Settle(100);
            await ScrollPhaseAsync("long-horizontal", diff, 300, () => _input!.Wheel(diff, 1, horizontal: true));
            PerfTrace.Memory("large-after-long");
        }
        await SelectCommitAsync("wideCommit", Opt("wideSubject", "bench: wide change of"));
        PerfTrace.Memory("large-after");
    }

    private void WriteDocument(ComparisonDocument? document)
    {
        if (document == null)
            return;
        PerfTrace.Write("document", w =>
        {
            w.WriteString("path", document.Request.Path);
            w.WriteNumber("rows", document.Before.Count);
            w.WriteNumber("unifiedRows", document.Unified.Count);
            w.WriteNumber("additions", document.Additions);
            w.WriteNumber("removals", document.Removals);
            w.WriteNumber("maxColumns", document.MaxColumns);
            w.WriteNumber("buildMs", Math.Round(document.BuildMilliseconds, 1));
            w.WriteNumber("estimatedMb", Math.Round(document.EstimatedBytes / 1048576.0, 1));
            w.WriteString("status", document.Status.ToString());
        });
    }

    /// <summary>Clicks the commit row (real input): ack = selection drawn, mark = first file row, first/done = the diff.</summary>
    private async Task<bool> SelectCommitAsync(string name, string subject)
    {
        var history = _window.Controller.History;
        var list = _window.Sidebar.History.CommitList;
        var item = history.Commits.FirstOrDefault(commit => commit.Subject.StartsWith(subject, StringComparison.Ordinal));
        if (item == null)
        {
            PerfTrace.Write("error", w => w.WriteString("what", $"{name}: no commit '{subject}' on the History page"));
            return false;
        }
        list.ScrollIntoView(item);
        await Settle(200);
        if (list.ContainerFromItem(item) is not Control row)
            return false;
        var pane = _window.HistoryComparison;
        var id = PerfTrace.NextActionId();
        var ack = Presented<object?>(h => list.SelectionChanged += (_, _) => h(null), _ => { });
        var file = Presented(h => history.FilesApplied += h, h => history.FilesApplied -= h);
        var firstRows = Presented<ComparisonDocument>(h => pane.Diff.FirstRowsRendered += h, h => pane.Diff.FirstRowsRendered -= h);
        var complete = Presented<ComparisonDocument>(h => pane.Diff.CompleteRendered += h, h => pane.Diff.CompleteRendered -= h);
        Inject(id, name + ".select", () => _input!.Click(row, new Point(row.Bounds.Width / 3, row.Bounds.Height / 2)));
        Emit("ack", id, await ack.WaitAsync(StepTimeout));
        Emit("mark", id, await file.WaitAsync(StepTimeout), "file");
        var first = await Task.WhenAny(firstRows, complete, WaitStateAsync(() => history.Comparison.State.IsVisible &&
                                                                                    history.Comparison.Document is { Status: not ComparisonStatus.Loading }));
        Emit("first", id, await first.WaitAsync(StepTimeout), "diff");
        var done = await Task.WhenAny(complete, WaitStateAsync(() => history.Comparison.Document is { Status: not ComparisonStatus.Loading }));
        Emit("done", id, await done.WaitAsync(StepTimeout));
        await WaitQuietAsync();
        return true;
    }

    private async Task<Presented> WaitStateAsync(Func<bool> state)
    {
        while (!state())
            await Task.Delay(10);
        return await FrameProbe.NextPresentedAsync(_window);
    }

    /// <summary>R32's scroll steps: the offset is set programmatically in equal steps across the range; ack = drawn.</summary>
    private async Task ProgrammaticScrollAsync(string name, int steps, bool vertical)
    {
        var diff = _window.HistoryComparison.Diff;
        var range = vertical ? diff.MaxVerticalOffset : diff.MaxHorizontalOffset;
        if (steps <= 0 || range <= 1)
            return;
        for (var step = 1; step <= steps; step++)
        {
            var target = range * step / steps;
            var id = PerfTrace.NextActionId();
            var moved = Presented(h => diff.ViewportChanged += h, h => diff.ViewportChanged -= h);
            Inject(id, name, () =>
            {
                if (vertical)
                    diff.ScrollTo(target);
                else
                    diff.ScrollTo(diff.VerticalOffset, target);
            });
            var shown = await moved.WaitAsync(StepTimeout);
            Emit("ack", id, shown);
            Emit("done", id, shown);
            await Settle(30);
        }
        await Settle(150);
    }

    /// <summary>Next change through the toolbar button (real click); ack = the moved viewport drawn.</summary>
    private async Task NextChangesAsync(string name, int count)
    {
        var pane = _window.HistoryComparison;
        var next = pane.FindControl<Button>("NextChange")!;
        for (var index = 0; index < count && next.IsEffectivelyEnabled; index++)
        {
            var id = PerfTrace.NextActionId();
            var moved = Presented(h => pane.Diff.ViewportChanged += h, h => pane.Diff.ViewportChanged -= h);
            Inject(id, name, () => _input!.Click(next));
            var shown = await moved.WaitAsync(StepTimeout);
            Emit("ack", id, shown);
            Emit("first", id, shown);
            Emit("done", id, shown);
            await Settle(150);
        }
    }

    private async Task ThumbJumpsAsync(Control diff, int count)
    {
        var view = (Controls.DiffView)diff;
        var random = new Random(4242);
        var sampler = new FrameSampler(_window);
        sampler.Start();
        var jumps = new List<double>();
        for (var jump = 0; jump < count; jump++)
        {
            var half = (diff.Bounds.Height - 40) / 2;
            var y = 12 + (jump % 2 == 0 ? half : 0) + random.NextDouble() * (half - 24);
            var id = PerfTrace.NextActionId();
            var moved = Presented(h => view.ViewportChanged += h, h => view.ViewportChanged -= h);
            var start = Inject(id, "largeDiff.thumbJump", () => _input!.Click(diff, diff.Bounds.Width - 6, y));
            var shown = await moved.WaitAsync(StepTimeout);
            Emit("ack", id, shown);
            Emit("done", id, shown);
            jumps.Add(shown.Utc - start);
            await Settle(60);
        }
        WriteFrames("thumb", sampler.Stop(), jumps);
    }

    // ------------------------------------------------------------------ search (R32 pairing)

    private async Task HistorySearchAsync()
    {
        await WaitQuietAsync();
        await EnterHistoryAsync("history.enter");
        var history = _window.Controller.History;
        var commits = history.Commits.ToArray();
        if (commits.Length == 0)
            throw new InvalidOperationException("search: no commits");
        var idQuery = PerfTrace.Option("searchId") ?? commits[Math.Min(3, commits.Length - 1)].Commit.Id[..10];
        var messageQuery = PerfTrace.Option("searchMessage") ?? Words(commits[Math.Min(1, commits.Length - 1)].Subject);
        for (var round = 0; round < OptInt("repeat", 2); round++)
        {
            await RunSearchAsync("search.id", idQuery, idQuery);
            await ClearSearchAsync();
            await RunSearchAsync("search.message", messageQuery, null);
            await ClearSearchAsync();
        }
        if (PerfTrace.Option("searchAbsent") is not { } absent)
            return;
        var cancel = _window.StatusBar.FindControl<Button>("CancelButton")!;
        for (var round = 0; round < OptInt("cancelRepeat", 3); round++)
        {
            if (await StartLongSearchAsync($"{absent}{round}a"))
            {
                var id = PerfTrace.NextActionId();
                var operation = _window.Shell.Operations.Current;
                var acked = Presented(h => _window.Shell.Operations.StateChanged += h, h => _window.Shell.Operations.StateChanged -= h);
                Inject(id, "search.cancel", () => _input!.Click(cancel));
                Emit("ack", id, await acked.WaitAsync(StepTimeout));
                var done = await WaitStateAsync(() => !history.IsSearching && !history.IsLoadingCommits);
                Emit("done", id, done);
                PerfTrace.Write("note", w =>
                {
                    w.WriteString("summary", history.Summary);
                    w.WriteBoolean("acknowledged", operation?.Text == "Cancelling…" || operation?.IsRunning == false);
                });
                await WaitQuietAsync();
            }
            await ClearSearchAsync();
            if (await StartLongSearchAsync($"{absent}{round}b"))
            {
                await SwitchAndMeasureAsync("search.switchAway", _window.ChangesTab, _window.ChangesComparison);
                await WaitQuietAsync();
                PerfTrace.Write("note", w => w.WriteBoolean("searchStopped", !history.IsSearching));
            }
            await ClearSearchAsync();
            if (_window.Controller.View != WorkspaceView.History)
                await EnterHistoryAsync("search.reloadHistory");
        }
    }

    private static string Words(string subject)
    {
        var words = new string(subject.Select(ch => char.IsLetter(ch) ? ch : ' ').ToArray())
            .Split(' ', StringSplitOptions.RemoveEmptyEntries).Where(word => word.Length >= 5).ToArray();
        return words.Length == 0 ? "Update" : words.OrderByDescending(word => word.Length).First();
    }

    private async Task RunSearchAsync(string name, string query, string? expectIdPrefix)
    {
        var history = _window.Controller.History;
        var box = _window.Sidebar.History.Search;
        box.Text = query;
        box.Focus(NavigationMethod.Tab);
        await Settle(50);
        var id = PerfTrace.NextActionId();
        var ack = Presented<System.ComponentModel.PropertyChangedEventArgs>(
            h => history.PropertyChanged += (_, e) => { if (e.PropertyName == nameof(HistoryWorkflow.Summary)) h(e); }, _ => { });
        var first = Presented(h => history.SearchResultsApplied += h, h => history.SearchResultsApplied -= h);
        Inject(id, name, () => PressKey(VkReturn));
        Emit("ack", id, await ack.WaitAsync(StepTimeout));
        var firstOrEmpty = await Task.WhenAny(first, WaitStateAsync(() => !history.IsLoadingCommits));
        var shown = await firstOrEmpty.WaitAsync(StepTimeout);
        if (expectIdPrefix != null && !(history.Commits.FirstOrDefault()?.Commit.Id.StartsWith(expectIdPrefix, StringComparison.OrdinalIgnoreCase) ?? false))
            PerfTrace.Write("error", w => w.WriteString("what", $"{name}: the first result is not {expectIdPrefix}"));
        Emit("first", id, shown);
        var done = await WaitStateAsync(() => !history.IsLoadingCommits && !history.IsSearching);
        Emit("done", id, done);
        PerfTrace.Write("note", w =>
        {
            w.WriteString("query", query);
            w.WriteNumber("results", history.Commits.Count);
            w.WriteString("summary", history.Summary);
        });
        await WaitQuietAsync();
    }

    private async Task ClearSearchAsync()
    {
        var history = _window.Controller.History;
        if (!history.HasSearchText && !history.IsSearchActive)
            return;
        history.ClearSearch();
        await WaitQuietAsync();
    }

    /// <summary>Starts a search that walks the whole history; true once it has run for cancelAfterMs and still runs.</summary>
    private async Task<bool> StartLongSearchAsync(string query)
    {
        var history = _window.Controller.History;
        if (_window.Controller.View != WorkspaceView.History)
            await EnterHistoryAsync("search.reloadHistory");
        var box = _window.Sidebar.History.Search;
        box.Text = query;
        box.Focus(NavigationMethod.Tab);
        await Settle(50);
        PressKey(VkReturn);
        var started = System.Diagnostics.Stopwatch.GetTimestamp();
        while (!(history.IsSearching && _window.Shell.Operations.IsProgressVisible) &&
               System.Diagnostics.Stopwatch.GetElapsedTime(started).TotalSeconds < 10)
            await Task.Delay(10);
        await Task.Delay(OptInt("cancelAfterMs", 400));
        if (!history.IsSearching)
        {
            PerfTrace.Write("error", w => w.WriteString("what", "long search finished before it could be cancelled: " + query));
            return false;
        }
        return true;
    }

    // ------------------------------------------------------------------ keyboard injection (Win32 messages)

    private const int VkReturn = 0x0D;

    [DllImport("user32.dll")]
    private static extern bool PostMessageW(nint hwnd, uint message, nint wParam, nint lParam);

    [DllImport("user32.dll")]
    private static extern uint MapVirtualKeyW(uint code, uint mapType);

    /// <summary>Posts WM_KEYDOWN/WM_KEYUP to the window, so the key goes through Avalonia's own keyboard input.</summary>
    private void PressKey(int virtualKey)
    {
        if (!OperatingSystem.IsWindows() || _window.TryGetPlatformHandle()?.Handle is not { } hwnd || hwnd == 0)
            throw new PlatformNotSupportedException("Key injection is implemented for Windows.");
        var scan = (nint)MapVirtualKeyW((uint)virtualKey, 0);
        PostMessageW(hwnd, 0x0100, virtualKey, 1 | (scan << 16));
        PostMessageW(hwnd, 0x0101, virtualKey, 1 | (scan << 16) | unchecked((nint)0xC0000000L));
    }
}
