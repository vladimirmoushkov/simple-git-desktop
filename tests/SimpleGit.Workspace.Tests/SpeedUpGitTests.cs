using SimpleGit.Core;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Header;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Shell;
using SimpleGit.Workspace.Threading;

namespace SimpleGit.Workspace.Tests;

/// <summary>
/// "Speed up Git": the checkbox defaults and remembered answer, the silent apply after Add existing and Initialize with
/// Undo, the Clone checkbox, Repository settings, the one-time offer for the repositories already in the list, notice
/// buttons in the status row, and a write that waits behind a speed-up. Most tests replace Core's calls with a recorder;
/// the real-Git test stops every file monitor daemon it starts.
/// </summary>
public sealed class SpeedUpGitTests
{
    // ------------------------------------------------------------------ labels and defaults

    [Fact]
    public void Labels_and_hints_name_what_each_platform_turns_on()
    {
        Assert.Equal("Speed up Git for this repository", SpeedUpFeature.CheckLabel);
        Assert.Equal("Turns on Git's file monitor and untracked-files cache. Other Git tools use them too.", SpeedUpFeature.Hint(OsFamily.Windows));
        Assert.Equal("Turns on Git's file monitor and untracked-files cache. Other Git tools use them too.", SpeedUpFeature.Hint(OsFamily.MacOS));
        Assert.Equal("Turns on Git's untracked-files cache. Other Git tools use it too.", SpeedUpFeature.Hint(OsFamily.Linux));
        Assert.Equal("Speed up Git (file monitor and untracked-files cache)", SpeedUpFeature.SettingLabel(OsFamily.Windows));
        Assert.Equal("Speed up Git (untracked-files cache)", SpeedUpFeature.SettingLabel(OsFamily.Linux));
    }

    [Fact]
    public void The_clone_checkbox_is_ticked_by_default_and_follows_the_last_answer()
    {
        var dialog = new CloneDialog(null, null);
        Assert.True(dialog.SpeedUp.IsChecked);
        Assert.Equal(SpeedUpFeature.CheckLabel, dialog.SpeedUp.Label);
        Assert.Equal(SpeedUpFeature.Hint(OsInfo.Current), dialog.SpeedUp.Hint);
        Assert.Same(dialog.SpeedUp, dialog.Fields[^1]);

        var linux = new CloneDialog(null, null, speedUp: false, OsFamily.Linux);
        Assert.False(linux.SpeedUp.IsChecked);
        Assert.Equal("Turns on Git's untracked-files cache. Other Git tools use it too.", linux.SpeedUp.Hint);

        using var harness = new HeaderHarness(settings => settings.SpeedUpGit = null);
        var feature = harness.Shell.SettingsFeature.SpeedUp;
        Assert.True(feature.DefaultChoice);
        _ = harness.Execute(RepositoryCommands.Clone);
        var shown = harness.Dialog<CloneDialog>();
        Assert.True(shown.SpeedUp.IsChecked);
        shown.Cancel();

        feature.RememberChoice(false);
        Assert.False(feature.DefaultChoice);
        Assert.False(harness.Settings.Current.SpeedUpGit);
        _ = harness.Execute(RepositoryCommands.Clone);
        shown = harness.Dialog<CloneDialog>();
        Assert.False(shown.SpeedUp.IsChecked);
        shown.Cancel();
    }

    // ------------------------------------------------------------------ adding a repository

