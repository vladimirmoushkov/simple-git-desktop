using System;
using System.Collections;
using System.Collections.Generic;
using System.Linq;
using System.Reflection;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Threading;

namespace SimpleGit.WpfProbe;

/// <summary>Cached reflection for reading (never writing) app state.</summary>
internal static class Reflect
{
    private static readonly Dictionary<(Type, string), FieldInfo?> Fields = new();
    private static readonly Dictionary<(Type, string), PropertyInfo?> Properties = new();
    private const BindingFlags Any = BindingFlags.Instance | BindingFlags.Public | BindingFlags.NonPublic;

    public static FieldInfo? FindField(Type type, string name)
    {
        lock (Fields)
        {
            if (Fields.TryGetValue((type, name), out var cached))
                return cached;
            FieldInfo? found = null;
            for (var t = type; t != null && found == null; t = t.BaseType)
                found = t.GetField(name, Any | BindingFlags.DeclaredOnly);
            return Fields[(type, name)] = found;
        }
    }

    public static object? Field(object? target, string name) =>
        target == null ? null : FindField(target.GetType(), name)?.GetValue(target);

    public static object? Prop(object? target, string name)
    {
        if (target == null)
            return null;
        PropertyInfo? property;
        lock (Properties)
        {
            var key = (target.GetType(), name);
            if (!Properties.TryGetValue(key, out property))
                Properties[key] = property = target.GetType().GetProperty(name, Any);
        }
        return property?.GetValue(target);
    }

    public static string? Text(object? target, string name) => Prop(target, name) as string;

    public static int Count(object? collection) => collection switch
    {
        ICollection c => c.Count,
        IEnumerable e => e.Cast<object>().Count(),
        _ => -1
    };
}

/// <summary>
/// Read-only view of the Git Worktree Client main window: named controls plus private state fields that tell
/// whether reads and writes are in flight. Missing fields (another app version) read as idle and are reported in
/// the env event so results are not silently wrong.
/// </summary>
internal sealed class R32App
{
    public static readonly string[] StateFields =
    [
        "_repository", "_status", "_openRead", "_refreshRead", "_inventoryRead", "_historyStart", "_filesRead",
        "_historyPaging", "_writing", "_authorRead", "_revisionRead", "_focusRefresh", "_progressDelay"
    ];
    public static readonly string[] PatchFields = ["_reading", "_highlighting", "_export", "_displayedPage", "_warmPreview", "_before", "_secondEditor"];

    private static R32App? _current;
    public Window Window { get; }

    private R32App(Window window) => Window = window;

    /// <summary>The app's MainWindow once it exists and is a Git Worktree Client window.</summary>
    public static R32App? Current
    {
        get
        {
            if (_current != null)
                return _current;
            if (Application.Current?.MainWindow is { } window && window.GetType().FullName == "GitWorktreeClient.App.MainWindow")
                _current = new R32App(window);
            return _current;
        }
    }

    public IEnumerable<string> MissingFields() =>
        StateFields.Where(name => Reflect.FindField(Window.GetType(), name) == null);

    public T Named<T>(string name) where T : class =>
        Window.FindName(name) as T ?? Reflect.Field(Window, name) as T
        ?? throw new InvalidOperationException($"Control '{name}' ({typeof(T).Name}) not found");

