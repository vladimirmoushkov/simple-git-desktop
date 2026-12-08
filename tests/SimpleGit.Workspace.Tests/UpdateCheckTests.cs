using System.Net.Http;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Shell;
using SimpleGit.Workspace.Threading;

namespace SimpleGit.Workspace.Tests;

/// <summary>An HTTP client that never touches the network: it records each request and answers as told.</summary>
internal sealed class FakeHttp : IHttpFetcher
{
    private readonly List<(Uri Uri, string UserAgent, string Accept)> _requests = [];

    public Func<CancellationToken, Task<HttpTextResponse>> Answer { get; set; } = _ => Ok(Release("v0.35.0"));

    public IReadOnlyList<(Uri Uri, string UserAgent, string Accept)> Requests
    {
        get { lock (_requests) return _requests.ToArray(); }
    }

    public Task<HttpTextResponse> GetTextAsync(Uri uri, string userAgent, string accept, CancellationToken token)
    {
        lock (_requests)
            _requests.Add((uri, userAgent, accept));
        return Answer(token);
    }

    public static Task<HttpTextResponse> Ok(string body) => Task.FromResult(new HttpTextResponse(200, body));

    /// <summary>The fields of GitHub's answer the check reads, with others around them as GitHub sends.</summary>
    public static string Release(string tag, bool draft = false, bool prerelease = false, string? url = null) =>
        $$"""
        {"url":"https://api.github.com/repos/vladimirmoushkov/simple-git-desktop/releases/1","id":1,
         "html_url":"{{url ?? $"https://github.com/vladimirmoushkov/simple-git-desktop/releases/tag/{tag}"}}",
         "tag_name":"{{tag}}","name":"Simple Git Desktop {{tag}}","draft":{{(draft ? "true" : "false")}},
         "prerelease":{{(prerelease ? "true" : "false")}},"assets":[],"body":"Notes"}
        """;
}

/// <summary>An update check over throwaway settings, a manual clock, a recording launcher and a fake HTTP client.</summary>
internal sealed class UpdateFixture : IDisposable
{
    private readonly string _root = Directory.CreateDirectory(
        Path.Combine(Path.GetTempPath(), "simplegit-update-tests", Guid.NewGuid().ToString("N"))).FullName;

    public UpdateFixture(Action<AppSettings>? seed = null, string running = "0.34.0", bool enable = true, IUiDispatcher? dispatcher = null)
    {
        Ui = dispatcher ?? InlineDispatcher.Instance;
        Store = new SettingsStore(new SettingsLocation(Path.Combine(_root, "settings.json")));
        Store.Load();
        if (seed != null)
            Store.Update(seed);
        Operations = new OperationTracker(Ui, Time);
        Check = New(running, enable);
    }

    public ManualTime Time { get; } = new();
    public IUiDispatcher Ui { get; }
    public SettingsStore Store { get; }
    public OperationTracker Operations { get; }
    public TestShell.RecordingLauncher Launcher { get; } = new();
    public FakeHttp Http { get; } = new();
    public UpdateCheck Check { get; private set; }

    /// <summary>Another check over the same settings and clock, as after a restart.</summary>
    public UpdateCheck New(string running = "0.34.0", bool enable = true, bool packaged = false)
    {
        var check = new UpdateCheck(Store, Operations, Launcher, Ui, Time)
        {
            Packaged = packaged,
            Running = ReleaseVersion.Parse(running)
        };
        if (enable)
            check.Enable(Http);
        return check;
    }

    public UpdateCheck Restart(string running = "0.34.0")
    {
        Check.Dispose();
        return Check = New(running);
    }

    public void Dispose()
    {
        Check.Dispose();
        Store.FlushAsync().Wait(TimeSpan.FromSeconds(5));
        try { Directory.Delete(_root, recursive: true); }
        catch (IOException) { }
    }
}

/// <summary>A UI thread whose posted work waits until the test drains it.</summary>
internal sealed class QueueDispatcher : IUiDispatcher
{
    private readonly Queue<Action> _queue = new();
    public bool CheckAccess() => true;
    public void Post(Action action) { lock (_queue) _queue.Enqueue(action); }