    [Fact]
    public void Add_existing_speeds_up_a_new_repository_with_Undo_and_Undo_turns_it_off_with_real_Git()
    {
        var repo = GitSandbox.Init("added");
        try
        {
            using var harness = new HeaderHarness(settings => settings.SpeedUpGit = null);
            harness.Files.Folders.Enqueue(repo);
            harness.Finish(harness.Execute(RepositoryCommands.AddExisting));
            harness.WaitForCheckout(repo);
            Assert.True(harness.Ui.RunUntil(() => harness.Shell.Operations.Notice == "Git speed-ups turned on for added", 120_000),
                $"notice {harness.Shell.Operations.Notice}; error {harness.Shell.Operations.Error?.Details}");
            Assert.Equal("true", Local(repo, "core.untrackedCache"));
            Assert.Equal(OperatingSystem.IsWindows() || OperatingSystem.IsMacOS() ? "true" : null, Local(repo, "core.fsmonitor"));
            var status = harness.Shell.Status;
            Assert.True(status.HasNoticeButtons);
            var undo = Assert.Single(status.NoticeButtons);
            Assert.Equal("Undo", undo.Label);
            Assert.Equal("Turn Git's speed-ups off again for added", undo.Tooltip);
            Assert.Equal("Git speed-ups turned on for added (Undo)", status.Announcement);

            undo.Run();
            Assert.True(harness.Ui.RunUntil(() => harness.Shell.Operations.Notice == "Git speed-ups turned off for added", 120_000),
                $"notice {harness.Shell.Operations.Notice}; error {harness.Shell.Operations.Error?.Details}");
            Assert.Null(Local(repo, "core.untrackedCache"));
            Assert.Null(Local(repo, "core.fsmonitor"));
            Assert.False(harness.Shell.Status.HasNoticeButtons);
            // Undo is an answer: the next add asks with the box unticked.
            Assert.False(harness.Settings.Current.SpeedUpGit);
            harness.Settle();
        }
        finally
        {
            StopDaemon(repo);
        }
    }

    [Fact]
    public void Add_existing_leaves_a_listed_repository_alone_and_follows_a_no()
    {
        var listed = GitSandbox.Init("listed");
        var fresh = GitSandbox.Init("fresh");
        using var harness = new HeaderHarness(settings => settings.SpeedUpGit = null);
        var git = Record(harness);
        harness.Open(listed);
        Assert.True(harness.Ui.RunUntil(() => harness.Settings.Current.Recent.Count == 1));
        harness.Shell.Workspace.Open(fresh);
        harness.WaitForCheckout(fresh);

        // Already in the list: opening it again through Add existing changes nothing.
        harness.Files.Folders.Enqueue(listed);
        harness.Finish(harness.Execute(RepositoryCommands.AddExisting));
        harness.WaitForCheckout(listed);
        harness.Ui.Drain(300);
        Assert.Empty(git.Applied);

        // A new one while the answer is no: nothing either.
        harness.Settings.Update(settings => settings.SpeedUpGit = false);
        var other = GitSandbox.Init("other");
        harness.Files.Folders.Enqueue(other);
        harness.Finish(harness.Execute(RepositoryCommands.AddExisting));
        harness.WaitForCheckout(other);
        harness.Ui.Drain(300);
        Assert.Empty(git.Applied);
    }

    [Fact]
    public void Initialize_speeds_up_the_new_repository_silently_with_Undo()
    {
        var folder = Path.Combine(GitSandbox.NewDirectory("init"), "seedling");
        Directory.CreateDirectory(folder);
        using var harness = new HeaderHarness(settings => settings.SpeedUpGit = null);
        var git = Record(harness);
        harness.Files.Folders.Enqueue(folder);
        harness.Finish(harness.Execute(RepositoryCommands.Initialize));
        harness.WaitForCheckout(folder);
        Assert.True(harness.Ui.RunUntil(() => harness.Shell.Operations.Notice == "Git speed-ups turned on for seedling"));
        Assert.Equal([Path.GetFullPath(folder)], git.Applied, PathKeys.Comparer);
        Assert.Equal(["Undo"], harness.Shell.Status.NoticeButtons.Select(button => button.Label));
    }

    [Fact]
    public void Clone_speeds_up_when_ticked_without_Undo_and_unticked_remembers_no()
    {
        var (origin, _) = GitSandbox.Published("orchard");
        var parent = GitSandbox.NewDirectory("clones");
        using var harness = new HeaderHarness(settings => settings.SpeedUpGit = null);
        var git = Record(harness);

        var run = harness.Execute(RepositoryCommands.Clone);
        var dialog = harness.Dialog<CloneDialog>();
        dialog.Url.Text = origin;
        dialog.Destination.Text = Path.Combine(parent, "ticked");
        harness.Accept(dialog);
        harness.Finish(run);
        harness.WaitForCheckout(Path.Combine(parent, "ticked"));
        Assert.True(harness.Ui.RunUntil(() => harness.Shell.Operations.Notice == "Git speed-ups turned on for ticked"));
        Assert.Equal([Path.Combine(parent, "ticked")], git.Applied, PathKeys.Comparer);
        Assert.False(harness.Shell.Status.HasNoticeButtons);
        Assert.True(harness.Settings.Current.SpeedUpGit);

        run = harness.Execute(RepositoryCommands.Clone);
        dialog = harness.Dialog<CloneDialog>();
        Assert.True(dialog.SpeedUp.IsChecked);
        dialog.SpeedUp.IsChecked = false;
        dialog.Url.Text = origin;
        dialog.Destination.Text = Path.Combine(parent, "unticked");
        harness.Accept(dialog);
        harness.Finish(run);
        harness.WaitForCheckout(Path.Combine(parent, "unticked"));
        harness.Ui.Drain(300);
        Assert.Equal("Repository cloned", harness.Shell.Operations.Notice);
        Assert.Single(git.Applied);
        Assert.False(harness.Settings.Current.SpeedUpGit);
    }

