using SimpleGit.Core;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Header;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Selectors;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Shell;
using SimpleGit.Workspace.Threading;

namespace SimpleGit.Workspace.Tests;

public sealed class SyncRulesTests
{
    private static readonly string[] Origin = ["origin"];

    private static RepositoryStatus Status(int ahead = 0, int behind = 0, string? upstream = "origin/main", string? branch = "main",
        string? head = "0123456789012345678901234567890123456789", string? operation = null) =>
        new(head, branch, upstream, ahead, behind, [], operation);

    [Fact]
    public void Nothing_open_hides_the_button()
    {
        var state = SyncRules.Compute(null, true, Origin);
        Assert.Equal(SyncVerb.None, state.Verb);
        Assert.False(state.IsVisible);
        Assert.False(state.CanFetch);
    }

    [Theory]
    // R32 order: resolve, (no remote: configure), push, pull, publish, fetch; level with the upstream fetches (correction 4).
    [InlineData(1, 0, "origin/main", "main", SyncVerb.Push, "Push", "↑1")]
    [InlineData(0, 3, "origin/main", "main", SyncVerb.Pull, "Pull", "↓3")]
    [InlineData(0, 0, "origin/main", "main", SyncVerb.Fetch, "Fetch", "")]
    [InlineData(0, 0, null, "main", SyncVerb.Publish, "Publish", "")]
    [InlineData(2, 1, "origin/main", "main", SyncVerb.Resolve, "Resolve", "↑2 ↓1")]
    [InlineData(0, 0, null, null, SyncVerb.Fetch, "Fetch", "")]
    [InlineData(12, 0, "origin/main", "main", SyncVerb.Push, "Push", "↑12")]
    public void The_verb_follows_R32(int ahead, int behind, string? upstream, string? branch, SyncVerb verb, string label, string counts)
    {
        var state = SyncRules.Compute(Status(ahead, behind, upstream, branch), true, Origin);
        Assert.Equal(verb, state.Verb);
        Assert.Equal(label, state.Label);
        Assert.Equal(counts, state.Counts);
    }

    [Fact]
    public void Level_with_the_upstream_the_verb_is_fetch_and_pull_stays_in_the_menu()
    {
        // The commits card says "Up to date with origin/main": the button offers what can bring something new.
        var state = SyncRules.Compute(Status(), true, Origin);
        Assert.Equal(SyncVerb.Fetch, state.Verb);
        Assert.Equal("Fetch", state.Label);
        Assert.Equal("IconFetch", state.Icon);
        Assert.Equal("Fetch from origin\n0 ahead · 0 behind origin/main at last fetch", state.Tooltip);
        Assert.Equal(SyncCardKind.UpToDate, state.Card);
        Assert.Equal("Up to date with origin/main", state.Summary);
        Assert.True(state.CanFetch);
        Assert.True(state.CanPull);
        Assert.Contains("Nothing to push", state.PushBlocked, StringComparison.Ordinal);
        // Behind, it pulls; with no upstream it publishes; without a working tree or a branch it fetches as before.
        Assert.Equal(SyncVerb.Pull, SyncRules.Compute(Status(behind: 1), true, Origin).Verb);
        Assert.Equal(SyncVerb.Publish, SyncRules.Compute(Status(upstream: null), true, Origin).Verb);
        Assert.Equal(SyncCardKind.Message, SyncRules.Compute(Status(upstream: null, branch: null), true, Origin).Card);
    }

    [Fact]
    public void An_operation_in_progress_resolves_in_a_terminal()
    {
        var state = SyncRules.Compute(Status(operation: "Merge in progress"), true, Origin);
        Assert.Equal(SyncVerb.Resolve, state.Verb);
        Assert.Equal("", state.Counts);
        Assert.StartsWith("Merge in progress", state.Tooltip, StringComparison.Ordinal);
        Assert.False(state.CanPull);
        Assert.False(state.CanPush);
        Assert.False(state.CanRewrite);
    }

    [Fact]
    public void Without_remotes_the_verb_is_add_remote()
    {
        var state = SyncRules.Compute(Status(upstream: null), true, []);
        Assert.Equal(SyncVerb.Configure, state.Verb);
        Assert.Equal("Add remote…", state.Label);
        Assert.Equal("Add a remote first", state.FetchBlocked);
        Assert.Contains("Local only", state.Tooltip, StringComparison.Ordinal);
    }

