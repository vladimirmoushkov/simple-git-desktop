using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text.Json;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;

namespace SimpleGit.WpfProbe;

/// <summary>
/// Scenario scripts. Every scenario starts with the cold-launch milestones (window, usable, first automatic diff)
/// and then drives the app by control name. Waits between actions use Session.Quiet so each action starts from a
/// settled app. Action names become milestone prefixes in results (e.g. "history.enter.first").
/// </summary>
internal static class Scenarios
{
    private static double Timeout => OptInt("timeoutMs", 120_000);

    public static async Task Run(string scenario, Session s, R32App app)
    {
        await Startup(s);
        switch (scenario)
        {
            case "cold-launch": await s.Quiet(); Probe.EmitMemory("settled"); break;
            case "history": await History(s, app); break;
            case "tabs": await Tabs(s, app); break;
            case "refresh": await Refresh(s, app); break;
            case "select-file": await SelectFiles(s, app); break;
            case "select-commit": await SelectCommits(s, app); break;
            case "search": await Search(s, app); break;
            case "large-diff": await LargeDiff(s, app); break;
            case "worktree-switch": await WorktreeSwitch(s, app); break;
            case "repo-switch": await RepoSwitch(s, app); break;
            case "writes": await Writes(s, app); break;
            default: throw new ArgumentException("Unknown scenario " + scenario);
        }
        await s.Quiet(200, 30_000);
    }

    // ------------------------------------------------------------------ options

    private static string Opt(string key, string fallback) =>
        Probe.Options.TryGetValue(key, out var value) && value.Length > 0 ? value : fallback;

    private static string? Opt(string key) => Probe.Options.TryGetValue(key, out var value) && value.Length > 0 ? value : null;

    private static int OptInt(string key, int fallback) => int.TryParse(Opt(key), out var value) ? value : fallback;

    // ------------------------------------------------------------------ shared steps

    private static async Task Startup(Session s)
    {
        await Wait(Probe.Usable.Task, OptInt("startupTimeoutMs", 300_000), "usable");
        await Wait(Probe.StartupDone, OptInt("startupTimeoutMs", 300_000), "startup diff");
    }

    private static async Task Wait(Task task, double ms, string what)
    {
        if (await Task.WhenAny(task, Task.Delay(TimeSpan.FromMilliseconds(ms))) != task)
            Trace.Error("timeout waiting for " + what);
    }

    private static Task<ActResult> EnterHistory(Session s, R32App app, string name) => s.Act(new ActSpec
    {
        Name = name,
        Inject = () => Input.SelectTab(app.Tabs, app.HistoryTab),
        Ack = () => app.HistoryTab.IsSelected,
        First = () => R32App.RowRendered(app.CommitList),
        Marks =
        [
            ("file", () => R32App.RowRendered(app.CommitFiles)),
            ("diff", () => R32App.DiffShown(app.HistoryPatch)),
            ("content", () => R32App.RowRendered(app.CommitList) && R32App.RowRendered(app.CommitFiles) && R32App.DiffShown(app.HistoryPatch)),
        ],
        Done = () => app.HistoryTab.IsSelected && app.Idle(),
        DoneFields = w =>
        {
            w.WriteNumber("commits", app.CommitList.Items.Count);
            w.WriteNumber("files", app.CommitFiles.Items.Count);
            w.WriteNumber("rows", R32App.DisplayedRows(app.HistoryPatch));
        },
        TimeoutMs = Timeout,
    });

    private static Task<ActResult> EnterChanges(Session s, R32App app, string name) => s.Act(new ActSpec
    {
        Name = name,
        Inject = () => Input.SelectTab(app.Tabs, app.ChangesTab),
        Ack = () => app.ChangesTab.IsSelected,
        First = () => HasSelectedChange(app) ? R32App.DiffShown(app.ChangesPatch) : R32App.RowRendered(app.Unstaged) || R32App.RowRendered(app.Staged),
        Done = () => app.ChangesTab.IsSelected && app.Idle(),
        DoneFields = w => w.WriteNumber("rows", R32App.DisplayedRows(app.ChangesPatch)),
        TimeoutMs = Timeout,
    });

