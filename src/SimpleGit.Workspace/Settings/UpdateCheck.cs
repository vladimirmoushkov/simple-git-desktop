using System.ComponentModel;
using System.Diagnostics;
using System.Text.Json;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Threading;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Workspace.Settings;

/// <summary>What one update check did (tests; only <see cref="Available"/> shows anything).</summary>
public enum UpdateCheckOutcome
{
    /// <summary>No HTTP client was handed over: tests, self-checks, renders and benchmarks never check.</summary>
    NotEnabled,
    /// <summary>The Microsoft Store edition: the Store updates it.</summary>
    Packaged,
    /// <summary>"Check for updates" is off in Settings.</summary>
    TurnedOff,
    /// <summary>The last request was less than 24 hours ago (or one is running).</summary>
    NotDue,
    /// <summary>No usable answer: offline, a timeout, a rate limit, another status, an unreadable body. Nothing is shown.</summary>
    Failed,
    /// <summary>The latest release is not newer than the running version, or is a draft or a pre-release.</summary>
    UpToDate,
    /// <summary>A newer release whose tag "Skip this version" was chosen for.</summary>
    Skipped,
    /// <summary>A newer release: the status row offers it.</summary>
    Available
}

/// <summary>The fields of GitHub's release answer the check reads.</summary>
public sealed record ReleaseInfo(string Tag, string? HtmlUrl, bool Draft, bool PreRelease);

/// <summary>A release newer than the running version, and the page Download opens.</summary>
public sealed record AvailableUpdate(ReleaseVersion Version, string Tag, Uri Page);

/// <summary>
/// "Check for updates": asks GitHub for this project's latest release (<see cref="LatestRelease"/>) once after startup,
/// when the first checkout's reads are done, and while the app stays open again whenever 24 hours have passed since the
/// last request (the time is kept in settings, so restarts do not ask again sooner). A newer release shows the status-row
/// notice "Simple Git Desktop 0.35.0 is available" with Download and Skip this version, once the row is free. Every
/// failure is silent (one line in the debug log) and is not retried before the next 24 hours.
/// <para>
/// It never checks in the Microsoft Store edition (<see cref="PackagedApp.IsPackaged"/>), when the setting is off, or
/// without the HTTP client that only the desktop app's own start hands over (<see cref="Enable"/>): tests, self-checks,
/// renders and benchmarks never reach the network. The request carries only <c>User-Agent: SimpleGitDesktop/0.34.0</c>
/// and an Accept header. UI thread.
/// </para>
/// </summary>
public sealed class UpdateCheck : IDisposable
{
    public const string ProjectSlug = "vladimirmoushkov/simple-git-desktop";

    /// <summary>The project's home on GitHub: the app icon in the window's top-left corner opens it.</summary>
    public static readonly Uri ProjectPage = new($"https://github.com/{ProjectSlug}");

    /// <summary>GitHub's latest published release (drafts and pre-releases are never "latest").</summary>
    public static readonly Uri LatestRelease = new($"https://api.github.com/repos/{ProjectSlug}/releases/latest");

    /// <summary>Where Download goes when the answer's page is not a release page of this project.</summary>
    public static readonly Uri ReleasesPage = new($"https://github.com/{ProjectSlug}/releases/latest");

    public const string Accept = "application/vnd.github+json";

    /// <summary>At most one request per this interval, whatever the answer.</summary>
    public static readonly TimeSpan Interval = TimeSpan.FromHours(24);

    /// <summary>The request gives up after this long.</summary>
    public static readonly TimeSpan RequestLimit = TimeSpan.FromSeconds(10);

    /// <summary>The startup check waits this long after the first checkout's reads, so it is never in their way.</summary>
    public static readonly TimeSpan StartupDelay = TimeSpan.FromSeconds(5);

    public const string SettingLabel = "Check for updates";

    public const string SettingHint =
        "Once a day, asks api.github.com for the latest release. Nothing about you or your repositories is sent.";

    private readonly SettingsStore _settings;
    private readonly OperationTracker _operations;
    private readonly IShellLauncher _shell;
    private readonly IUiDispatcher _ui;
    private readonly TimeProvider _time;
    private IHttpFetcher? _http;
    private ITimer? _timer;
    private AvailableUpdate? _pending;
    private bool _checking;
    private bool _waitingForRow;
    private bool _wasOn;
    private bool _disposed;

