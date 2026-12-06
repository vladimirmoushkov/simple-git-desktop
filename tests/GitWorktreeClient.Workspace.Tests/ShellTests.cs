using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Dialogs;
using GitWorktreeClient.Workspace.Operations;
using GitWorktreeClient.Workspace.Platform;
using GitWorktreeClient.Workspace.Selectors;
using GitWorktreeClient.Workspace.Settings;
using GitWorktreeClient.Workspace.Shell;
using GitWorktreeClient.Workspace.Threading;

namespace GitWorktreeClient.Workspace.Tests;

/// <summary>A clock tests advance by hand; timers fire synchronously when their due time is reached.</summary>
internal sealed class ManualTime : TimeProvider
{
    private readonly List<ManualTimer> _timers = [];
    private long _ticks;

    public override long TimestampFrequency => TimeSpan.TicksPerSecond;
    public override long GetTimestamp() => _ticks;
    public override DateTimeOffset GetUtcNow() => new DateTimeOffset(2026, 12, 5, 12, 0, 0, TimeSpan.Zero).AddTicks(_ticks);

    public void Advance(TimeSpan by)
    {
        _ticks += by.Ticks;
        foreach (var timer in _timers.ToArray())
            timer.FireIfDue(_ticks);
    }

    public override ITimer CreateTimer(TimerCallback callback, object? state, TimeSpan dueTime, TimeSpan period)
    {
        var timer = new ManualTimer(this, callback, state, _ticks + dueTime.Ticks);
        _timers.Add(timer);
        return timer;
    }

    private sealed class ManualTimer(ManualTime owner, TimerCallback callback, object? state, long due) : ITimer
    {
        private long _due = due;

        public void FireIfDue(long now)
        {
            if (_due < 0 || now < _due)
                return;
            _due = -1;
            callback(state);
        }

        public bool Change(TimeSpan dueTime, TimeSpan period)
        {
            _due = owner._ticks + dueTime.Ticks;
            return true;
        }

        public void Dispose()
        {
            _due = -1;
            owner._timers.Remove(this);
        }

        public ValueTask DisposeAsync()
        {
            Dispose();
            return ValueTask.CompletedTask;
        }
    }
}

public sealed class OperationTrackerTests
{
    private readonly ManualTime _time = new();
    private OperationTracker NewTracker() => new(InlineDispatcher.Instance, _time);

    [Fact]
    public void Progress_becomes_visible_only_after_150_ms()
    {
        var tracker = NewTracker();
        var operation = tracker.Start("Fetching origin…");
        Assert.True(tracker.IsBusy);
        Assert.Same(operation, tracker.Current);
        Assert.False(tracker.IsProgressVisible);
        _time.Advance(TimeSpan.FromMilliseconds(149));
        Assert.False(tracker.IsProgressVisible);
        _time.Advance(TimeSpan.FromMilliseconds(1));
        Assert.True(tracker.IsProgressVisible);
        operation.Complete();
        Assert.False(tracker.IsBusy);
        Assert.False(tracker.IsProgressVisible);
    }

    [Fact]
    public void A_short_operation_never_shows_progress()
    {
        var tracker = NewTracker();
        var operation = tracker.Start("Reading status…");
        _time.Advance(TimeSpan.FromMilliseconds(100));
        operation.Complete();
        _time.Advance(TimeSpan.FromMilliseconds(200));
        Assert.False(tracker.IsProgressVisible);
        Assert.Null(tracker.Current);
    }

    [Fact]
    public void Cancel_is_acknowledged_at_once_and_withdrawn_in_the_finishing_phase()
    {
        var tracker = NewTracker();
        var operation = tracker.Start("Committing…", OperationOptions.Write);
        Assert.True(operation.CanCancel);
        operation.EnterFinishing("Finishing commit…");
        Assert.False(operation.CanCancel);
        Assert.False(tracker.Cancel());
        Assert.False(operation.Token.IsCancellationRequested);
        Assert.Equal("Finishing commit…", operation.Text);
        operation.Complete("Committed");
        Assert.Equal("Committed", tracker.Notice);

        var fetch = tracker.Start("Fetching…", OperationOptions.Write);
        Assert.True(tracker.Cancel());
        // Acknowledged synchronously: the token is cancelled, the text changes and Cancel is gone.
        Assert.True(fetch.Token.IsCancellationRequested);
        Assert.Equal(OperationState.Cancelling, fetch.State);
        Assert.Equal("Cancelling…", fetch.Text);
        Assert.False(fetch.CanCancel);
        fetch.Cancelled();
        Assert.Equal("Cancelled", tracker.Notice);
        Assert.False(tracker.IsWriting);
    }