    private static bool HasSelectedChange(R32App app) => app.Unstaged.SelectedItem != null || app.Staged.SelectedItem != null;

    private static string? CommitId(object? commit) => Reflect.Text(commit, "Id");
    private static string Subject(object? commit) => Reflect.Text(commit, "Subject") ?? "";

    private static bool SamePath(string? a, string? b)
    {
        static string Clean(string p) => Path.TrimEndingDirectorySeparator(p.Replace('/', '\\'));
        return a != null && b != null && string.Equals(Clean(a), Clean(b), StringComparison.OrdinalIgnoreCase);
    }

    private static object? Call(object target, string method, params object[] args) =>
        target.GetType().GetMethod(method, args.Select(a => a.GetType()).ToArray())?.Invoke(target, args);

    private static double Num(object? target, string property) => Reflect.Prop(target, property) is double value ? value : 0;

    // ------------------------------------------------------------------ scenarios

    private static async Task History(Session s, R32App app)
    {
        await s.Quiet();
        var cycles = OptInt("cycles", 3);
        for (var cycle = 0; cycle < cycles; cycle++)
        {
            await EnterHistory(s, app, cycle == 0 ? "history.enter" : "history.reenter");
            await s.Quiet();
            await EnterChanges(s, app, "history.toChanges");
            await s.Quiet();
        }
    }

    private static async Task Tabs(Session s, R32App app)
    {
        await s.Quiet();
        await EnterHistory(s, app, "tab.toHistory.first");
        await s.Quiet();
        var rounds = OptInt("rounds", 5);
        for (var round = 0; round < rounds; round++)
        {
            await EnterChanges(s, app, "tab.toChanges");
            await s.Quiet();
            await EnterHistory(s, app, "tab.toHistory");
            await s.Quiet();
        }
        // Rapid alternation without waiting for loads (120 ms between inputs).
        for (var i = 0; i < OptInt("rapid", 10); i++)
        {
            var tab = i % 2 == 0 ? app.ChangesTab : app.HistoryTab;
            await s.Act(new ActSpec
            {
                Name = "tab.rapid",
                Inject = () => Input.SelectTab(app.Tabs, tab),
                Ack = () => tab.IsSelected,
                TimeoutMs = 10_000,
            });
            await Task.Delay(120);
        }
        await s.Quiet();
    }

    private static async Task Refresh(Session s, R32App app)
    {
        await s.Quiet();
        if (!app.ChangesTab.IsSelected)
        {
            await EnterChanges(s, app, "refresh.prepare");
            await s.Quiet();
        }
        for (var i = 0; i < OptInt("repeat", 5); i++)
        {
            var view = app.ChangesPatch;
            var editor = R32App.Editor(view);
            if (view == null || editor == null || !R32App.DiffShown(view))
            {
                Trace.Error("refresh: no Changes diff is open");
                return;
            }
            var range = Num(editor, "ExtentHeight") - Num(editor, "ViewportHeight");
            if (range > 0)
            {
                Call(editor, "ScrollToVerticalOffset", Math.Min(range, Math.Max(40, range / 3)));
                await s.Frame();
                await Task.Delay(50);
            }
            var offsetBefore = Num(editor, "VerticalOffset");
            var selectedBefore = R32App.ItemPath(app.Unstaged.SelectedItem ?? app.Staged.SelectedItem);
            var pageBefore = R32App.DisplayedPage(view);
            var cleared = false;
            var watch = s.Monitor.When(() =>
            {
                if (!R32App.DiffShown(app.ChangesPatch))
                    cleared = true;
                return false;
            }, needsFrame: true);
            await s.Act(new ActSpec
            {
                Name = "refresh",
                Inject = () => Input.Key(app.Window, Key.F5),
                Started = () => app.RefreshRead != null,
                Marks = [("status", () => app.RefreshRead == null)],
                Done = () => app.Idle(),
                DoneFields = w =>
                {
                    var editorNow = R32App.Editor(app.ChangesPatch);
                    var offsetAfter = Num(editorNow, "VerticalOffset");
                    w.WriteNumber("offsetBefore", Math.Round(offsetBefore, 1));
                    w.WriteNumber("offsetAfter", Math.Round(offsetAfter, 1));
                    w.WriteBoolean("viewportKept", ReferenceEquals(editorNow, editor) && Math.Abs(offsetAfter - offsetBefore) < 1);
                    w.WriteBoolean("selectionKept", R32App.ItemPath(app.Unstaged.SelectedItem ?? app.Staged.SelectedItem) == selectedBefore);
                    w.WriteBoolean("diffKept", R32App.DiffShown(app.ChangesPatch));
                    w.WriteBoolean("pageReplaced", !ReferenceEquals(R32App.DisplayedPage(app.ChangesPatch), pageBefore));
                    w.WriteBoolean("surfaceCleared", cleared);
                },
                TimeoutMs = Timeout,
            });
            s.Monitor.Cancel(watch);
            await s.Quiet();
        }
    }