    [Fact]
    public void Unknown_remotes_show_a_neutral_pending_state_not_add_remote()
    {
        // Inconsistency 11: R32 showed "Add remote…" until the remotes were read.
        var state = SyncRules.Compute(Status(upstream: null), true, null);
        Assert.Equal(SyncVerb.Pending, state.Verb);
        Assert.False(state.IsActionable);
        Assert.Equal(SyncRules.ReadingRemotes, state.FetchBlocked);
        // A verb that does not depend on remotes is shown at once.
        Assert.Equal(SyncVerb.Resolve, SyncRules.Compute(Status(1, 1), true, null).Verb);
    }

    [Fact]
    public void A_bare_repository_fetches_and_never_pulls_or_pushes()
    {
        var state = SyncRules.Compute(new RepositoryStatus("0123456789012345678901234567890123456789", null, null, 0, 0, [], null), false, Origin);
        Assert.Equal(SyncVerb.Fetch, state.Verb);
        Assert.Contains("Bare repository", state.Tooltip, StringComparison.Ordinal);
        Assert.False(state.CanPull);
        Assert.False(state.CanPush);
        Assert.True(state.CanFetch);
    }

    [Fact]
    public void Push_is_blocked_with_a_reason_when_it_cannot_succeed()
    {
        Assert.Contains("Pull first", SyncRules.Compute(Status(0, 2), true, Origin).PushBlocked, StringComparison.Ordinal);
        Assert.Contains("Nothing to push", SyncRules.Compute(Status(0, 0), true, Origin).PushBlocked, StringComparison.Ordinal);
        Assert.Contains("no commits", SyncRules.Compute(Status(upstream: null, head: null), true, Origin).PushBlocked, StringComparison.Ordinal);
        var publish = SyncRules.Compute(Status(upstream: null), true, Origin);
        Assert.True(publish.CanPush);
        Assert.True(publish.PushPublishes);
        Assert.Contains("diverged", SyncRules.Compute(Status(1, 1), true, Origin).PullBlocked, StringComparison.Ordinal);
    }

    [Theory]
    // Inconsistency 1: the item now follows the handler's rule, so a diverged branch within 5 commits is eligible.
    [InlineData(0, 1, true)]
    [InlineData(0, 5, true)]
    [InlineData(1, 1, true)]
    [InlineData(5, 5, true)]
    [InlineData(0, 0, false)]
    [InlineData(3, 0, false)]
    [InlineData(0, 6, false)]
    [InlineData(6, 1, false)]
    public void Rewrite_is_offered_behind_one_to_five_and_ahead_at_most_five(int ahead, int behind, bool expected)
    {
        Assert.Equal(expected, SyncRules.CanRewrite(Status(ahead, behind), true, hasRemote: true));
        Assert.Equal(expected, SyncRules.Compute(Status(ahead, behind), true, Origin).CanRewrite);
    }

    [Fact]
    public void Rewrite_needs_a_tracked_branch_a_head_a_worktree_and_no_operation()
    {
        Assert.False(SyncRules.CanRewrite(Status(0, 1, upstream: null), true, true));
        Assert.False(SyncRules.CanRewrite(Status(0, 1, branch: null), true, true));
        Assert.False(SyncRules.CanRewrite(Status(0, 1, head: null), true, true));
        Assert.False(SyncRules.CanRewrite(Status(0, 1, operation: "Rebase in progress"), true, true));
        Assert.False(SyncRules.CanRewrite(Status(0, 1), false, true));
        Assert.False(SyncRules.CanRewrite(Status(0, 1), true, false));
    }

    [Fact]
    public void The_view_model_relabels_push_as_publish_and_routes_the_primary_segment()
    {
        var registry = new CommandRegistry(OsFamily.Windows);
        RepositoryCommands.Register(registry);
        WorkspaceCommands.Register(registry);
        SettingsCommands.Register(registry);
        var sync = new SyncViewModel(registry);
        sync.Apply(SyncRules.Compute(Status(upstream: null), true, Origin));
        Assert.Equal("Publish…", registry[RepositoryCommands.Push].Label);
        Assert.Equal(RepositoryCommands.Push, sync.VerbCommand);
        sync.Apply(SyncRules.Compute(Status(1, 0), true, Origin));
        Assert.Equal("Push", registry[RepositoryCommands.Push].Label);
        sync.Apply(SyncRules.Compute(Status(upstream: null), true, []));
        Assert.Equal(SettingsCommands.ConfigureRemote, sync.VerbCommand);
        sync.Apply(SyncRules.Compute(Status(1, 1), true, Origin));
        Assert.Equal(WorkspaceCommands.OpenTerminal, sync.VerbCommand);
        sync.Apply(SyncRules.Compute(Status(upstream: null), true, null));
        Assert.Null(sync.VerbCommand);
        Assert.Equal(SyncRules.ReadingRemotes, registry[RepositoryCommands.SyncPrimary].Tooltip);
    }
}