    [Fact]
    public void An_operation_without_cancel_never_offers_it()
    {
        var tracker = NewTracker();
        var pull = tracker.Start("Pulling…", OperationOptions.UncancellableWrite);
        Assert.False(pull.CanCancel);
        Assert.False(tracker.Cancel());
    }

    [Fact]
    public void Errors_stay_until_dismissed_or_a_user_operation_starts()
    {
        var tracker = NewTracker();
        var push = tracker.Start("Pushing…", OperationOptions.Write);
        push.Fail(new GitException("Push was rejected.\nhint: Updates were rejected because the remote contains work.", 1));
        Assert.Equal("Push was rejected.", tracker.Error!.Summary);
        Assert.Contains("hint:", tracker.Error.Details);

        // Automatic work (a refresh, a history read) does not clear it.
        var refresh = tracker.Start("Refreshing changes…", OperationOptions.BackgroundRead);
        _time.Advance(TimeSpan.FromSeconds(1));
        refresh.Complete();
        Assert.NotNull(tracker.Error);

        tracker.DismissError();
        Assert.Null(tracker.Error);

        tracker.Start("Fetching…", OperationOptions.Write).Fail(new IOException("Disk full"));
        Assert.NotNull(tracker.Error);
        tracker.Start("Fetching again…", OperationOptions.Write);
        Assert.Null(tracker.Error);
    }

    [Fact]
    public void Only_one_write_runs_at_a_time()
    {
        var tracker = NewTracker();
        var write = tracker.Start("Staging…", OperationOptions.Write);
        Assert.True(tracker.IsWriting);
        Assert.Throws<InvalidOperationException>(() => tracker.Start("Committing…", OperationOptions.Write));
        tracker.Start("Reading commits…", OperationOptions.BackgroundRead).Complete();
        write.Complete();
        Assert.False(tracker.IsWriting);
    }

    [Fact]
    public void The_operation_underneath_keeps_its_own_clock()
    {
        var tracker = NewTracker();
        var outer = tracker.Start("Opening…");
        _time.Advance(TimeSpan.FromMilliseconds(200));
        Assert.True(tracker.IsProgressVisible);
        var inner = tracker.Start("Reading commits…");
        Assert.False(tracker.IsProgressVisible);
        inner.Complete();
        Assert.Same(outer, tracker.Current);
        Assert.True(tracker.IsProgressVisible);
    }

    [Fact]
    public void A_write_keeps_the_status_row_and_Cancel_while_reads_start()
    {
        var tracker = NewTracker();
        var fetch = tracker.Start("Fetching origin…", OperationOptions.Write);
        _time.Advance(TimeSpan.FromMilliseconds(200));
        var refresh = tracker.Start("Refreshing…", OperationOptions.BackgroundRead);
        var read = tracker.Start("Reading the comparison…");
        // The row still names the fetch and its progress stays visible: Cancel cancels the fetch, not a read.
        Assert.Same(fetch, tracker.Current);
        Assert.True(tracker.IsProgressVisible);
        Assert.True(tracker.Cancel());
        Assert.True(fetch.Token.IsCancellationRequested);
        Assert.False(read.Token.IsCancellationRequested);
        Assert.False(refresh.Token.IsCancellationRequested);
        fetch.Cancelled();
        // Then the newest operation the user started, before an automatic one.
        Assert.Same(read, tracker.Current);
        read.Complete();
        Assert.Same(refresh, tracker.Current);
    }