    public void Drain()
    {
        while (true)
        {
            Action next;
            lock (_queue)
            {
                if (_queue.Count == 0)
                    return;
                next = _queue.Dequeue();
            }
            next();
        }
    }
}

public sealed class ReleaseVersionTests
{
    [Theory]
    [InlineData("0.35.0", "0.34.0")]
    [InlineData("v0.35.0", "0.34.9")]
    [InlineData("0.34.1", "0.34.0")]
    [InlineData("1.0.0", "0.99.99")]
    [InlineData("0.10.0", "0.9.0")]
    [InlineData("0.35.0", "0.35.0-beta.1")]
    [InlineData("0.35.0-beta.2", "0.35.0-beta.1")]
    [InlineData("0.35.0-beta.10", "0.35.0-beta.9")]
    [InlineData("0.35.0-beta", "0.35.0-alpha")]
    [InlineData("0.35.0-rc.1", "0.35.0-1")]
    [InlineData("0.35.0-beta.1.1", "0.35.0-beta.1")]
    public void Newer_versions_compare_greater(string newer, string older)
    {
        var high = ReleaseVersion.Parse(newer);
        var low = ReleaseVersion.Parse(older);
        Assert.NotNull(high);
        Assert.NotNull(low);
        Assert.True(high > low, $"{newer} > {older}");
        Assert.False(low > high, $"{older} > {newer}");
        Assert.True(high.CompareTo(low) > 0 && low.CompareTo(high) < 0);
    }

    [Theory]
    [InlineData("0.34.0", "0.34.0")]
    [InlineData("v0.34.0", "0.34.0")]
    [InlineData("V0.34.0", "0.34.0+4e5c8b6")]
    [InlineData("0.34.0+build.7", "0.34.0+other")]
    public void Equal_versions_are_equal(string left, string right)
    {
        var a = ReleaseVersion.Parse(left);
        var b = ReleaseVersion.Parse(right);
        Assert.NotNull(a);
        Assert.Equal(0, a.CompareTo(b));
        Assert.False(a > b);
        Assert.False(b > a);
    }

    [Theory]
    [InlineData(null)]
    [InlineData("")]
    [InlineData("   ")]
    [InlineData("latest")]
    [InlineData("v")]
    [InlineData("1")]
    [InlineData("1.2")]
    [InlineData("1.2.3.4")]
    [InlineData("1.2.x")]
    [InlineData("01.2.3")]
    [InlineData("1.2.3-")]
    [InlineData("1.2.3-beta..1")]
    [InlineData("1.2.3-01")]
    [InlineData("1.2.3+")]
    [InlineData("1.2.3-beta_1")]
    [InlineData("-1.2.3")]
    [InlineData("1.2.99999999999")]
    [InlineData("release-0.35.0")]
    [InlineData("<script>")]
    public void Garbage_is_not_a_version(string? text) => Assert.Null(ReleaseVersion.Parse(text));

    [Fact]
    public void Parts_and_text_round_trip_without_v_or_build_metadata()
    {
        Assert.Equal(new ReleaseVersion(0, 35, 0, "beta.1"), ReleaseVersion.Parse("v0.35.0-beta.1+abc"));
        Assert.Equal("0.35.0-beta.1", ReleaseVersion.Parse("v0.35.0-beta.1+abc")!.ToString());
        Assert.Equal("0.34.0", ReleaseVersion.Parse("0.34.0+4e5c8b6")!.ToString());
        Assert.True(ReleaseVersion.Parse("0.35.0-rc.1")!.IsPreRelease);
        Assert.False(ReleaseVersion.Parse("0.35.0")!.IsPreRelease);
    }

    [Fact]
    public void The_running_version_is_the_entry_assemblys_and_the_user_agent_names_only_it()
    {
        Assert.Equal("SimpleGitDesktop/0.34.0", UpdateCheck.UserAgent(ReleaseVersion.Parse("0.34.0+4e5c8b6")));
        Assert.Equal("SimpleGitDesktop/0.35.0-beta.1", UpdateCheck.UserAgent(ReleaseVersion.Parse("v0.35.0-beta.1")));
        Assert.Equal("SimpleGitDesktop/0.0.0", UpdateCheck.UserAgent(null));
    }
}