    private static async Task SelectFiles(Session s, R32App app)
    {
        await s.Quiet();
        if (!app.ChangesTab.IsSelected)
        {
            await EnterChanges(s, app, "changes.prepare");
            await s.Quiet();
        }
        var list = app.Unstaged.Items.Count > 0 ? app.Unstaged : app.Staged;
        var selected = list.SelectedIndex;
        var order = Enumerable.Range(0, list.Items.Count).Reverse()
            .Where(i => i != selected && i != selected + 1).Take(OptInt("files", 6)).ToArray();
        foreach (var index in order)
            await SelectFile(s, app, list, list.Items[index]!, "changes.selectFile", app.ChangesPatch);

        await EnterHistory(s, app, "history.enter");
        await s.Quiet();
        if (Opt("historyCommitSubject") is { } subject && FindCommit(app, subject) is { } commit)
        {
            await SelectCommit(s, app, commit, "history.selectCommit");
            await s.Quiet();
        }
        var files = app.CommitFiles;
        var max = Math.Min(files.Items.Count - 1, OptInt("historyFiles", 8) + 1);
        for (var index = max; index >= 2; index--)
            await SelectFile(s, app, files, files.Items[index]!, "history.selectFile", null);
    }

    private static async Task SelectFile(Session s, R32App app, ListBox list, object item, string name, FrameworkElement? fixedView)
    {
        var path = R32App.ItemPath(item);
        if (ReferenceEquals(list.SelectedItem, item) && list.SelectedItems.Count == 1)
            return; // already showing; selecting again produces no input response to measure
        FrameworkElement? View() => fixedView ?? (ReferenceEquals(list, app.CommitFiles) ? app.HistoryPatch : app.ChangesPatch);
        await s.Act(new ActSpec
        {
            Name = name,
            Inject = () => Input.SelectItem(list, item),
            Ack = () => ReferenceEquals(list.SelectedItem, item),
            First = () => R32App.DiffShown(View(), path),
            Done = () => R32App.DiffDone(View(), path) && app.Idle(),
            DoneFields = w =>
            {
                w.WriteString("path", path);
                w.WriteNumber("rows", R32App.DisplayedRows(View()));
                w.WriteString("status", R32App.PatchStatus(View()));
            },
            TimeoutMs = Timeout,
        });
        await s.Quiet();
    }

    private static object? FindCommit(R32App app, string subjectPrefix) =>
        app.CommitList.Items.Cast<object>().FirstOrDefault(c => Subject(c).StartsWith(subjectPrefix, StringComparison.Ordinal));

