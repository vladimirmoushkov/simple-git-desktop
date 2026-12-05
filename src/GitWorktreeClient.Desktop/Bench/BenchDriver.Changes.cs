using GitWorktreeClient.Workspace.Comparison;
using GitWorktreeClient.Workspace.Diagnostics;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Desktop.Bench;

/// <summary>Changes feature scenarios. Owner: changes feature.</summary>
internal sealed partial class BenchDriver
{
    /// <summary>
    /// <c>refresh-unchanged</c> (alias <c>refresh</c>, R32's scenario name, so a paired run compares the same action):
    /// F5 with the auto-selected Changes diff scrolled, on a checkout that does not change. Per round:
    /// <c>action</c> = F5 injected as a window key message; <c>ack</c> = the first presented frame after the refresh
    /// started (nothing visible changes in it unless the read takes 150 ms); <c>done</c> = the status was re-read and
    /// applied and the shown comparison revalidated, at the state time with <c>noFrame: true</c> when nothing visible
    /// changed (else the next presented frame). Outcomes: <c>listsKept</c>, <c>selectionKept</c>, <c>documentKept</c>,
    /// <c>viewportKept</c>. Option <c>repeat</c> (5).
    /// </summary>
    private async Task RefreshUnchangedAsync()
    {
        var repeat = int.TryParse(PerfTrace.Option("repeat"), out var count) && count > 0 ? count : 5;
        var controller = _window.Controller;
        var changes = controller.Changes;
        var pane = _window.ChangesComparison;
        await WaitIdleAsync(pane);
        if (changes.Selected == null)
            PerfTrace.Write("note", w => w.WriteString("text", "no file selected: the refresh revalidates no comparison"));
        // Scroll the diff a third of the way, as R32's scenario does, so a lost viewport would show.
        pane.Diff.ScrollTo(Math.Max(0, pane.Diff.ExtentHeight / 3));
        await Settle(400);

        for (var round = 0; round < repeat; round++)
        {
            var id = PerfTrace.NextActionId();
            var lists = (changes.Unstaged, changes.Staged);
            var selection = changes.Selection;
            var document = changes.Comparison.Document;
            var offset = (pane.Diff.VerticalOffset, pane.Diff.HorizontalOffset);
            var ack = Presented(h => _window.Shell.Operations.StateChanged += h, h => _window.Shell.Operations.StateChanged -= h);
            var refreshed = Signal(h => controller.Refreshed += h, h => controller.Refreshed -= h);
            var revalidated = changes.Selected != null
                ? Signal<ComparisonDocument?>(h => changes.Comparison.Presented += h, h => changes.Comparison.Presented -= h)
                : Task.FromResult(true);
            Inject(id, "refresh", () => _input!.FunctionKey(5));
            Emit("ack", id, await ack.WaitAsync(StepTimeout));
            await refreshed.WaitAsync(StepTimeout);
            await revalidated.WaitAsync(StepTimeout);
            while (_window.Shell.Operations.IsBusy)
                await Task.Delay(2);
            var state = PerfTrace.UtcNow();
            var listsKept = ReferenceEquals(lists.Unstaged, changes.Unstaged) && ReferenceEquals(lists.Staged, changes.Staged);
            var selectionKept = selection.Equals(changes.Selection);
            var documentKept = ReferenceEquals(document, changes.Comparison.Document);
            var viewportKept = offset == (pane.Diff.VerticalOffset, pane.Diff.HorizontalOffset);
            var unchanged = listsKept && selectionKept && documentKept && viewportKept;
            var frame = unchanged ? default : await FrameProbe.NextPresentedAsync(_window);
            PerfTrace.Write("done", w =>
            {
                w.WriteNumber("id", id);
                if (unchanged)
                    w.WriteBoolean("noFrame", true);
                w.WriteBoolean("listsKept", listsKept);
                w.WriteBoolean("selectionKept", selectionKept);
                w.WriteBoolean("documentKept", documentKept);
                w.WriteBoolean("viewportKept", viewportKept);
            }, unchanged ? state : frame.Utc);
            await Settle(500);
        }
    }

    private static Task<bool> Signal<T>(Action<Action<T>> add, Action<Action<T>> remove)
    {
        var completion = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        Action<T>? handler = null;
        handler = _ =>
        {
            remove(handler!);
            completion.TrySetResult(true);
        };
        add(handler);
        return completion.Task;
    }
}