public sealed class UpdateCheckTests
{
    private static readonly DateTimeOffset Start = new ManualTime().GetUtcNow();

    [Fact]
    public async Task A_newer_release_is_offered_in_the_status_row_with_Download_and_Skip()
    {
        using var test = new UpdateFixture();
        var outcome = await test.Check.CheckIfDueAsync();

        Assert.Equal(UpdateCheckOutcome.Available, outcome);
        var request = Assert.Single(test.Http.Requests);
        // One GET of the public releases/latest document; the product and version are all the request says.
        Assert.Equal("https://api.github.com/repos/vladimirmoushkov/simple-git-desktop/releases/latest", request.Uri.AbsoluteUri);
        Assert.Equal("SimpleGitDesktop/0.34.0", request.UserAgent);
        Assert.Equal("application/vnd.github+json", request.Accept);
        Assert.Equal(Start, test.Store.Current.LastUpdateCheck);

        Assert.Equal("Simple Git Desktop 0.35.0 is available", test.Operations.Notice);
        Assert.Equal(["Download", "Skip this version"], test.Operations.NoticeActions.Select(action => action.Label));
        Assert.All(test.Operations.NoticeActions, action => Assert.False(string.IsNullOrEmpty(action.Tooltip)));
        Assert.False(test.Operations.HasError);

        test.Operations.RunNoticeAction(test.Operations.NoticeActions[0]);
        Assert.Equal(["uri https://github.com/vladimirmoushkov/simple-git-desktop/releases/tag/v0.35.0"], test.Launcher.Calls);
        Assert.Null(test.Operations.Notice);
        Assert.Null(test.Store.Current.SkippedUpdate);
    }

    [Fact]
    public async Task Skip_this_version_hides_that_release_but_not_a_later_one()
    {
        using var test = new UpdateFixture();
        Assert.Equal(UpdateCheckOutcome.Available, await test.Check.CheckIfDueAsync());
        test.Operations.RunNoticeAction(test.Operations.NoticeActions.Single(action => action.Label == "Skip this version"));
        Assert.Equal("v0.35.0", test.Store.Current.SkippedUpdate);
        Assert.Null(test.Operations.Notice);
        Assert.Empty(test.Launcher.Calls);

        // Restarted before the clock moves, so the first run's daily timer does not ask first.
        test.Restart();
        test.Time.Advance(UpdateCheck.Interval);
        Assert.Equal(UpdateCheckOutcome.Skipped, await test.Check.CheckIfDueAsync());
        Assert.Null(test.Operations.Notice);

        test.Http.Answer = _ => FakeHttp.Ok(FakeHttp.Release("v0.36.0"));
        test.Restart();
        test.Time.Advance(UpdateCheck.Interval);
        Assert.Equal(UpdateCheckOutcome.Available, await test.Check.CheckIfDueAsync());
        Assert.Equal("Simple Git Desktop 0.36.0 is available", test.Operations.Notice);
    }

    [Theory]
    [InlineData("v0.34.0", "0.34.0")]
    [InlineData("0.34.0", "0.34.0")]
    [InlineData("v0.33.0", "0.34.0")]
    [InlineData("v0.34.0", "0.34.1")]
    public void The_same_or_an_older_release_is_not_offered(string tag, string running) =>
        Assert.Equal((UpdateCheckOutcome.UpToDate, null),
            UpdateCheck.Decide(new ReleaseInfo(tag, null, false, false), ReleaseVersion.Parse(running), null));

    [Fact]
    public void A_development_build_of_the_next_version_is_offered_that_release()
    {
        var (outcome, update) = UpdateCheck.Decide(new ReleaseInfo("v0.35.0", null, false, false), ReleaseVersion.Parse("0.35.0-dev"), null);
        Assert.Equal(UpdateCheckOutcome.Available, outcome);
        Assert.Equal("0.35.0", update!.Version.ToString());
    }