    [Fact]
    public void An_automatic_read_does_not_take_the_status_row_from_the_users_operation()
    {
        var tracker = NewTracker();
        var search = tracker.Start("Searching commit messages…");
        var refresh = tracker.Start("Refreshing…", OperationOptions.BackgroundRead);
        Assert.Same(search, tracker.Current);
        refresh.Complete();
        Assert.Same(search, tracker.Current);
    }

    [Fact]
    public async Task RunAsync_reports_failures_and_cancellations()
    {
        var tracker = NewTracker();
        Assert.False(await tracker.RunAsync("Fetching…", _ => throw new GitException("fatal: could not read from remote", 128)));
        Assert.Equal("fatal: could not read from remote", tracker.Error!.Summary);
        Assert.Equal("Fetching…", tracker.Error.Operation);

        var started = new TaskCompletionSource();
        var run = tracker.RunAsync("Cloning…", async operation =>
        {
            started.SetResult();
            await Task.Delay(Timeout.Infinite, operation.Token);
        });
        await started.Task;
        Assert.True(tracker.Cancel());
        Assert.False(await run);
        Assert.Equal("Cancelled", tracker.Notice);
    }

    [Fact]
    public void Status_row_shows_idle_busy_and_error()
    {
        var tracker = NewTracker();
        var view = new ViewState(InlineDispatcher.Instance, _time);
        view.ShowLoading("Reading changes…");
        Assert.False(view.IsVisible);
        _time.Advance(TimeSpan.FromMilliseconds(150));
        Assert.True(view.IsVisible);
        view.ShowContent();
        Assert.False(view.IsVisible);
        view.ShowEmpty("No changes in this checkout");
        Assert.True(view.IsVisible);
        Assert.False(tracker.IsBusy);
    }
}

public sealed class CommandRegistryTests
{
    private static CommandRegistry Full(OsFamily os)
    {
        var registry = new CommandRegistry(os);
        WorkspaceCommands.Register(registry);
        RepositoryCommands.Register(registry);
        ChangesCommands.Register(registry);
        HistoryCommands.Register(registry);
        SettingsCommands.Register(registry);
        return registry;
    }

    [Theory]
    [InlineData(OsFamily.Windows)]
    [InlineData(OsFamily.MacOS)]
    [InlineData(OsFamily.Linux)]
    public void Every_registered_gesture_is_unique_and_not_reserved(OsFamily os)
    {
        // Registration itself throws on a duplicate; this also checks the whole set explicitly.
        var registry = Full(os);
        var chords = registry.All.Where(command => command.Gesture != null).Select(command => command.Gesture!.Value.Chord(os)).ToList();
        Assert.Equal(chords.Count, chords.Distinct().Count());
        foreach (var (reserved, _) in CommandRegistry.Reserved)
            Assert.DoesNotContain(reserved.Chord(os), chords);
    }

    [Fact]
    public void A_duplicate_gesture_is_rejected()
    {
        var registry = new CommandRegistry(OsFamily.Windows);
        registry.Register("a", "Refresh", gesture: "F5");
        var error = Assert.Throws<InvalidOperationException>(() => registry.Register("b", "Reload", gesture: "F5"));
        Assert.Contains("'a'", error.Message);
        // Primary and Control are the same chord on Windows and Linux.
        registry.Register("c", "Fetch", gesture: "Primary+Shift+F");
        Assert.Throws<InvalidOperationException>(() => registry.Register("d", "Find", gesture: "Control+Shift+F"));
        Assert.Throws<InvalidOperationException>(() => registry.Register("e", "Copy", gesture: "Primary+C"));
        Assert.Throws<InvalidOperationException>(() => registry.Register("a", "Again"));
    }

    [Fact]
    public void Duplicate_access_keys_in_one_scope_are_rejected()
    {
        // Inconsistency 8: Changes, Commit, Cancel and Clone all used Alt+C in R32.
        var registry = new CommandRegistry(OsFamily.Windows);
        registry.Register("changes", "Changes", accessKey: 'C');
        Assert.Throws<InvalidOperationException>(() => registry.Register("commit", "Commit", accessKey: 'C'));
        registry.Register("clone", "Clone…", accessKey: 'C', accessScope: "repositories");
        Assert.Equal("_Clone…", registry.AccessText(registry["clone"]));
    }