public sealed class WorktreeRulesTests
{
    private static Worktree Tree(string path, bool main = false, bool bare = false, bool locked = false, bool prunable = false,
        string? branch = "b") => new(path, "0123456789", branch, main, bare, branch == null, locked, locked ? "why" : null, prunable,
        prunable ? "gone" : null);

    [Fact]
    public void Actions_follow_R32_per_row()
    {
        var main = Tree(@"C:\r\main", main: true);
        var bare = Tree(@"C:\r\repo.git", main: true, bare: true, branch: null);
        var linked = Tree(@"C:\r\wt");
        var locked = Tree(@"C:\r\locked", locked: true);
        var missing = Tree(@"C:\r\gone", prunable: true);
        foreach (var tree in new[] { main, bare, missing })
        {
            Assert.False(WorktreeRules.CanLock(tree));
            Assert.False(WorktreeRules.CanMove(tree));
            Assert.False(WorktreeRules.CanUnlock(tree));
            Assert.False(WorktreeRules.CanDelete(tree));
        }
        Assert.True(WorktreeRules.CanLock(linked) && WorktreeRules.CanMove(linked) && WorktreeRules.CanDelete(linked));
        Assert.False(WorktreeRules.CanUnlock(linked));
        Assert.True(WorktreeRules.CanUnlock(locked));
        Assert.False(WorktreeRules.CanLock(locked) || WorktreeRules.CanMove(locked) || WorktreeRules.CanDelete(locked));
    }

    [Fact]
    public void Deleting_the_open_worktree_falls_back_to_the_main_checkout_or_another_present_one()
    {
        var main = Tree(@"C:\r\main", main: true);
        var a = Tree(@"C:\r\a");
        var b = Tree(@"C:\r\b");
        var gone = Tree(@"C:\r\gone", prunable: true);
        Assert.Same(main, WorktreeRules.DeleteFallback([main, a, b], a));
        Assert.Same(b, WorktreeRules.DeleteFallback([main with { IsPrunable = true }, a, gone, b], a));
        Assert.Null(WorktreeRules.DeleteFallback([gone, a], a));
    }

    [Fact]
    public void Move_puts_the_worktree_inside_an_existing_folder_and_refuses_an_existing_target()
    {
        var root = GitSandbox.NewDirectory("move");
        var tree = Tree(Path.Combine(root, "wt"));
        Directory.CreateDirectory(Path.Combine(root, "parent"));
        Assert.Equal(Path.Combine(root, "parent", "wt"), WorktreeRules.MoveDestination(tree, Path.Combine(root, "parent")));
        Assert.Equal(Path.Combine(root, "new-name"), WorktreeRules.MoveDestination(tree, Path.Combine(root, "new-name")));
        Directory.CreateDirectory(Path.Combine(root, "parent", "wt"));
        var error = Assert.Throws<IOException>(() => WorktreeRules.MoveDestination(tree, Path.Combine(root, "parent")));
        Assert.Equal("An item already exists at the destination path.", error.Message);
        Assert.Throws<IOException>(() => WorktreeRules.MoveDestination(tree, "  "));
    }

    [Fact]
    public void A_new_folder_must_be_missing_or_empty()
    {
        var root = GitSandbox.NewDirectory("folder");
        Assert.Null(WorktreeRules.NewFolderProblem(Path.Combine(root, "new")));
        Assert.Null(WorktreeRules.NewFolderProblem(root));
        File.WriteAllText(Path.Combine(root, "file.txt"), "x");
        Assert.NotNull(WorktreeRules.NewFolderProblem(root));
        Assert.NotNull(WorktreeRules.NewFolderProblem(Path.Combine(root, "file.txt")));
    }
}

public sealed class RepositoryRegistryTests
{
    private static readonly GitAuthentication Gcm = new(GitAuthenticationKind.HttpsGcm);