    public TabControl Tabs => Named<TabControl>("WorkspaceTabs");
    public TabItem ChangesTab => Named<TabItem>("ChangesTab");
    public TabItem HistoryTab => Named<TabItem>("HistoryTab");
    public ListBox Unstaged => Named<ListBox>("UnstagedChangesList");
    public ListBox Staged => Named<ListBox>("StagedChangesList");
    public ListBox CommitList => Named<ListBox>("CommitList");
    public ListBox CommitFiles => Named<ListBox>("CommitFiles");
    public TextBox HistorySearch => Named<TextBox>("HistorySearch");
    public TextBlock HistorySummary => Named<TextBlock>("HistorySummary");
    public ComboBox WorktreePicker => Named<ComboBox>("WorktreePicker");
    public ComboBox BranchPicker => Named<ComboBox>("BranchPicker");
    public Button PrimarySyncButton => Named<Button>("PrimarySyncButton");
    public TextBlock FooterText => Named<TextBlock>("FooterText");
    public FrameworkElement OperationProgress => Named<FrameworkElement>("OperationProgress");
    public Button CancelOperationButton => Named<Button>("CancelOperationButton");
    public Button RepositoryPicker => Named<Button>("RepositoryPicker");
    public FrameworkElement RepositoriesFlyout => Named<FrameworkElement>("RepositoriesFlyout");
    public ListBox RepositoriesList => Named<ListBox>("RepositoriesList");
    public TextBox CommitMessageBox => Named<TextBox>("CommitMessageBox");
    public Button CommitButton => Named<Button>("CommitButton");
    public MenuItem FetchItem => Named<MenuItem>("FetchItem");
    public MenuItem StageSelectedItem => Named<MenuItem>("StageSelectedItem");
    public MenuItem UnstageSelectedItem => Named<MenuItem>("UnstageSelectedItem");
    public FrameworkElement DetailsButton => Named<FrameworkElement>("DetailsButton");
    public ContentControl ChangesPatchHost => Named<ContentControl>("ChangesPatchHost");
    public ContentControl HistoryPatchHost => Named<ContentControl>("HistoryPatchHost");

    public FrameworkElement? ChangesPatch => AsPatch(ChangesPatchHost.Content);
    public FrameworkElement? HistoryPatch => AsPatch(HistoryPatchHost.Content);
    public FrameworkElement? VisiblePatch => ChangesTab.IsSelected ? ChangesPatch : HistoryTab.IsSelected ? HistoryPatch : null;

    private static FrameworkElement? AsPatch(object? content) =>
        content is FrameworkElement element && element.GetType().Name == "PatchView" ? element : null;

    // ------------------------------------------------------------------ state

    private object? F(string name) => Reflect.Field(Window, name);
    public object? Repository => F("_repository");
    public string? CommandDirectory => Reflect.Text(Repository, "CommandDirectory");
    public object? Status => F("_status");
    public bool Writing => F("_writing") is true;
    public bool HistoryPaging => F("_historyPaging") is true;
    public object? OpenRead => F("_openRead");
    public object? RefreshRead => F("_refreshRead");
    public object? InventoryRead => F("_inventoryRead");
    public object? HistoryStart => F("_historyStart");
    public object? FilesRead => F("_filesRead");

    /// <summary>No Git read or write that the UI waits on is in flight, and no diff is loading or highlighting.</summary>
    public bool Idle() =>
        OpenRead == null && RefreshRead == null && InventoryRead == null && HistoryStart == null && FilesRead == null &&
        !HistoryPaging && !Writing && F("_revisionRead") == null && PatchIdle(ChangesPatch) && PatchIdle(HistoryPatch);

    /// <summary>Idle plus no background warm-up, author read, pending focus refresh or delayed progress.</summary>
    public bool Quiet() =>
        Idle() && F("_authorRead") == null && (F("_focusRefresh") as DispatcherTimer)?.IsEnabled != true &&
        (F("_progressDelay") as DispatcherTimer)?.IsEnabled != true &&
        (F("HistorySearchTimer") as DispatcherTimer)?.IsEnabled != true && (F("CommitFilterTimer") as DispatcherTimer)?.IsEnabled != true &&
        Reflect.Field(ChangesPatch, "_warmPreview") == null && Reflect.Field(HistoryPatch, "_warmPreview") == null;

    public string BusyReasons()
    {
        var reasons = new List<string>();
        foreach (var name in new[] { "_openRead", "_refreshRead", "_inventoryRead", "_historyStart", "_filesRead", "_revisionRead", "_authorRead" })
            if (F(name) != null)
                reasons.Add(name);
        if (HistoryPaging) reasons.Add("_historyPaging");
        if (Writing) reasons.Add("_writing");
        if ((F("_focusRefresh") as DispatcherTimer)?.IsEnabled == true) reasons.Add("_focusRefresh");
        if ((F("_progressDelay") as DispatcherTimer)?.IsEnabled == true) reasons.Add("_progressDelay");
        foreach (var (label, view) in new[] { ("changes", ChangesPatch), ("history", HistoryPatch) })
        {
            if (Reflect.Field(view, "_reading") is true) reasons.Add(label + "._reading");
            if (Reflect.Field(view, "_highlighting") != null) reasons.Add(label + "._highlighting");
            if (Reflect.Field(view, "_warmPreview") != null) reasons.Add(label + "._warmPreview");
        }
        return string.Join(",", reasons);
    }