    [Theory]
    [InlineData("v0.35.0", true, false)]
    [InlineData("v0.35.0", false, true)]
    [InlineData("v0.35.0-rc.1", false, false)]
    [InlineData("v0.36.0-beta", false, false)]
    [InlineData("nightly", false, false)]
    [InlineData("", false, false)]
    public void Drafts_pre_releases_and_tags_that_are_not_versions_are_ignored(string tag, bool draft, bool prerelease) =>
        Assert.Equal((UpdateCheckOutcome.UpToDate, null),
            UpdateCheck.Decide(new ReleaseInfo(tag, null, draft, prerelease), ReleaseVersion.Parse("0.34.0"), null));

    [Fact]
    public void An_unreadable_running_version_offers_nothing() =>
        Assert.Equal((UpdateCheckOutcome.UpToDate, null), UpdateCheck.Decide(new ReleaseInfo("v9.0.0", null, false, false), null, null));

    [Theory]
    [InlineData("https://github.com/vladimirmoushkov/simple-git-desktop/releases/tag/v0.35.0", true)]
    [InlineData("https://GITHUB.com/vladimirmoushkov/simple-git-desktop/releases/tag/v0.35.0", true)]
    [InlineData("http://github.com/vladimirmoushkov/simple-git-desktop/releases/tag/v0.35.0", false)]
    [InlineData("https://github.com:8443/vladimirmoushkov/simple-git-desktop/releases/tag/v0.35.0", false)]
    [InlineData("https://example.com/vladimirmoushkov/simple-git-desktop/releases/tag/v0.35.0", false)]
    [InlineData("https://github.com.example.com/vladimirmoushkov/simple-git-desktop/releases/tag/v0.35.0", false)]
    [InlineData("https://user@github.com/vladimirmoushkov/simple-git-desktop/releases/tag/v0.35.0", false)]
    [InlineData("https://github.com/someone-else/simple-git-desktop/releases/tag/v0.35.0", false)]
    [InlineData("https://github.com/vladimirmoushkov/simple-git-desktop/archive/v0.35.0.zip", false)]
    [InlineData("file:///C:/Windows/System32/calc.exe", false)]
    [InlineData("not a url", false)]
    [InlineData(null, false)]
    public void Download_opens_only_a_release_page_of_this_project_on_github(string? url, bool kept) =>
        Assert.Equal(kept ? new Uri(url!) : UpdateCheck.ReleasesPage, UpdateCheck.PageFor(url));

    [Fact]
    public async Task At_most_one_request_in_24_hours_also_across_restarts()
    {
        using var test = new UpdateFixture();
        Assert.Equal(UpdateCheckOutcome.Available, await test.Check.CheckIfDueAsync());
        test.Operations.ShowNotice(null);

        Assert.Equal(UpdateCheckOutcome.NotDue, await test.Check.CheckIfDueAsync());
        // Each restart comes before the clock moves, so no daily timer of an earlier run asks first.
        test.Restart();
        test.Time.Advance(TimeSpan.FromHours(23));
        Assert.Equal(UpdateCheckOutcome.NotDue, await test.Check.CheckIfDueAsync());
        Assert.Single(test.Http.Requests);
        Assert.Null(test.Operations.Notice);

        test.Restart();
        test.Time.Advance(TimeSpan.FromHours(1));
        Assert.Equal(UpdateCheckOutcome.Available, await test.Check.CheckIfDueAsync());
        Assert.Equal(2, test.Http.Requests.Count);
        Assert.Equal(Start + UpdateCheck.Interval, test.Store.Current.LastUpdateCheck);
    }

    [Fact]
    public void A_clock_moved_back_past_the_last_request_makes_it_due()
    {
        Assert.True(UpdateCheck.IsDue(null, Start));
        Assert.False(UpdateCheck.IsDue(Start, Start + TimeSpan.FromHours(23.9)));
        Assert.True(UpdateCheck.IsDue(Start, Start + UpdateCheck.Interval));
        Assert.True(UpdateCheck.IsDue(Start + TimeSpan.FromDays(30), Start));
    }