    // ------------------------------------------------------------------ Repository settings

    [Fact]
    public void Repository_settings_show_the_state_read_behind_and_apply_a_change_after_Save()
    {
        var repo = GitSandbox.Init("tended");
        using var harness = new HeaderHarness();
        var git = Record(harness);
        harness.Open(repo);

        var opening = harness.Execute(RepositoryCommands.RepositorySettings);
        var dialog = harness.Dialog<RepositorySettingsDialog>();
        Assert.Equal(SpeedUpFeature.SettingLabel(OsInfo.Current), dialog.SpeedUpLabel);
        Assert.True(harness.Ui.RunUntil(() => dialog.CanChangeSpeedUp, 15_000), dialog.SpeedUpHint);
        Assert.False(dialog.SpeedUp);
        Assert.Equal(SpeedUpFeature.Hint(OsInfo.Current), dialog.SpeedUpHint);
        dialog.SpeedUp = true;
        Assert.True(harness.Ui.RunUntil(() => !dialog.IsWorking, 15_000));
        harness.Accept(dialog);
        harness.Finish(opening);
        Assert.True(harness.Ui.RunUntil(() => harness.Shell.Operations.Notice == "Git speed-ups turned on for tended"));
        Assert.Equal([repo], git.Applied, PathKeys.Comparer);
        Assert.False(harness.Shell.Status.HasNoticeButtons);

        // Shown as on next time; unticking turns them off.
        git.State = git.State with { FileMonitorOn = true, UntrackedCacheOn = true };
        opening = harness.Execute(RepositoryCommands.RepositorySettings);
        dialog = harness.Dialog<RepositorySettingsDialog>();
        Assert.True(harness.Ui.RunUntil(() => dialog.CanChangeSpeedUp, 15_000));
        Assert.True(dialog.SpeedUp);
        dialog.SpeedUp = false;
        Assert.True(harness.Ui.RunUntil(() => !dialog.IsWorking, 15_000));
        harness.Accept(dialog);
        harness.Finish(opening);
        Assert.True(harness.Ui.RunUntil(() => harness.Shell.Operations.Notice == "Git speed-ups turned off for tended"));
        Assert.Equal([repo], git.Removed, PathKeys.Comparer);

        // Unchanged: Save writes nothing.
        opening = harness.Execute(RepositoryCommands.RepositorySettings);
        dialog = harness.Dialog<RepositorySettingsDialog>();
        Assert.True(harness.Ui.RunUntil(() => dialog.CanChangeSpeedUp, 15_000));
        Assert.True(harness.Ui.RunUntil(() => !dialog.IsWorking, 15_000));
        harness.Accept(dialog);
        harness.Finish(opening);
        harness.Ui.Drain(200);
        Assert.Equal("Repository settings saved", harness.Shell.Operations.Notice);
        Assert.Single(git.Applied);
        Assert.Single(git.Removed);
    }