    public UpdateCheck(SettingsStore settings, OperationTracker operations, IShellLauncher shell, IUiDispatcher ui, TimeProvider? time = null)
    {
        _settings = settings;
        _operations = operations;
        _shell = shell;
        _ui = ui;
        _time = time ?? TimeProvider.System;
    }

    /// <summary>This process is the Microsoft Store edition (tests replace it).</summary>
    internal bool Packaged { get; set; } = PackagedApp.IsPackaged;

    /// <summary>The running version (tests replace it); null when it cannot be read, and then nothing is offered.</summary>
    internal ReleaseVersion? Running { get; set; } = ReleaseVersion.Running;

    /// <summary>Settings shows "Check for updates": everywhere but the Microsoft Store edition.</summary>
    public bool IsOffered => !Packaged;

    /// <summary>The desktop app handed over its HTTP client and this is not the Store edition.</summary>
    public bool IsEnabled => _http != null && !Packaged;

    /// <summary>The notice found, waiting for the status row to be free (tests).</summary>
    internal AvailableUpdate? Pending => _pending;

    /// <summary>The last check a timer started (tests await it).</summary>
    internal Task<UpdateCheckOutcome>? LastScheduledRun { get; private set; }

    /// <summary>"SimpleGitDesktop/0.34.0": the product and version, nothing else.</summary>
    public static string UserAgent(ReleaseVersion? version) => $"SimpleGitDesktop/{version?.ToString() ?? "0.0.0"}";

    /// <summary>"Simple Git Desktop 0.35.0 is available".</summary>
    public static string NoticeText(ReleaseVersion version) => $"Simple Git Desktop {version} is available";

    /// <summary>
    /// Hands over the HTTP client. Only the desktop app's own start calls this, before the shell starts;
    /// ignored in the Store edition.
    /// </summary>
    public void Enable(IHttpFetcher http)
    {
        if (Packaged || _disposed)
            return;
        _http = http;
        _wasOn = _settings.Current.CheckForUpdates;
        _settings.Changed -= OnSettingsChanged;
        _settings.Changed += OnSettingsChanged;
    }

    /// <summary>
    /// The startup check: once the first checkout's reads are done (nothing opening, nothing running), it waits
    /// <see cref="StartupDelay"/> and then checks if 24 hours have passed. Does nothing unless enabled.
    /// </summary>
    public void StartAfterStartup(WorkspaceController workspace)
    {
        if (!IsEnabled)
            return;
        var scheduled = false;
        void TryStart()
        {
            if (scheduled || workspace.IsOpening || _operations.IsBusy)
                return;
            scheduled = true;
            workspace.PropertyChanged -= OnWorkspaceChanged;
            _operations.StateChanged -= TryStart;
            Schedule(StartupDelay);
        }
        void OnWorkspaceChanged(object? sender, PropertyChangedEventArgs e)
        {
            if (e.PropertyName == nameof(WorkspaceController.IsOpening))
                TryStart();
        }
        workspace.PropertyChanged += OnWorkspaceChanged;
        _operations.StateChanged += TryStart;
        TryStart();
    }

    /// <summary>
    /// Asks GitHub if the check is enabled, on, and due; offers a newer release in the status row. Never throws. The next
    /// check is scheduled 24 hours after this request (or after the last one, when this one was not due).
    /// </summary>
    public async Task<UpdateCheckOutcome> CheckIfDueAsync()
    {
        if (Packaged)
            return UpdateCheckOutcome.Packaged;
        if (_disposed || _http is not { } http)
            return UpdateCheckOutcome.NotEnabled;
        if (_checking)
            return UpdateCheckOutcome.NotDue;
        var settings = _settings.Current;
        if (!settings.CheckForUpdates)
        {
            ScheduleNext();
            return UpdateCheckOutcome.TurnedOff;
        }
        var now = _time.GetUtcNow();
        if (!IsDue(settings.LastUpdateCheck, now))
        {
            ScheduleNext();
            return UpdateCheckOutcome.NotDue;
        }
        _checking = true;
        // Recorded before the request: whatever happens, the next one waits 24 hours.
        _settings.Update(stored => stored.LastUpdateCheck = now);
        try
        {
            var running = Running;
            var release = await Task.Run(() => FetchAsync(http, running)).ConfigureAwait(true);
            if (release == null)
                return UpdateCheckOutcome.Failed;
            var (outcome, update) = Decide(release, running, _settings.Current.SkippedUpdate);
            if (update != null && !_disposed)
                Offer(update);
            return outcome;
        }
        finally
        {
            _checking = false;
            ScheduleNext();
        }
    }