    [Fact]
    public void Removing_a_repository_forgets_its_entries_identity_and_authentication()
    {
        // Inconsistency 10: R32 left AuthorByRepository and RemoteAuthentications behind.
        static string P(string path) => TestPaths.Rooted(path);
        var settings = new AppSettings();
        settings.Recent.Add(new RecentRepository(P(@"C:\dev\orchard\.git"), P(@"C:\dev\orchard"), P(@"C:\dev\wt\hotfix"), "Orchard"));
        settings.Recent.Add(new RecentRepository(P(@"C:\dev\atlas\.git"), P(@"C:\dev\atlas"), P(@"C:\dev\atlas")));
        settings.Recent.Add(new RecentRepository(P("c:/dev/orchard/.git/"), P(@"C:\dev\orchard"), P(@"C:\dev\orchard")));
        settings.AuthorByRepository[P(@"C:\dev\orchard\.git")] = new GitIdentity("A", "a@example.invalid");
        settings.AuthorByRepository[P(@"C:\dev\atlas\.git")] = new GitIdentity("B", "b@example.invalid");
        settings.RemoteAuthentications.Add(new SavedRemoteAuthentication(P(@"C:\dev\orchard\.git"), "origin", Gcm));
        settings.RemoteAuthentications.Add(new SavedRemoteAuthentication(P(@"C:\dev\atlas\.git"), "origin", Gcm));
        // Paths compare as PathKeys does: ignoring case on Windows and macOS, with case on Linux. Every system ignores a
        // trailing separator, and Windows also takes / for \.
        var otherCase = P(@"C:\DEV\Orchard\.git\");
        if (OperatingSystem.IsLinux())
        {
            Assert.Null(RepositoryRegistry.RemoveEntry(settings, otherCase));
            Assert.Equal(3, settings.Recent.Count);
        }
        var removed = OperatingSystem.IsLinux() ? P(@"C:\dev\orchard\.git\") : otherCase;

        Assert.Equal("Orchard", RepositoryRegistry.RemoveEntry(settings, removed));
        RepositoryPreferences.Forget(settings, removed);
        Assert.Equal([P(@"C:\dev\atlas\.git")], settings.Recent.Select(entry => entry.CommonDirectory));
        Assert.Equal([P(@"C:\dev\atlas\.git")], settings.AuthorByRepository.Keys);
        Assert.Equal([P(@"C:\dev\atlas\.git")], settings.RemoteAuthentications.Select(item => item.CommonDirectory));
        Assert.Null(RepositoryRegistry.RemoveEntry(settings, P(@"C:\dev\nothing\.git")));
    }

    [Fact]
    public void Saved_authentication_keeps_the_latest_per_remote_and_git_defaults_removes_it()
    {
        var settings = new AppSettings();
        var key = new GitAuthentication(GitAuthenticationKind.OpenSshAgent, @"C:\ssh.exe");
        settings.RemoteAuthentications.Add(new SavedRemoteAuthentication(@"C:\r\.git", "origin", Gcm));
        settings.RemoteAuthentications.Add(new SavedRemoteAuthentication(@"C:\r\.git", "origin", key));
        settings.RemoteAuthentications.Add(new SavedRemoteAuthentication(@"C:\other\.git", "origin", Gcm));
        Assert.Equal(key, RemoteAuthenticationStore.ForRepository(settings, @"C:\r\.git")["origin"]);
        Assert.Equal(key, RemoteAuthenticationStore.Get(settings, @"C:\r\.git", "origin"));
        RemoteAuthenticationStore.Set(settings, @"C:\r\.git", "origin", new GitAuthentication(GitAuthenticationKind.GitDefaults));
        Assert.Null(RemoteAuthenticationStore.Get(settings, @"C:\r\.git", "origin"));
        RemoteAuthenticationStore.Set(settings, @"C:\r\.git", "upstream", Gcm);
        Assert.Equal(Gcm, RemoteAuthenticationStore.Get(settings, @"C:\r\.git", "upstream"));
        Assert.Single(RemoteAuthenticationStore.ForRepository(settings, @"C:\other\.git"));
    }

    [Theory]
    [InlineData("https://github.com/team/orchard.git", "orchard")]
    [InlineData("https://github.com/team/orchard/", "orchard")]
    [InlineData("git@github.com:team/orchard.git", "orchard")]
    [InlineData("ssh://git@host:22/srv/atlas.git", "atlas")]
    [InlineData(@"C:\repos\site.git", "site")]
    [InlineData("  ", null)]
    public void The_clone_folder_is_named_after_the_repository(string url, string? name)
    {
        Assert.Equal(name, RepositoryRegistry.RepositoryNameFromUrl(url));
    }

    [Fact]
    public void Worktree_folders_are_suggested_next_to_the_main_checkout()
    {
        Assert.Equal(Path.Combine(TestPaths.Rooted(@"C:\dev"), "orchard-redirect-cleanup"),
            RepositoryRegistry.SuggestWorktreeFolder(TestPaths.Rooted(@"C:\dev\orchard"), "orchard", "feature/redirect-cleanup"));
        Assert.Equal("a-b", RepositoryRegistry.Slug("x/a b"));
    }

    [Theory]
    [InlineData("feature/x", true)]
    [InlineData("release-1.2", true)]
    [InlineData("", false)]
    [InlineData("has space", false)]
    [InlineData("-dash", false)]
    [InlineData("a..b", false)]
    [InlineData("a.lock", false)]
    [InlineData("a/", false)]
    [InlineData("a/.hidden", false)]
    [InlineData("a~1", false)]
    [InlineData("HEAD", false)]
    [InlineData("x@{y", false)]
    public void Branch_names_are_checked_before_a_write(string name, bool valid)
    {
        Assert.Equal(valid, RepositoryRegistry.BranchNameProblem(name) == null);
    }
}

public sealed class CloseGuardTests
{
    private readonly ManualTime _time = new();

    [Fact]
    public void Closing_is_immediate_without_a_write_and_cancels_reads()
    {
        var tracker = new OperationTracker(InlineDispatcher.Instance, _time);
        var guard = new CloseGuard(tracker, InlineDispatcher.Instance);
        var read = tracker.Start("Reading commits…", OperationOptions.BackgroundRead);
        Assert.True(guard.RequestClose(() => throw new InvalidOperationException("not deferred")));
        Assert.True(read.Token.IsCancellationRequested);
    }

    [Fact]
    public void A_cancellable_write_is_cancelled_and_the_window_closes_when_it_stopped()
    {
        var tracker = new OperationTracker(InlineDispatcher.Instance, _time);
        var guard = new CloseGuard(tracker, InlineDispatcher.Instance);
        var fetch = tracker.Start("Fetching…", OperationOptions.Write);
        var closed = 0;
        Assert.False(guard.RequestClose(() => closed++));
        Assert.True(fetch.Token.IsCancellationRequested);
        Assert.Equal(0, closed);
        fetch.Cancelled();
        Assert.Equal(1, closed);
        Assert.False(guard.IsClosePending);
    }

    [Fact]
    public void A_write_that_must_finish_finishes_first_and_says_the_window_will_close()
    {
        var tracker = new OperationTracker(InlineDispatcher.Instance, _time);
        var guard = new CloseGuard(tracker, InlineDispatcher.Instance);
        var push = tracker.Start("Pushing main…", OperationOptions.UncancellableWrite);
        var closed = 0;
        Assert.False(guard.RequestClose(() => closed++));
        Assert.False(guard.RequestClose(() => closed++));
        Assert.False(push.Token.IsCancellationRequested);
        Assert.Equal("Pushing main…" + CloseGuard.ClosingSuffix, push.Text);
        // A read starting meanwhile does not close the window early; finishing the write does.
        tracker.Start("Refreshing…", OperationOptions.BackgroundRead).Complete();
        Assert.Equal(0, closed);
        push.Complete();
        Assert.Equal(1, closed);
    }
}

public sealed class CloneDialogTests
{
    private sealed class Choice(TextField url) : IAuthenticationChoice
    {
        public TextField Url { get; } = url;
        public Dialogs.CheckField Mode { get; } = new("Use Git Credential Manager");
        public IReadOnlyList<Dialogs.FormField> Fields => [Mode];
        public GitAuthentication? Authentication => Mode.IsChecked ? new GitAuthentication(GitAuthenticationKind.HttpsGcm) : null;
    }

    [Fact]
    public void The_authentication_slot_receives_the_url_field_and_follows_it()
    {
        Choice? created = null;
        var dialog = new CloneDialog(@"C:\dev", url => created = new Choice(url));
        Assert.Same(dialog.Url, created!.Url);
        Assert.Same(created.Mode, dialog.Fields[2]);
        dialog.Url.Text = "https://github.com/team/orchard.git";
        Assert.Equal(Path.Combine(@"C:\dev", "orchard"), dialog.Destination.Text);
        created.Mode.IsChecked = true;
        Assert.Equal(GitAuthenticationKind.HttpsGcm, dialog.Authentication!.Authentication!.Kind);
        Assert.Null(new CloneDialog(null, null).Authentication);
    }
}

public sealed class HeaderSelectorTests
{
    [Fact]
    public void Branch_rows_show_upstream_counts_and_where_they_are_checked_out()
    {
        var item = new BranchItem(new BranchReference("feature/x", TestPaths.Rooted(@"C:\wt\x")), false, TestPaths.Rooted(@"C:\main"),
            new BranchTracking("origin/feature/x", 1, 2));
        Assert.Equal("origin ↑1 ↓2", item.Detail);
        Assert.Equal("upstream/other ↑3", new BranchItem(new BranchReference("x", null), false, null, new BranchTracking("upstream/other", 3, 0)).Detail);
        Assert.Equal("Checked out in x", item.Subtitle);
        Assert.True(item.IsCheckedOutElsewhere(TestPaths.Rooted(@"C:\main")));
        Assert.False(item.IsCheckedOutElsewhere(TestPaths.Rooted(@"C:\wt\x\")));
        var gone = new BranchItem(new BranchReference("old", null), false, @"C:\main", new BranchTracking("origin/old", null, null));
        Assert.Equal("origin/old (gone)", gone.Detail);
        Assert.Null(new BranchItem(new BranchReference("local", null), false, @"C:\main").Detail);
    }

    [Fact]
    public void A_flyout_opens_on_the_current_item_even_when_its_cached_rows_marked_another()
    {
        static BranchItem[] Rows(string current) =>
            new[] { "alpha", "beta", "gamma", "delta" }.Select(name => new BranchItem(new BranchReference(name, null), name == current, null)).ToArray();
        var selector = new SelectorViewModel<BranchItem>(InlineDispatcher.Instance, "Branches", "Filter", "None", null, null,
            _ => Task.CompletedTask);

        selector.SetItems(Rows("gamma"));
        selector.Opened();
        Assert.Equal("gamma", selector.Highlighted?.Key);

        // The cached rows marked "beta" current; the re-read rows mark "delta": the highlight follows to "delta".
        selector.Closed();
        selector.SetItems(Rows("beta"));
        selector.Opened();
        Assert.Equal("beta", selector.Highlighted?.Key);
        selector.SetItems(Rows("delta"));
        Assert.Equal("delta", selector.Highlighted?.Key);

        // A highlight the user moved stays on its row when the rows are re-read.
        selector.Move(-1);
        Assert.Equal("gamma", selector.Highlighted?.Key);
        selector.SetItems(Rows("delta"));
        Assert.Equal("gamma", selector.Highlighted?.Key);

        // Typing moves it to the first match; clearing the filter goes back to the current item.
        selector.Filter = "a";
        Assert.Equal("alpha", selector.Highlighted?.Key);
        selector.Filter = "";
        Assert.Equal("delta", selector.Highlighted?.Key);
    }

    [Fact]
    public void A_current_row_says_current_once()
    {
        var current = new BranchItem(new BranchReference("main", @"C:\main"), true, @"C:\main");
        Assert.Equal("main, Current", current.AccessibleName);
        Assert.Equal("main", new BranchItem(new BranchReference("main", null), false, @"C:\main").AccessibleName);
    }

    [Fact]
    public void A_registered_repository_whose_folders_are_gone_is_missing()
    {
        var root = GitSandbox.NewDirectory("registry");
        var present = RepositoryItem.Check(new RecentRepository(Path.Combine(root, ".git"), root, Path.Combine(root, "gone")), false);
        Assert.False(present.IsMissing);
        Assert.Equal(root, present.OpenPath);
        var gone = Path.Combine(root, "nothing");
        var missing = RepositoryItem.Check(new RecentRepository(Path.Combine(gone, ".git"), gone, gone), false);
        Assert.True(missing.IsMissing);
        Assert.False(missing.IsEnabled);
        Assert.Contains("Missing", missing.Tags);
    }

    [Fact]
    public void RequestClose_closes_only_an_open_selector()
    {
        var closes = 0;
        var selector = new SelectorViewModel<RepositoryItem>(InlineDispatcher.Instance, "R", "Find", "None", null, null, _ => Task.CompletedTask);
        selector.CloseRequested += () => closes++;
        selector.RequestClose();
        Assert.Equal(0, closes);
        selector.Opened();
        selector.RequestClose();
        Assert.Equal(1, closes);
    }
}