    [Fact]
    public void Repository_settings_explain_why_part_of_the_speed_up_cannot_run_or_could_not_be_read()
    {
        var repo = GitSandbox.Init("remote-drive");
        using var harness = new HeaderHarness();
        var git = Record(harness);
        git.State = new GitSpeedUpState(false, "Git's file monitor does not run on a network drive.", false, false, true);
        harness.Open(repo);
        var opening = harness.Execute(RepositoryCommands.RepositorySettings);
        var dialog = harness.Dialog<RepositorySettingsDialog>();
        Assert.True(harness.Ui.RunUntil(() => dialog.CanChangeSpeedUp, 15_000));
        // The untracked cache alone counts as on where no file monitor can run.
        Assert.True(dialog.SpeedUp);
        if (OsInfo.Current != OsFamily.Linux)
            Assert.Equal("Git's file monitor does not run on a network drive. The untracked-files cache still speeds up Git here.",
                dialog.SpeedUpHint);
        dialog.Cancel();
        harness.Finish(opening);

        git.Failure = new GitException("A bare repository has no working files to speed up.", -1);
        opening = harness.Execute(RepositoryCommands.RepositorySettings);
        dialog = harness.Dialog<RepositorySettingsDialog>();
        Assert.True(harness.Ui.RunUntil(() => dialog.SpeedUpHint == "A bare repository has no working files to speed up.", 15_000));
        Assert.False(dialog.CanChangeSpeedUp);
        dialog.Cancel();
        harness.Finish(opening);
    }

    // ------------------------------------------------------------------ the one-time offer

    [Fact]
    public void The_offer_asks_once_after_the_startup_open_and_counts_folders_that_exist()
    {
        var first = GitSandbox.Init("first");
        var second = GitSandbox.Init("second");
        var gone = Path.Combine(GitSandbox.NewDirectory("gone"), "gone");
        using var harness = new HeaderHarness(settings =>
        {
            settings.SpeedUpGitOffered = false;
            settings.Recent.Add(new RecentRepository(Path.Combine(first, ".git"), first, first));
            settings.Recent.Add(new RecentRepository(Path.Combine(second, ".git"), second, second));
            settings.Recent.Add(new RecentRepository(Path.Combine(gone, ".git"), gone, gone));
        });
        // The startup open of the most recent checkout comes first; the question follows it.
        harness.WaitForCheckout(first);
        Assert.True(harness.Ui.RunUntil(() => harness.Shell.Operations.Notice != null, 15_000));
        Assert.Equal("Speed up Git for 2 repositories in your list?", harness.Shell.Operations.Notice);
        Assert.Equal(["Speed up", "Not now"], harness.Shell.Status.NoticeButtons.Select(button => button.Label));
        Assert.Equal("Keep Git as it is. Repository settings can turn it on later.", harness.Shell.Status.NoticeButtons[1].Tooltip);
        Assert.True(harness.Settings.Current.SpeedUpGitOffered);

        harness.Shell.Status.NoticeButtons[1].Run();
        Assert.Null(harness.Shell.Operations.Notice);
        Assert.False(harness.Shell.Operations.IsBusy);
        Assert.Empty(harness.Shell.Status.NoticeButtons);

        // Asked once: the saved settings remember it.
        Assert.True(harness.Ui.RunUntil(() => harness.Settings.FlushAsync().IsCompleted));
        var reloaded = new SettingsStore(harness.Settings.Location);
        reloaded.Load();
        Assert.True(reloaded.Current.SpeedUpGitOffered);
    }

    [Fact]
    public void An_empty_list_is_never_asked_about()
    {
        using var harness = new HeaderHarness(settings => settings.SpeedUpGitOffered = false);
        Assert.True(harness.Ui.RunUntil(() => harness.Settings.Current.SpeedUpGitOffered, 10_000));
        Assert.Null(harness.Shell.Operations.Notice);

        // A repository opened during that first start is not counted either.
        var repo = GitSandbox.Init("opened");
        using var started = new HeaderHarness(settings => settings.SpeedUpGitOffered = false);
        started.Open(repo);
        started.Ui.Drain(300);
        Assert.True(started.Settings.Current.SpeedUpGitOffered);
        Assert.Null(started.Shell.Operations.Notice);
    }