    private static Task<ActResult> SelectCommit(Session s, R32App app, object commit, string name) => s.Act(new ActSpec
    {
        Name = name,
        Inject = () => Input.SelectItem(app.CommitList, commit),
        Ack = () => ReferenceEquals(app.CommitList.SelectedItem, commit),
        First = () => R32App.RowRendered(app.CommitFiles),
        Marks = [("diff", () => R32App.DiffShown(app.HistoryPatch))],
        Done = () => app.Idle(),
        DoneFields = w =>
        {
            w.WriteString("commit", CommitId(commit));
            w.WriteString("subject", Subject(commit));
            w.WriteNumber("files", app.CommitFiles.Items.Count);
            w.WriteNumber("rows", R32App.DisplayedRows(app.HistoryPatch));
            w.WriteString("status", R32App.PatchStatus(app.HistoryPatch));
        },
        TimeoutMs = Timeout,
    });

    private static async Task SelectCommits(Session s, R32App app)
    {
        await s.Quiet();
        await EnterHistory(s, app, "history.enter");
        await s.Quiet();
        var count = Math.Min(app.CommitList.Items.Count - 1, OptInt("commits", 6));
        for (var index = count; index >= 1; index--)
        {
            await SelectCommit(s, app, app.CommitList.Items[index]!, "history.selectCommit");
            await s.Quiet();
        }
    }

    private static async Task Search(Session s, R32App app)
    {
        await s.Quiet();
        await EnterHistory(s, app, "history.enter");
        await s.Quiet();
        var commits = app.CommitList.Items.Cast<object>().ToList();
        if (commits.Count == 0)
        {
            Trace.Error("search: no commits");
            return;
        }
        var idQuery = Opt("searchId") ?? CommitId(commits[Math.Min(3, commits.Count - 1)])![..10];
        var messageQuery = Opt("searchMessage") ?? Words(Subject(commits[Math.Min(1, commits.Count - 1)]));
        for (var i = 0; i < OptInt("repeat", 2); i++)
        {
            await RunSearch(s, app, "search.id", idQuery, idQuery);
            await ClearSearch(s, app);
            await RunSearch(s, app, "search.message", messageQuery, null);
            await ClearSearch(s, app);
        }
        if (Opt("searchAbsent") is not { } absent)
            return;
        for (var i = 0; i < OptInt("cancelRepeat", 3); i++)
        {
            if (await StartLongSearch(s, app, $"{absent}{i}a"))
            {
                await s.Act(new ActSpec
                {
                    Name = "search.cancel",
                    Inject = () => Input.Invoke(app.CancelOperationButton),
                    Ack = () => !app.OperationProgress.IsVisible || app.HistorySummary.Text.Contains("cancelled", StringComparison.OrdinalIgnoreCase),
                    Started = () => !app.HistoryPaging,
                    Done = () => app.HistoryStart == null && !app.HistoryPaging && app.Idle(),
                    DoneFields = w => w.WriteString("summary", app.HistorySummary.Text),
                    TimeoutMs = Timeout,
                });
                await s.Quiet();
            }
            await ClearSearch(s, app);
            if (await StartLongSearch(s, app, $"{absent}{i}b"))
            {
                await EnterChanges(s, app, "search.switchAway");
                await s.Quiet();
            }
            // Clear the query while History is hidden, then reload History (not a timed "return" case).
            await ClearSearch(s, app);
            if (!app.HistoryTab.IsSelected)
            {
                await EnterHistory(s, app, "search.reloadHistory");
                await s.Quiet();
            }
        }
    }

    private static string Words(string subject)
    {
        var words = new string(subject.Select(ch => char.IsLetter(ch) ? ch : ' ').ToArray())
            .Split(' ', StringSplitOptions.RemoveEmptyEntries).Where(w => w.Length >= 5).ToArray();
        return words.Length == 0 ? "Update" : words.OrderByDescending(w => w.Length).First();
    }