    [Fact]
    public async Task With_the_setting_off_nothing_is_asked()
    {
        using var test = new UpdateFixture(settings => settings.CheckForUpdates = false);
        Assert.Equal(UpdateCheckOutcome.TurnedOff, await test.Check.CheckIfDueAsync());
        test.Time.Advance(TimeSpan.FromDays(3));
        Assert.Equal(UpdateCheckOutcome.TurnedOff, await test.Check.CheckIfDueAsync());
        Assert.Empty(test.Http.Requests);
        Assert.Null(test.Store.Current.LastUpdateCheck);
        Assert.Null(test.Operations.Notice);
    }

    [Fact]
    public async Task The_store_edition_never_asks_even_when_handed_a_client()
    {
        using var test = new UpdateFixture(enable: false);
        var store = test.New(packaged: true);
        store.Enable(test.Http);
        Assert.False(store.IsOffered);
        Assert.False(store.IsEnabled);
        Assert.Equal(UpdateCheckOutcome.Packaged, await store.CheckIfDueAsync());
        using var shell = new TestShell();
        store.StartAfterStartup(shell.Shell.Workspace);
        test.Time.Advance(TimeSpan.FromDays(2));
        Assert.Null(store.LastScheduledRun);
        Assert.Empty(test.Http.Requests);
        store.Dispose();
    }

    [Fact]
    public async Task Without_the_apps_client_nothing_is_asked()
    {
        using var test = new UpdateFixture(enable: false);
        Assert.True(test.Check.IsOffered);
        Assert.False(test.Check.IsEnabled);
        Assert.Equal(UpdateCheckOutcome.NotEnabled, await test.Check.CheckIfDueAsync());
        Assert.Empty(test.Http.Requests);
    }

    public static TheoryData<string, int, string?> FailedAnswers => new()
    {
        { "rate limit", 403, "{\"message\":\"API rate limit exceeded\"}" },
        { "too many requests", 429, "" },
        { "no release yet", 404, "{\"message\":\"Not Found\"}" },
        { "server error", 500, "" },
        { "a redirect not followed", 302, "" },
        { "HTML", 200, "<html><body>Sign in</body></html>" },
        { "an empty object", 200, "{}" },
        { "an array", 200, "[]" },
        { "a number for the tag", 200, "{\"tag_name\":35}" },
        { "truncated JSON", 200, "{\"tag_name\":\"v0.35" },
        { "offline", 0, null },
        { "a refused connection", -1, null }
    };

    [Theory]
    [MemberData(nameof(FailedAnswers))]
    public async Task Failures_are_silent_and_not_retried_before_the_next_interval(string what, int status, string? body)
    {
        using var test = new UpdateFixture();
        test.Http.Answer = _ => status switch
        {
            0 => Task.FromException<HttpTextResponse>(new HttpRequestException("No such host is known.")),
            -1 => throw new HttpRequestException("Connection refused"),
            _ => Task.FromResult(new HttpTextResponse(status, body!))
        };
        var outcome = await test.Check.CheckIfDueAsync();
        Assert.True(outcome == UpdateCheckOutcome.Failed, $"{what}: {outcome}");
        Assert.Null(test.Operations.Notice);
        Assert.False(test.Operations.HasError, what);
        Assert.False(test.Operations.IsBusy);
        Assert.Equal(Start, test.Store.Current.LastUpdateCheck);

        Assert.Equal(UpdateCheckOutcome.NotDue, await test.Check.CheckIfDueAsync());
        Assert.Single(test.Http.Requests);
    }

    [Fact]
    public async Task A_request_that_does_not_answer_is_given_up_after_the_limit()
    {
        using var test = new UpdateFixture();
        var asked = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        test.Http.Answer = async token =>
        {
            asked.TrySetResult();
            await Task.Delay(Timeout.Infinite, token);
            return new HttpTextResponse(200, FakeHttp.Release("v0.35.0"));
        };
        var check = test.Check.CheckIfDueAsync();
        await asked.Task.WaitAsync(TimeSpan.FromSeconds(30), TestContext.Current.CancellationToken);
        Assert.False(check.IsCompleted);
        test.Time.Advance(UpdateCheck.RequestLimit);
        Assert.Equal(UpdateCheckOutcome.Failed, await check.WaitAsync(TimeSpan.FromSeconds(30), TestContext.Current.CancellationToken));
        Assert.Null(test.Operations.Notice);
        Assert.False(test.Operations.HasError);
    }