    [Fact]
    public void Speed_up_goes_through_the_list_one_at_a_time_and_skips_missing_folders_and_bare_repositories()
    {
        var first = GitSandbox.Init("first");
        var second = GitSandbox.Init("second");
        var gone = Path.Combine(GitSandbox.NewDirectory("gone"), "gone");
        var bare = Path.Combine(GitSandbox.NewDirectory("bare"), "bare.git");
        GitSandbox.Run(Path.GetDirectoryName(bare)!, "init", "--bare", "--quiet", bare);
        using var harness = new HeaderHarness(settings =>
        {
            settings.SpeedUpGitOffered = false;
            settings.Recent.Add(new RecentRepository(Path.Combine(first, ".git"), first, first));
            settings.Recent.Add(new RecentRepository(Path.Combine(gone, ".git"), gone, gone));
            settings.Recent.Add(new RecentRepository(bare, bare, bare));
            settings.Recent.Add(new RecentRepository(Path.Combine(second, ".git"), second, second));
        });
        var git = Record(harness);
        harness.WaitForCheckout(first);
        Assert.True(harness.Ui.RunUntil(() => harness.Shell.Status.NoticeButtons.Count == 2, 15_000));
        Assert.Equal("Speed up Git for 3 repositories in your list?", harness.Shell.Operations.Notice);
        var gate = git.Gate = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);

        harness.Shell.Status.NoticeButtons[0].Run();
        Assert.True(harness.Ui.RunUntil(() => git.Applied.Count == 1));
        // The title bar may still read remotes in the background meanwhile.
        var operation = harness.Shell.Operations.Running.Single(item => item.Text.StartsWith("Speeding up Git", StringComparison.Ordinal));
        Assert.Equal("Speeding up Git · 1 of 3 · first…", operation.Text);
        Assert.Equal(0, operation.Progress);
        Assert.False(operation.Options.Exclusive);
        Assert.True(operation.CanCancel);
        gate.SetResult();