    /// <summary>Due when never checked, 24 hours after the last request, or when the clock went back past it.</summary>
    internal static bool IsDue(DateTimeOffset? last, DateTimeOffset now) => last is not { } previous || now - previous >= Interval || previous > now;

    /// <summary>
    /// What a release means for <paramref name="running"/>: drafts, pre-releases (by flag or by a pre-release tag) and
    /// tags that are not versions are ignored; a newer version is offered unless <paramref name="skipped"/> names it.
    /// </summary>
    internal static (UpdateCheckOutcome Outcome, AvailableUpdate? Update) Decide(ReleaseInfo release, ReleaseVersion? running, string? skipped)
    {
        if (release.Draft || release.PreRelease || ReleaseVersion.Parse(release.Tag) is not { IsPreRelease: false } version)
            return (UpdateCheckOutcome.UpToDate, null);
        if (running == null || !(version > running))
            return (UpdateCheckOutcome.UpToDate, null);
        if (skipped != null && (string.Equals(skipped, release.Tag, StringComparison.Ordinal) ||
                                ReleaseVersion.Parse(skipped) is { } skippedVersion && skippedVersion.CompareTo(version) == 0))
            return (UpdateCheckOutcome.Skipped, null);
        return (UpdateCheckOutcome.Available, new AvailableUpdate(version, release.Tag, PageFor(release.HtmlUrl)));
    }

    /// <summary>The answer's release page when it is one of this project's pages on github.com over HTTPS; else the releases page.</summary>
    internal static Uri PageFor(string? htmlUrl) =>
        Uri.TryCreate(htmlUrl, UriKind.Absolute, out var page) && page.Scheme == Uri.UriSchemeHttps && page.IsDefaultPort &&
        string.Equals(page.Host, "github.com", StringComparison.OrdinalIgnoreCase) && page.UserInfo.Length == 0 &&
        page.AbsolutePath.StartsWith($"/{ProjectSlug}/releases/", StringComparison.OrdinalIgnoreCase)
            ? page
            : ReleasesPage;

    /// <summary>Reads GitHub's release JSON; null when it is not an object with a string <c>tag_name</c>.</summary>
    internal static ReleaseInfo? ParseRelease(string json)
    {
        try
        {
            using var document = JsonDocument.Parse(json);
            var root = document.RootElement;
            if (root.ValueKind != JsonValueKind.Object || !root.TryGetProperty("tag_name", out var tag) || tag.ValueKind != JsonValueKind.String)
                return null;
            return new ReleaseInfo(tag.GetString()!,
                root.TryGetProperty("html_url", out var url) && url.ValueKind == JsonValueKind.String ? url.GetString() : null,
                root.TryGetProperty("draft", out var draft) && draft.ValueKind == JsonValueKind.True,
                root.TryGetProperty("prerelease", out var pre) && pre.ValueKind == JsonValueKind.True);
        }
        catch (JsonException)
        {
            return null;
        }
    }

    /// <summary>One request (worker thread); null on any failure, which only the debug log mentions.</summary>
    private async Task<ReleaseInfo?> FetchAsync(IHttpFetcher http, ReleaseVersion? running)
    {
        using var limit = new CancellationTokenSource(RequestLimit, _time);
        try
        {
            var response = await http.GetTextAsync(LatestRelease, UserAgent(running), Accept, limit.Token).ConfigureAwait(false);
            if (response.StatusCode != 200)
            {
                // 403 and 429 are GitHub's rate limits; 404 means no release yet. None is retried before the next interval.
                Debug.WriteLine($"Update check: HTTP {response.StatusCode}");
                return null;
            }
            var release = ParseRelease(response.Body);
            if (release == null)
                Debug.WriteLine("Update check: the answer could not be read");
            return release;
        }
        catch (Exception ex)
        {
            // Offline, a timeout, a TLS or proxy failure: silent by design.
            Debug.WriteLine($"Update check: {ex.GetType().Name}");
            return null;
        }
    }