    private static async Task RunSearch(Session s, R32App app, string name, string query, string? expectIdPrefix)
    {
        var summaryBefore = app.HistorySummary.Text;
        Input.SetText(app.HistorySearch, query);
        await s.Act(new ActSpec
        {
            Name = name,
            Inject = () => Input.Key(app.HistorySearch, Key.Enter),
            Ack = () => app.HistorySummary.Text != summaryBefore,
            Started = () => app.HistoryPaging || app.HistoryStart != null,
            First = () => R32App.RowRendered(app.CommitList) &&
                          (expectIdPrefix == null || CommitId(app.CommitList.Items[0])?.StartsWith(expectIdPrefix, StringComparison.OrdinalIgnoreCase) == true),
            Done = () => !app.HistoryPaging && app.HistoryStart == null && app.Idle(),
            DoneFields = w =>
            {
                w.WriteString("query", query);
                w.WriteNumber("results", app.CommitList.Items.Count);
                w.WriteString("summary", app.HistorySummary.Text);
            },
            TimeoutMs = Timeout,
        });
        await s.Quiet();
    }

    private static async Task ClearSearch(Session s, R32App app)
    {
        if (app.HistorySearch.Text.Length == 0 && !app.HistorySummary.Text.Contains("cancelled", StringComparison.OrdinalIgnoreCase))
            return;
        Input.SetText(app.HistorySearch, "");
        Input.Key(app.HistorySearch, Key.Enter);
        await s.Quiet();
    }

    /// <summary>Starts a search that walks the whole history; returns once the Cancel button is visible.</summary>
    private static async Task<bool> StartLongSearch(Session s, R32App app, string query)
    {
        if (!app.HistoryTab.IsSelected)
        {
            await EnterHistory(s, app, "search.reloadHistory");
            await s.Quiet();
        }
        Input.SetText(app.HistorySearch, query);
        Input.Key(app.HistorySearch, Key.Enter);
        if (!await s.WaitState(() => app.CancelOperationButton.IsVisible && app.HistoryPaging, 10_000, "search progress"))
            return false;
        await Task.Delay(OptInt("cancelAfterMs", 400));
        if (!app.HistoryPaging)
        {
            Trace.Error("long search finished before it could be cancelled: " + query);
            return false;
        }
        return true;
    }

    private static async Task LargeDiff(Session s, R32App app)
    {
        await s.Quiet();
        await EnterHistory(s, app, "history.enter");
        await s.Quiet();
        await DiffCase(s, app, "largeDiff", Opt("largeSubject", "bench: rewrite 60k-line file"), vertical: OptInt("scrollSteps", 25),
            horizontal: 0, pages: OptInt("pages", 6));
        await DiffCase(s, app, "longLines", Opt("longSubject", "bench: edit long-line file"), vertical: 0,
            horizontal: OptInt("hscrollSteps", 12), pages: 0);
        await DiffCase(s, app, "wideCommit", Opt("wideSubject", "bench: wide change of"), vertical: 0, horizontal: 0, pages: 0);
    }

    private static async Task DiffCase(Session s, R32App app, string name, string subject, int vertical, int horizontal, int pages)
    {
        if (FindCommit(app, subject) is not { } commit)
        {
            Trace.Error($"{name}: no commit with subject '{subject}' on the first History page");
            return;
        }
        await SelectCommit(s, app, commit, name + ".select");
        await s.Quiet();
        var view = app.HistoryPatch;
        var editor = R32App.Editor(view);
        if (view == null || editor == null)
            return;
        await Scroll(s, editor, name + ".scroll", vertical, "VerticalOffset", "ExtentHeight", "ViewportHeight", "ScrollToVerticalOffset");
        await Scroll(s, editor, name + ".hscroll", horizontal, "HorizontalOffset", "ExtentWidth", "ViewportWidth", "ScrollToHorizontalOffset");
        var next = view.FindName("NextPatch") as Button;
        for (var page = 0; page < pages && next is { IsEnabled: true }; page++)
        {
            var pageBefore = R32App.DisplayedPage(view);
            var offsetBefore = Num(editor, "VerticalOffset");
            bool Moved() => !ReferenceEquals(R32App.DisplayedPage(view), pageBefore) || Math.Abs(Num(editor, "VerticalOffset") - offsetBefore) >= 1;
            await s.Act(new ActSpec
            {
                Name = name + ".nextChange",
                Inject = () => Input.Invoke(next),
                Ack = () => Moved() || R32App.PatchStatus(view) == "Finding change…",
                Started = () => Moved() || Reflect.Field(view, "_reading") is true,
                First = () => Moved() && R32App.DiffShown(view),
                Done = () => Moved() && R32App.DiffDone(view),
                DoneFields = w =>
                {
                    w.WriteString("status", R32App.PatchStatus(view));
                    w.WriteNumber("rows", R32App.DisplayedRows(view));
                },
                TimeoutMs = Timeout,
            });
            await s.Quiet(150);
        }
    }