    [Fact]
    public void Gestures_use_Ctrl_on_Windows_and_Linux_and_Cmd_on_macOS()
    {
        Assert.Equal("Ctrl+Shift+F", Gesture.Parse("Primary+Shift+F").Format(OsFamily.Windows));
        Assert.Equal("Ctrl+Shift+F", Gesture.Parse("Primary+Shift+F").Format(OsFamily.Linux));
        Assert.Equal("⇧⌘F", Gesture.Parse("Primary+Shift+F").Format(OsFamily.MacOS));
        Assert.Equal("Ctrl+,", Gesture.Parse("Primary+OemComma").Format(OsFamily.Windows));
        Assert.Equal("F5", Gesture.Parse("F5").Format(OsFamily.MacOS));
        var registry = Full(OsFamily.MacOS);
        Assert.Same(registry[RepositoryCommands.Fetch], registry.FindByChord("F", ctrl: false, meta: true, shift: true, alt: false));
        Assert.Null(registry.FindByChord("F", ctrl: true, meta: false, shift: true, alt: false));
    }

    [Fact]
    public void Unimplemented_commands_are_disabled_with_a_tooltip_and_writes_wait_for_running_ones()
    {
        var registry = Full(OsFamily.Windows);
        var writing = false;
        var open = true;
        registry.SetContext(() => open, () => writing);
        var push = registry[RepositoryCommands.Push];
        Assert.False(push.IsEnabled);
        Assert.Equal(AppCommand.NotAvailable, push.Tooltip);

        push.SetHandler(_ => { });
        Assert.True(push.IsEnabled);
        Assert.Equal("Push this branch (Ctrl+Shift+P)", push.Tooltip);

        writing = true;
        registry.RefreshAll();
        Assert.False(push.IsEnabled);
        Assert.Equal("Wait for the running Git operation to finish", push.Tooltip);

        open = false;
        writing = false;
        registry.RefreshAll();
        Assert.Equal("Open a repository first", push.Tooltip);
    }

    [Fact]
    public async Task Handler_failures_go_to_the_error_sink()
    {
        var registry = new CommandRegistry(OsFamily.Windows);
        Exception? reported = null;
        registry.Failed += (_, exception) => reported = exception;
        var command = registry.Register("x", "Fail").SetHandler(_ => throw new IOException("locked"));
        Assert.False(await command.ExecuteAsync());
        Assert.IsType<IOException>(reported);
    }
}

public sealed class SelectorTests
{
    private sealed class Row(string title, string? detail = null, string? subtitle = null) : SelectorItem(title, title, detail, subtitle);

    private static readonly Row[] Rows =
    [
        new("orchard", "feature/redirect-table", @"C:\dev\orchard"),
        new("orchard-hotfix", "hotfix/redirects", @"C:\dev\worktrees\orchard-hotfix"),
        new("review", "b72f0c15 (detached)", @"C:\dev\worktrees\orchard-review"),
        new("docs-orchard", "main", @"C:\dev\docs")
    ];

    [Fact]
    public void Empty_filter_keeps_order()
    {
        Assert.Equal(Rows, SelectorFilter.Apply(Rows, "  "));
    }

    [Fact]
    public void Every_word_must_match_case_insensitively()
    {
        Assert.Equal(["orchard-hotfix"], SelectorFilter.Apply(Rows, "ORCH hotfix").Select(row => row.Title));
        Assert.Equal(["review"], SelectorFilter.Apply(Rows, "detached").Select(row => row.Title));
        Assert.Empty(SelectorFilter.Apply(Rows, "orchard nope"));
    }

    [Fact]
    public void Title_prefix_ranks_before_word_start_before_other_fields()
    {
        // "orchard" (prefix) and "orchard-hotfix" (prefix) keep their order, then "docs-orchard" (word start), then
        // "review" (matches only in its path).
        Assert.Equal(["orchard", "orchard-hotfix", "docs-orchard", "review"],
            SelectorFilter.Apply(Rows, "orchard").Select(row => row.Title));
    }