    // ------------------------------------------------------------------ the notice

    /// <summary>Shows the notice now if the status row is free, else as soon as it is (no notice, no error, no user operation).</summary>
    private void Offer(AvailableUpdate update)
    {
        _pending = update;
        if (!_waitingForRow)
        {
            _waitingForRow = true;
            _operations.StateChanged += OnRowChanged;
            _operations.PropertyChanged += OnRowPropertyChanged;
        }
        TryShow();
    }

    private bool RowIsFree => _operations.Notice == null && !_operations.HasError &&
                              _operations.Running.All(operation => operation.Options.Background);

    // Posted, so a notice button that clears the row and then starts its own operation keeps the row. StateChanged comes
    // after the tracker's state is whole (an operation started or ended, a notice shown or cleared); a notice change alone
    // can be the middle of a start.
    private void OnRowChanged() => _ui.Post(TryShow);

    private void OnRowPropertyChanged(object? sender, PropertyChangedEventArgs e)
    {
        // Dismissing an error changes only the error.
        if (e.PropertyName == nameof(OperationTracker.Error))
            _ui.Post(TryShow);
    }

    private void TryShow()
    {
        if (_pending is not { } update || !RowIsFree)
            return;
        StopWaiting();
        _pending = null;
        var settings = _settings.Current;
        if (_disposed || !settings.CheckForUpdates || string.Equals(settings.SkippedUpdate, update.Tag, StringComparison.Ordinal))
            return;
        _operations.ShowNotice(NoticeText(update.Version),
        [
            new NoticeAction("Download", () => _ = DownloadAsync(update.Page), "Open the release on GitHub to download it"),
            new NoticeAction("Skip this version", () => Skip(update), $"Don't offer {update.Version} again")
        ]);
    }

    private void StopWaiting()
    {
        if (!_waitingForRow)
            return;
        _waitingForRow = false;
        _operations.StateChanged -= OnRowChanged;
        _operations.PropertyChanged -= OnRowPropertyChanged;
    }

    private async Task DownloadAsync(Uri page)
    {
        try
        {
            await _shell.OpenUriAsync(page).ConfigureAwait(true);
        }
        catch (Exception ex) when (OperationTracker.IsReportable(ex))
        {
            _operations.ReportError(ex, "Download");
        }
    }

    private void Skip(AvailableUpdate update) => _settings.Update(settings => settings.SkippedUpdate = update.Tag);

    // ------------------------------------------------------------------ timing

    private void Schedule(TimeSpan delay)
    {
        if (!IsEnabled || _disposed)
            return;
        _timer?.Dispose();
        _timer = _time.CreateTimer(_ => _ui.Post(() => LastScheduledRun = CheckIfDueAsync()), null, delay, Timeout.InfiniteTimeSpan);
    }

    /// <summary>The next check: 24 hours after the last request (at least a minute from now), or 24 hours from now.</summary>
    private void ScheduleNext()
    {
        var now = _time.GetUtcNow();
        var next = _settings.Current.LastUpdateCheck is { } last && last <= now ? last + Interval - now : Interval;
        Schedule(next < TimeSpan.FromMinutes(1) ? TimeSpan.FromMinutes(1) : next);
    }

    /// <summary>"Check for updates" turned on in Settings: check soon (if 24 hours have passed since the last request).</summary>
    private void OnSettingsChanged()
    {
        var on = _settings.Current.CheckForUpdates;
        if (on == _wasOn)
            return;
        _wasOn = on;
        if (on)
            Schedule(StartupDelay);
    }

    public void Dispose()
    {
        _disposed = true;
        _timer?.Dispose();
        _timer = null;
        _settings.Changed -= OnSettingsChanged;
        StopWaiting();
        _pending = null;
    }
}