        Assert.True(harness.Ui.RunUntil(() => !harness.Shell.Operations.IsBusy, 30_000));
        Assert.Equal([first, second], git.Applied, PathKeys.Comparer);
        // The missing folder was never counted; the bare repository has no working files.
        Assert.Equal("Git speed-ups turned on for 2 repositories · 1 bare repository skipped", harness.Shell.Operations.Notice);
        // The open repository was sped up with its own Git instance, so its writes share the write lock.
        Assert.Same(harness.Shell.Workspace.Session!.Git, git.Instances[0]);
    }

    [Fact]
    public void A_failed_repository_is_reported_with_details_and_the_others_still_run()
    {
        var first = GitSandbox.Init("first");
        var second = GitSandbox.Init("second");
        using var harness = new HeaderHarness(settings =>
        {
            settings.SpeedUpGitOffered = false;
            settings.Recent.Add(new RecentRepository(Path.Combine(first, ".git"), first, first));
            settings.Recent.Add(new RecentRepository(Path.Combine(second, ".git"), second, second));
        });
        var git = Record(harness);
        git.FailApplyIn = first;
        harness.WaitForCheckout(first);
        Assert.True(harness.Ui.RunUntil(() => harness.Shell.Status.NoticeButtons.Count == 2, 15_000));
        harness.Shell.Status.NoticeButtons[0].Run();
        Assert.True(harness.Ui.RunUntil(() => !harness.Shell.Operations.IsBusy && harness.Shell.Operations.HasError, 30_000));
        var error = harness.Shell.Operations.Error!;
        Assert.Equal("Git speed-ups could not be turned on for 1 of 2 repositories", error.Summary);
        Assert.Equal("first: error: could not lock config file .git/config: File exists", error.Details);
        Assert.Equal("Speed up Git", error.Operation);
        Assert.Equal([second], git.Applied, PathKeys.Comparer);
    }

    // ------------------------------------------------------------------ a write behind a speed-up

    [Fact]
    public void A_write_waiting_behind_a_speed_up_names_it_after_300_ms_and_gets_its_text_back()
    {
        var repo = GitSandbox.Init("orchard");
        using var harness = new HeaderHarness();
        var git = Record(harness);
        harness.Open(repo);
        var session = harness.Shell.Workspace.Session!;
        var gate = git.Gate = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var clock = System.Diagnostics.Stopwatch.StartNew();
        var speedUp = harness.Shell.SettingsFeature.SpeedUp.TurnOnAsync(session.Git, session.Location, "orchard");
        var commit = harness.Shell.Operations.Start("Committing…", OperationOptions.UncancellableWrite,
            TestContext.Current.CancellationToken);
        git.Waiting = 1;
        harness.Ui.RunUntil(() => false, 150);
        if (clock.ElapsedMilliseconds < 390)
            Assert.Equal("Committing…", commit.Text);

        Assert.True(harness.Ui.RunUntil(() => commit.Text == "Waiting for Git speed-ups on orchard…", 10_000), commit.Text);
        Assert.Same(commit, harness.Shell.Operations.Current);
        git.Waiting = 0;
        gate.SetResult();
        Assert.True(harness.Ui.RunUntil(() => speedUp.IsCompleted, 10_000));
        Assert.Equal("Committing…", commit.Text);
        commit.Complete();
        harness.Settle();
    }

    // ------------------------------------------------------------------ notice buttons

    [Fact]
    public void Notice_buttons_go_with_their_notice_and_run_once()
    {
        var tracker = new OperationTracker(InlineDispatcher.Instance);
        var runs = 0;
        var undo = new NoticeAction("Undo", () => runs++);
        tracker.ShowNotice("Git speed-ups turned on for orchard", [undo]);
        Assert.Equal([undo], tracker.NoticeActions);

        tracker.RunNoticeAction(undo);
        tracker.RunNoticeAction(undo);
        Assert.Equal(1, runs);
        Assert.Null(tracker.Notice);
        Assert.Empty(tracker.NoticeActions);

        tracker.ShowNotice("Git speed-ups turned on for orchard", [undo]);
        tracker.Start("Refreshing changes…", OperationOptions.BackgroundRead, TestContext.Current.CancellationToken).Complete();
        Assert.Equal([undo], tracker.NoticeActions);
        tracker.Start("Committing…", OperationOptions.Write, TestContext.Current.CancellationToken).Complete("Committed");
        Assert.Equal("Committed", tracker.Notice);
        Assert.Empty(tracker.NoticeActions);

        tracker.ShowNotice("Plain");
        Assert.Empty(tracker.NoticeActions);
        Assert.Throws<ArgumentException>(() => tracker.ShowNotice("Three", [undo, undo, undo]));
    }

    // ------------------------------------------------------------------ helpers

    private static RecordingSpeedUpGit Record(HeaderHarness harness)
    {
        var git = new RecordingSpeedUpGit();
        harness.Shell.SettingsFeature.SpeedUp.Git = git;
        return git;
    }

    private static string? Local(string directory, string key)
    {
        var (code, output, _) = GitSandbox.TryRun(directory, "config", "--local", "--get", key);
        return code == 0 ? output : null;
    }

    private static void StopDaemon(string checkout)
    {
        if ((OperatingSystem.IsWindows() || OperatingSystem.IsMacOS()) && Directory.Exists(checkout))
            GitSandbox.TryRun(checkout, "fsmonitor--daemon", "stop");
    }

    /// <summary>Records the speed-up calls instead of running Git; can hold an apply until released.</summary>
    private sealed class RecordingSpeedUpGit : ISpeedUpGit
    {
        private readonly object _gate = new();
        public List<string> Applied { get; } = [];
        public List<string> Removed { get; } = [];
        public List<GitRepository> Instances { get; } = [];
        public GitSpeedUpState State { get; set; } = new(true, null, false, false, false);
        public Exception? Failure { get; set; }
        public string? FailApplyIn { get; set; }
        public TaskCompletionSource? Gate { get; set; }
        public int Waiting { get; set; }

        public Task<GitSpeedUpState> ReadAsync(GitRepository git, RepositoryLocation location, CancellationToken token) =>
            Failure is { } failure ? Task.FromException<GitSpeedUpState>(failure) : Task.FromResult(State);

        public async Task<GitSpeedUpResult> ApplyAsync(GitRepository git, RepositoryLocation location)
        {
            var path = location.WorktreePath!;
            if (FailApplyIn != null && PathKeys.Same(path, FailApplyIn))
                throw new GitException("error: could not lock config file .git/config: File exists", 255);
            lock (_gate)
            {
                Applied.Add(path);
                Instances.Add(git);
            }
            if (Gate is { } gate)
                await gate.Task.ConfigureAwait(false);
            return new GitSpeedUpResult(true, true, 0);
        }

        public Task RemoveAsync(GitRepository git, RepositoryLocation location)
        {
            lock (_gate)
                Removed.Add(location.WorktreePath!);
            return Task.CompletedTask;
        }

        public int WritesWaitingBehind(GitRepository git, RepositoryLocation location) => Waiting;
    }
}