    private static async Task Scroll(Session s, FrameworkElement editor, string name, int steps, string offsetProperty,
        string extentProperty, string viewportProperty, string method)
    {
        var range = Num(editor, extentProperty) - Num(editor, viewportProperty);
        if (steps <= 0 || range <= 1)
            return;
        for (var step = 1; step <= steps; step++)
        {
            var target = range * step / steps;
            await s.Act(new ActSpec
            {
                Name = name,
                Inject = () => { Call(editor, method, target); return "programmatic:" + method; },
                Ack = () => Math.Abs(Num(editor, offsetProperty) - target) < 2,
                TimeoutMs = 10_000,
            });
        }
        await s.Quiet(150);
    }

    private static async Task WorktreeSwitch(Session s, R32App app)
    {
        await s.Quiet();
        var origin = app.CommandDirectory;
        var trees = app.WorktreePicker.Items.Cast<object>()
            .Where(t => Reflect.Prop(t, "IsBare") is not true && Reflect.Prop(t, "IsPrunable") is not true &&
                        !SamePath(Reflect.Text(t, "Path"), origin))
            .Take(OptInt("worktrees", 5)).ToList();
        if (trees.Count == 0)
        {
            Trace.Error("worktree-switch: no other worktrees");
            return;
        }
        var originTree = app.WorktreePicker.Items.Cast<object>().FirstOrDefault(t => SamePath(Reflect.Text(t, "Path"), origin));
        for (var round = 0; round < OptInt("rounds", 1); round++)
        {
            foreach (var tree in originTree == null ? trees : trees.Append(originTree))
            {
                var path = Reflect.Text(tree, "Path");
                // Items are rebound after every open; select the equivalent instance from the open drop-down.
                var item = await OpenComboBox(s, app.WorktreePicker, t => SamePath(Reflect.Text(t, "Path"), path));
                if (item == null)
                    return;
                await OpenCheckout(s, app, "worktree.switch", path!, () => Input.PickFromOpenComboBox(app.WorktreePicker, item),
                    () => ReferenceEquals(app.WorktreePicker.SelectedItem, item) && !app.WorktreePicker.IsDropDownOpen);
            }
        }
    }

    /// <summary>Opens the drop-down (not timed) and returns the matching item once its row is realized.</summary>
    private static async Task<object?> OpenComboBox(Session s, ComboBox combo, Func<object, bool> match)
    {
        Input.Expand(combo);
        object? item = null;
        if (!await s.WaitState(() => (item = combo.Items.Cast<object>().FirstOrDefault(match)) != null &&
                                     combo.ItemContainerGenerator.ContainerFromItem(item) is FrameworkElement { IsVisible: true }, 5000, "drop-down item"))
        {
            Trace.Error($"{combo.Name}: item not available in the drop-down");
            combo.IsDropDownOpen = false;
            return null;
        }
        await s.Frame();
        await Task.Delay(100);
        return item;
    }