    [Fact]
    public async Task The_notice_waits_for_another_notice_to_go()
    {
        using var test = new UpdateFixture();
        var notNow = new NoticeAction("Not now", () => { });
        test.Operations.ShowNotice("Speed up Git for 3 repositories in your list?", [new NoticeAction("Speed up", () => { }), notNow]);

        Assert.Equal(UpdateCheckOutcome.Available, await test.Check.CheckIfDueAsync());
        Assert.Equal("Speed up Git for 3 repositories in your list?", test.Operations.Notice);
        Assert.NotNull(test.Check.Pending);

        test.Operations.RunNoticeAction(notNow);
        Assert.Equal("Simple Git Desktop 0.35.0 is available", test.Operations.Notice);
        Assert.Null(test.Check.Pending);

        // Shown once: replacing it does not bring it back.
        test.Operations.ShowNotice("Settings saved");
        test.Operations.ShowNotice(null);
        Assert.Null(test.Operations.Notice);
    }

    [Fact]
    public async Task The_notice_waits_for_a_user_operation_but_not_for_a_background_read()
    {
        using var test = new UpdateFixture();
        var fetch = test.Operations.Start("Fetching origin…", OperationOptions.Write, TestContext.Current.CancellationToken);
        Assert.Equal(UpdateCheckOutcome.Available, await test.Check.CheckIfDueAsync());
        Assert.Null(test.Operations.Notice);
        fetch.Complete();
        Assert.Equal("Simple Git Desktop 0.35.0 is available", test.Operations.Notice);

        test.Operations.ShowNotice(null);
        test.Restart();
        test.Time.Advance(UpdateCheck.Interval);
        var refresh =test.Operations.Start("Reading status…", OperationOptions.BackgroundRead, TestContext.Current.CancellationToken);
        Assert.Equal(UpdateCheckOutcome.Available, await test.Check.CheckIfDueAsync());
        Assert.Equal("Simple Git Desktop 0.35.0 is available", test.Operations.Notice);
        refresh.Complete();
    }

    [Fact]
    public async Task A_notice_button_that_starts_an_operation_keeps_the_row_for_it()
    {
        // Posted work runs later, as on the UI thread: "Speed up" clears its notice and starts its operation first.
        var queue = new QueueDispatcher();
        using var test = new UpdateFixture(dispatcher: queue);
        Operation? started = null;
        var speedUp = new NoticeAction("Speed up", () => started = test.Operations.Start("Speeding up Git for 3 repositories…",
            new OperationOptions(), TestContext.Current.CancellationToken));
        test.Operations.ShowNotice("Speed up Git for 3 repositories in your list?", [speedUp, new NoticeAction("Not now", () => { })]);
        Assert.Equal(UpdateCheckOutcome.Available, await test.Check.CheckIfDueAsync());
        queue.Drain();

        test.Operations.RunNoticeAction(speedUp);
        queue.Drain();
        Assert.NotNull(started);
        Assert.Null(test.Operations.Notice);
        Assert.NotNull(test.Check.Pending);
        started.Complete("Git speed-ups turned on for 3 repositories");
        queue.Drain();
        Assert.Equal("Git speed-ups turned on for 3 repositories", test.Operations.Notice);
        test.Operations.ShowNotice(null);
        queue.Drain();
        Assert.Equal("Simple Git Desktop 0.35.0 is available", test.Operations.Notice);
    }

    [Fact]
    public async Task An_error_in_the_row_keeps_the_notice_waiting_until_it_is_dismissed()
    {
        using var test = new UpdateFixture();
        test.Operations.ReportError(new OperationError("Push failed", "details", "Push"));
        Assert.Equal(UpdateCheckOutcome.Available, await test.Check.CheckIfDueAsync());
        Assert.Null(test.Operations.Notice);
        test.Operations.DismissError();
        Assert.Equal("Simple Git Desktop 0.35.0 is available", test.Operations.Notice);
    }