    [Fact]
    public async Task Keyboard_highlight_moves_within_the_filtered_rows_and_Enter_accepts()
    {
        Row? accepted = null;
        var closed = 0;
        var selector = new SelectorViewModel<Row>(InlineDispatcher.Instance, "Worktrees", "Find a worktree", "None",
            null, null, row => { accepted = row; return Task.CompletedTask; });
        selector.CloseRequested += () => closed++;
        selector.SetItems(Rows);
        selector.Opened();
        Assert.Equal("orchard", selector.Highlighted!.Title);
        selector.Move(1);
        selector.Move(1);
        Assert.Equal("review", selector.Highlighted!.Title);
        selector.Move(10);
        Assert.Equal("docs-orchard", selector.Highlighted!.Title);
        selector.Filter = "hot";
        Assert.Equal("orchard-hotfix", selector.Highlighted!.Title);
        Assert.Null(selector.Message);
        await selector.AcceptAsync(null);
        Assert.Equal("orchard-hotfix", accepted!.Title);
        Assert.Equal(1, closed);
        selector.Filter = "zzz";
        Assert.Equal("Nothing matches “zzz”", selector.Message);
    }

    [Fact]
    public void Worktree_rows_show_tags_and_missing_ones_cannot_be_chosen()
    {
        var missing = new WorktreeItem(new Worktree(@"C:\dev\gone", "0123456789", "old", false, false, false, false, null, true, "gone"), false);
        Assert.False(missing.IsEnabled);
        Assert.Contains("Missing", missing.Tags);
        var main = new WorktreeItem(new Worktree(@"C:\dev\orchard", "0123456789", "main", true, false, false, false, null, false, null), true);
        Assert.Equal(["Main"], main.Tags);
        Assert.False(main.IsLinked);
        var detached = new WorktreeItem(new Worktree(@"C:\dev\review", "b72f0c15aa", null, false, false, true, true, "review", false, null), false);
        Assert.Equal("b72f0c15 (detached)", detached.Detail);
        Assert.Equal(["Locked"], detached.Tags);
    }
}

public sealed class DialogServiceTests
{
    private sealed class NameDialog : FormDialog
    {
        public NameDialog() : base("New branch")
        {
            Name = Add(new TextField("Branch name", required: true));
            PrimaryText = "Create branch";
        }

        public TextField Name { get; }
    }

    [Fact]
    public async Task One_dialog_at_a_time_and_the_rest_wait()
    {
        var dialogs = new DialogService();
        var first = dialogs.ConfirmAsync("Delete worktree?", "The folder and its files are removed.", @"C:\dev\worktrees\orchard-hotfix",
            "Delete worktree", destructive: true);
        var second = dialogs.ShowMessageAsync("Details", "fatal: rejected");
        var confirmation = Assert.IsType<ConfirmationDialog>(dialogs.Current);
        Assert.Equal(1, dialogs.Pending);
        // Destructive: Enter cancels.
        Assert.Equal(DialogDefault.Cancel, confirmation.Default);
        confirmation.ActivateDefault();
        Assert.False(await first);
        Assert.IsType<MessageDialog>(dialogs.Current);
        dialogs.Current!.Accept();
        await second;
        Assert.Null(dialogs.Current);
    }

    [Fact]
    public async Task Form_fields_validate_before_accepting()
    {
        var dialogs = new DialogService();
        var dialog = new NameDialog();
        var shown = dialogs.ShowAsync(dialog);
        Assert.False(dialog.CanAccept);
        Assert.Null(dialog.Name.ShownError);
        dialog.Name.Text = "  ";
        Assert.Equal("Enter branch name.", dialog.Name.ShownError);
        dialog.Name.Text = "feature/x";
        Assert.True(dialog.CanAccept);
        Assert.Equal(DialogDefault.Primary, dialog.Default);
        dialog.ActivateDefault();
        Assert.True(await shown);
    }
}