    private static async Task OpenCheckout(Session s, R32App app, string name, string path, Func<string> inject, Func<bool> ack)
    {
        var statusBefore = app.Status;
        await s.Act(new ActSpec
        {
            Name = name,
            Inject = inject,
            Ack = ack,
            Started = () => app.OpenRead != null || SamePath(app.CommandDirectory, path),
            First = () => SamePath(app.CommandDirectory, path) && app.Status != null && !ReferenceEquals(app.Status, statusBefore) &&
                          app.OpenRead == null && (R32App.RowRendered(app.Unstaged) || R32App.RowRendered(app.Staged) ||
                                                   app.Unstaged.Items.Count + app.Staged.Items.Count == 0 && app.Tabs.IsVisible),
            Marks = [("diff", () => SamePath(app.CommandDirectory, path) && R32App.DiffShown(app.VisiblePatch))],
            Done = () => SamePath(app.CommandDirectory, path) && app.Idle(),
            DoneFields = w =>
            {
                w.WriteString("path", path);
                w.WriteNumber("unstaged", app.Unstaged.Items.Count);
                w.WriteNumber("staged", app.Staged.Items.Count);
                w.WriteString("footer", app.FooterText.Text);
            },
            TimeoutMs = Timeout,
        });
        await s.Quiet();
    }

    private static async Task RepoSwitch(Session s, R32App app)
    {
        await s.Quiet();
        var origin = app.CommandDirectory!;
        var other = Opt("otherRepo") ?? throw new ArgumentException("repo-switch needs --set otherRepo=<checkout>");
        for (var round = 0; round < OptInt("repeat", 3); round++)
        {
            foreach (var target in new[] { other, origin })
            {
                Input.Invoke(app.RepositoryPicker);
                if (!await s.WaitState(() => app.RepositoriesFlyout.IsVisible, 5000, "repository list"))
                    return;
                await s.Frame();
                var entry = app.RepositoriesList.Items.Cast<object>().FirstOrDefault(e =>
                    SamePath(Reflect.Text(e, "CheckoutPath"), target) || SamePath(Reflect.Text(e, "MainPath"), target));
                if (entry == null || FindButton(app.RepositoriesList.ItemContainerGenerator.ContainerFromItem(entry) as DependencyObject) is not { } button)
                {
                    Trace.Error("repo-switch: no registered entry for " + target);
                    return;
                }
                await OpenCheckout(s, app, "repo.switch", target, () => Input.Invoke(button), () => !app.RepositoriesFlyout.IsVisible);
            }
        }
    }

    private static Button? FindButton(DependencyObject? root)
    {
        if (root == null)
            return null;
        for (var i = 0; i < VisualTreeHelper.GetChildrenCount(root); i++)
        {
            var child = VisualTreeHelper.GetChild(root, i);
            if (child is Button button)
                return button;
            if (FindButton(child) is { } found)
                return found;
        }
        return null;
    }