    [Fact]
    public async Task The_startup_check_waits_for_the_delay_and_then_runs_every_24_hours_while_open()
    {
        using var test = new UpdateFixture();
        using var shell = new TestShell();
        test.Check.StartAfterStartup(shell.Shell.Workspace);
        Assert.Empty(test.Http.Requests);
        test.Time.Advance(UpdateCheck.StartupDelay - TimeSpan.FromMilliseconds(1));
        Assert.Null(test.Check.LastScheduledRun);
        test.Time.Advance(TimeSpan.FromMilliseconds(1));
        Assert.Equal(UpdateCheckOutcome.Available, await test.Check.LastScheduledRun!);
        Assert.Single(test.Http.Requests);
        test.Operations.ShowNotice(null);

        var first = test.Check.LastScheduledRun;
        test.Time.Advance(UpdateCheck.Interval - TimeSpan.FromMinutes(1));
        Assert.Same(first, test.Check.LastScheduledRun);
        test.Time.Advance(TimeSpan.FromMinutes(1));
        Assert.NotSame(first, test.Check.LastScheduledRun);
        Assert.Equal(UpdateCheckOutcome.Available, await test.Check.LastScheduledRun!);
        Assert.Equal(2, test.Http.Requests.Count);
    }

    [Fact]
    public async Task The_startup_check_waits_while_an_operation_runs()
    {
        using var test = new UpdateFixture();
        using var shell = new TestShell();
        // The check's own tracker is the one the row shows: a user operation in it holds the startup check back.
        var read = test.Operations.Start("Reading status…", cancellation: TestContext.Current.CancellationToken);
        test.Check.StartAfterStartup(shell.Shell.Workspace);
        test.Time.Advance(TimeSpan.FromMinutes(5));
        Assert.Null(test.Check.LastScheduledRun);
        read.Complete();
        test.Time.Advance(UpdateCheck.StartupDelay);
        Assert.Equal(UpdateCheckOutcome.Available, await test.Check.LastScheduledRun!);
    }

    [Fact]
    public async Task Turning_the_setting_on_checks_soon()
    {
        using var test = new UpdateFixture(settings => settings.CheckForUpdates = false);
        test.Store.Update(settings => settings.CheckForUpdates = true);
        test.Time.Advance(UpdateCheck.StartupDelay);
        Assert.Equal(UpdateCheckOutcome.Available, await test.Check.LastScheduledRun!);
        Assert.Single(test.Http.Requests);
    }

    [Fact]
    public async Task The_shell_never_checks_by_itself()
    {
        // Tests, self-checks and renders build the shell without the desktop app's start: no client, no request.
        using var shell = new TestShell();
        shell.Shell.Start(null);
        Assert.False(shell.Shell.Updates.IsEnabled);
        Assert.Equal(UpdateCheckOutcome.NotEnabled, await shell.Shell.Updates.CheckIfDueAsync());
        Assert.Null(shell.Shell.Updates.LastScheduledRun);
        Assert.True(shell.Store.Current.CheckForUpdates);
        Assert.Null(shell.Store.Current.LastUpdateCheck);
    }

    [Fact]
    public async Task The_settings_file_keeps_the_choices()
    {
        var root = Directory.CreateDirectory(Path.Combine(Path.GetTempPath(), "simplegit-update-tests", Guid.NewGuid().ToString("N"))).FullName;
        try
        {
            var path = Path.Combine(root, "settings.json");
            File.WriteAllText(path, "{\"Theme\":\"Dark\"}");
            var store = new SettingsStore(new SettingsLocation(path));
            store.Load();
            Assert.True(store.Current.CheckForUpdates);
            store.Update(settings =>
            {
                settings.CheckForUpdates = false;
                settings.LastUpdateCheck = Start;
                settings.SkippedUpdate = "v0.35.0";
            });
            await store.FlushAsync().WaitAsync(TimeSpan.FromSeconds(10), TestContext.Current.CancellationToken);
            var again = new SettingsStore(new SettingsLocation(path));
            again.Load();
            Assert.Equal((false, Start, "v0.35.0"), (again.Current.CheckForUpdates, again.Current.LastUpdateCheck, again.Current.SkippedUpdate));
        }
        finally
        {
            Directory.Delete(root, recursive: true);
        }
    }
}