    public static bool PatchIdle(FrameworkElement? view) =>
        view == null || (Reflect.Field(view, "_reading") is not true && Reflect.Field(view, "_highlighting") == null &&
                         Reflect.Field(view, "_export") == null);

    public static object? DisplayedPage(FrameworkElement? view) => Reflect.Field(view, "_displayedPage");

    public static T? PatchPart<T>(FrameworkElement view, string name) where T : class => view.FindName(name) as T;

    public static string PatchName(FrameworkElement? view) =>
        view == null ? "" : PatchPart<TextBlock>(view, "PatchName")?.Text ?? "";

    public static string PatchStatus(FrameworkElement? view) =>
        view == null ? "" : PatchPart<TextBlock>(view, "PatchStatus")?.Text ?? "";

    public static FrameworkElement? Editor(FrameworkElement? view) => view == null ? null : PatchPart<FrameworkElement>(view, "Editor");

    public static int DisplayedRows(FrameworkElement? view) => Reflect.Count(Reflect.Prop(Reflect.Field(view, "_before"), "Rows"));

    /// <summary>
    /// A diff page is presented and its text lines are laid out (AvalonEdit TextView has valid visual lines) in
    /// every visible pane, or the view shows its explanatory message (binary, no textual change).
    /// </summary>
    public static bool DiffShown(FrameworkElement? view, string? path = null)
    {
        if (view is not { IsVisible: true } || DisplayedPage(view) == null)
            return false;
        if (path != null)
        {
            var name = PatchName(view);
            if (name != path && !name.EndsWith("→ " + path, StringComparison.Ordinal))
                return false;
        }
        if (PatchPart<TextBlock>(view, "EmptyPatch") is { Visibility: Visibility.Visible } empty)
            return empty.Text.Length > 0;
        if (!LinesRendered(Editor(view)))
            return false;
        return PatchPart<FrameworkElement>(view, "SecondPane") is not { Visibility: Visibility.Visible } ||
               LinesRendered(Reflect.Field(view, "_secondEditor") as FrameworkElement);
    }

    public static string DiffDebug(FrameworkElement? view)
    {
        if (view == null)
            return "no view";
        var empty = PatchPart<TextBlock>(view, "EmptyPatch");
        var second = Reflect.Field(view, "_secondEditor") as FrameworkElement;
        return $"visible={view.IsVisible} page={DisplayedPage(view) != null} name='{PatchName(view)}' status='{PatchStatus(view)}' " +
               $"empty={empty?.Visibility}:'{empty?.Text}' editor={LinesRendered(Editor(view))} " +
               $"secondPane={PatchPart<FrameworkElement>(view, "SecondPane")?.Visibility} second={LinesRendered(second)} idle={PatchIdle(view)}";
    }

    public static bool DiffDone(FrameworkElement? view, string? path = null) => DiffShown(view, path) && PatchIdle(view);

    public static bool LinesRendered(FrameworkElement? editor)
    {
        if (editor is not { IsVisible: true, ActualHeight: > 0 })
            return false;
        // An empty side (e.g. "before" of a new file) is a valid rendered page; _displayedPage guards against resets.
        if (Reflect.Prop(editor, "Document") == null)
            return false;
        var textView = Reflect.Prop(Reflect.Prop(editor, "TextArea"), "TextView");
        return Reflect.Prop(textView, "VisualLinesValid") is true && Reflect.Count(Reflect.Prop(textView, "VisualLines")) > 0;
    }

    /// <summary>The item container at index is generated, visible and laid out.</summary>
    public static bool RowRendered(ItemsControl list, int index = 0) =>
        list.IsVisible && list.Items.Count > index &&
        list.ItemContainerGenerator.ContainerFromIndex(index) is FrameworkElement { IsVisible: true, ActualHeight: > 0 };

    public static bool ItemRendered(ItemsControl list, object item) =>
        list.IsVisible && list.ItemContainerGenerator.ContainerFromItem(item) is FrameworkElement { IsVisible: true, ActualHeight: > 0 };

    public static string? ItemPath(object? item) => Reflect.Text(item, "Path");
}