    private static async Task Writes(Session s, R32App app)
    {
        await s.Quiet();
        if (!app.ChangesTab.IsSelected)
        {
            await EnterChanges(s, app, "writes.prepare");
            await s.Quiet();
        }
        string Footer() => app.FooterText.Text;
        bool Ok() => !app.DetailsButton.IsVisible;
        Action<Utf8JsonWriter> Outcome() => w => { w.WriteBoolean("ok", Ok()); w.WriteString("footer", Footer()); };

        // Stage a modified tracked file, then unstage it again.
        var modified = app.Unstaged.Items.Cast<object>().FirstOrDefault(c => Reflect.Prop(c, "IsUntracked") is false);
        if (modified == null)
        {
            Trace.Error("writes: no modified tracked file");
            return;
        }
        var path = R32App.ItemPath(modified)!;
        await SelectFile(s, app, app.Unstaged, modified, "writes.selectUnstaged", app.ChangesPatch);
        await s.Act(new ActSpec
        {
            Name = "write.stage",
            Inject = () => Input.Click(app.StageSelectedItem),
            Ack = () => Footer().StartsWith("Staging", StringComparison.Ordinal),
            Started = () => app.Writing,
            First = () => app.Staged.Items.Cast<object>().FirstOrDefault(c => R32App.ItemPath(c) == path) is { } row && R32App.ItemRendered(app.Staged, row),
            Done = () => !app.Writing && app.Idle(),
            DoneFields = Outcome(),
            TimeoutMs = Timeout,
        });
        await s.Quiet();

        if (app.Staged.Items.Cast<object>().FirstOrDefault(c => R32App.ItemPath(c) == path) is { } staged)
        {
            await SelectFile(s, app, app.Staged, staged, "writes.selectStaged", app.ChangesPatch);
            await s.Act(new ActSpec
            {
                Name = "write.unstage",
                Inject = () => Input.Click(app.UnstageSelectedItem),
                Ack = () => Footer().StartsWith("Unstaging", StringComparison.Ordinal),
                Started = () => app.Writing,
                First = () => app.Unstaged.Items.Cast<object>().FirstOrDefault(c => R32App.ItemPath(c) == path) is { } row && R32App.ItemRendered(app.Unstaged, row),
                Done = () => !app.Writing && app.Idle(),
                DoneFields = Outcome(),
                TimeoutMs = Timeout,
            });
            await s.Quiet();
        }

        Input.SetText(app.CommitMessageBox, Opt("commitMessage", "Bench commit"));
        await s.Quiet(100);
        if (!app.CommitButton.IsEnabled)
            Trace.Error("writes: Commit is disabled");
        else
        {
            await s.Act(new ActSpec
            {
                Name = "write.commit",
                Inject = () => Input.Invoke(app.CommitButton),
                Ack = () => Footer().StartsWith("Committing", StringComparison.Ordinal),
                Started = () => app.Writing,
                First = () => app.Staged.Items.Count == 0,
                Done = () => !app.Writing && app.Idle(),
                DoneFields = Outcome(),
                TimeoutMs = Timeout,
            });
            await s.Quiet();
        }

        if (app.PrimarySyncButton.Content as string != "Push")
            Trace.Error($"writes: primary sync action is '{app.PrimarySyncButton.Content}', not Push");
        else
        {
            await s.Act(new ActSpec
            {
                Name = "write.push",
                Inject = () => Input.Invoke(app.PrimarySyncButton),
                Ack = () => Footer().StartsWith("Pushing", StringComparison.Ordinal),
                Started = () => app.Writing,
                Done = () => !app.Writing && app.Idle(),
                DoneFields = Outcome(),
                TimeoutMs = Timeout,
            });
            await s.Quiet();
        }

        await s.Act(new ActSpec
        {
            Name = "write.fetch",
            Inject = () => Input.Click(app.FetchItem),
            Ack = () => Footer().StartsWith("Fetching", StringComparison.Ordinal),
            Started = () => app.Writing,
            Done = () => !app.Writing && app.Idle(),
            DoneFields = Outcome(),
            TimeoutMs = Timeout,
        });
        await s.Quiet();

        var branchName = Opt("switchBranch", "bench/other");
        var branch = await OpenComboBox(s, app.BranchPicker, b => Reflect.Text(b, "Name") == branchName);
        if (branch == null)
            Trace.Error("writes: branch not listed: " + branchName);
        else
        {
            await s.Act(new ActSpec
            {
                Name = "write.branch",
                Inject = () => Input.PickFromOpenComboBox(app.BranchPicker, branch),
                Ack = () => Footer().StartsWith("Switching", StringComparison.Ordinal),
                Started = () => app.Writing,
                Done = () => !app.Writing && app.Idle(),
                DoneFields = w =>
                {
                    Outcome()(w);
                    w.WriteString("branch", Reflect.Text(app.Status, "Branch"));
                },
                TimeoutMs = Timeout,
            });
            await s.Quiet();
        }
    }
}
