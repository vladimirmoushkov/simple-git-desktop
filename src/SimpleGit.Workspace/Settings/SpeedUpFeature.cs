using SimpleGit.Core;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Threading;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Workspace.Settings;

/// <summary>The Git calls the speed-up makes (tests replace them).</summary>
internal interface ISpeedUpGit
{
    Task<GitSpeedUpState> ReadAsync(GitRepository git, RepositoryLocation location, CancellationToken token);
    Task<GitSpeedUpResult> ApplyAsync(GitRepository git, RepositoryLocation location);
    Task RemoveAsync(GitRepository git, RepositoryLocation location);
    int WritesWaitingBehind(GitRepository git, RepositoryLocation location);
}

internal sealed class CoreSpeedUpGit : ISpeedUpGit
{
    public static CoreSpeedUpGit Instance { get; } = new();
    public Task<GitSpeedUpState> ReadAsync(GitRepository git, RepositoryLocation location, CancellationToken token) =>
        git.ReadSpeedUpAsync(location, token);
    public Task<GitSpeedUpResult> ApplyAsync(GitRepository git, RepositoryLocation location) => git.ApplySpeedUpAsync(location);
    public Task RemoveAsync(GitRepository git, RepositoryLocation location) => git.RemoveSpeedUpAsync(location);
    public int WritesWaitingBehind(GitRepository git, RepositoryLocation location) =>
        git.WritesWaitingBehind(location, GitRepository.SpeedUpWrite);
}

/// <summary>
/// "Speed up Git": Git's file monitor and untracked-files cache in a repository's own configuration (Core's
/// <see cref="GitRepository.ApplySpeedUpAsync"/>). Turned on when a repository is added to the list (Add existing and
/// Initialize silently, with Undo in the notice; Clone through its checkbox), from Repository settings, and once for the
/// repositories already in the list. Every change is a tracked operation that is not exclusive: Core serializes it with
/// the repository's other writes, and a write that waits behind it for 300 ms says so in the status row. UI thread.
/// </summary>
public sealed class SpeedUpFeature
{
    public const string CheckLabel = "Speed up Git for this repository";

    /// <summary>How long a write waits behind a speed-up before the status row names it.</summary>
    public static readonly TimeSpan WaitingNotice = TimeSpan.FromMilliseconds(300);

    private readonly WorkspaceController _workspace;
    private readonly Func<OsFamily> _os;

    public SpeedUpFeature(WorkspaceController workspace, Func<OsFamily> os)
    {
        _workspace = workspace;
        _os = os;
    }

    /// <summary>The Git calls (tests replace them).</summary>
    internal ISpeedUpGit Git { get; set; } = CoreSpeedUpGit.Instance;

    private SettingsStore Settings => _workspace.Settings;
    private OperationTracker Operations => _workspace.Operations;
    private IUiDispatcher Ui => _workspace.Ui;
    private TimeProvider Time => _workspace.Time;

    public OsFamily Os => _os();

    /// <summary>The hint under the checkbox: Linux has no file monitor daemon.</summary>
    public static string Hint(OsFamily os) => os == OsFamily.Linux
        ? "Turns on Git's untracked-files cache. Other Git tools use it too."
        : "Turns on Git's file monitor and untracked-files cache. Other Git tools use them too.";

    /// <summary>The Repository settings checkbox.</summary>
    public static string SettingLabel(OsFamily os) => os == OsFamily.Linux
        ? "Speed up Git (untracked-files cache)"
        : "Speed up Git (file monitor and untracked-files cache)";

    /// <summary>The checkbox's default: the last answer given when adding a repository (yes until one is given).</summary>
    public bool DefaultChoice => Settings.Current.SpeedUpGit ?? true;

    /// <summary>Remembers an answer given when adding a repository (the Clone checkbox, Undo after a silent add).</summary>
    public void RememberChoice(bool speedUp)
    {
        if (Settings.Current.SpeedUpGit != speedUp)
            Settings.Update(settings => settings.SpeedUpGit = speedUp);
    }

    // ------------------------------------------------------------------ one repository

    /// <summary>
    /// A repository new to the list has opened. <paramref name="silent"/> (Add existing, Initialize): applies when the
    /// remembered answer is yes and offers Undo; otherwise (Clone) the user ticked the checkbox. A bare repository has no
    /// working files and is left alone.
    /// </summary>
    public Task<bool> AfterAddedAsync(WorkspaceSession session, bool silent)
    {
        if (session.Location.IsBare || silent && !DefaultChoice)
            return Task.FromResult(false);
        return TurnOnAsync(session.Git, session.Location, session.RepositoryName, offerUndo: silent);
    }

    /// <summary>Turns the speed-ups on (Repository settings, or after an add with <paramref name="offerUndo"/>).</summary>
    public async Task<bool> TurnOnAsync(GitRepository git, RepositoryLocation location, string caption, bool offerUndo = false)
    {
        var operation = Operations.Start($"Speeding up Git for {caption}…", Tracked);
        using var waiting = WatchWaiting(git, location, caption);
        try
        {
            var result = await Task.Run(() => Git.ApplyAsync(git, location)).ConfigureAwait(true);
            if (!result.FileMonitor && !result.UntrackedCache)
            {
                operation.Complete($"Git speed-ups are not available for {caption}");
                return true;
            }
            operation.Complete($"Git speed-ups turned on for {caption}", offerUndo
                ? [new NoticeAction("Undo", () => _ = UndoAsync(git, location, caption), $"Turn Git's speed-ups off again for {caption}")]
                : null);
            return true;
        }
        catch (Exception ex) when (OperationTracker.IsReportable(ex))
        {
            operation.Fail(ex);
            return false;
        }
    }

    /// <summary>Turns the speed-ups off: the keys go from the repository's configuration and its daemons stop.</summary>
    public async Task<bool> TurnOffAsync(GitRepository git, RepositoryLocation location, string caption)
    {
        var operation = Operations.Start($"Turning off Git speed-ups for {caption}…", Tracked);
        using var waiting = WatchWaiting(git, location, caption);
        try
        {
            await Task.Run(() => Git.RemoveAsync(git, location)).ConfigureAwait(true);
            operation.Complete($"Git speed-ups turned off for {caption}");
            return true;
        }
        catch (Exception ex) when (OperationTracker.IsReportable(ex))
        {
            operation.Fail(ex);
            return false;
        }
    }

    /// <summary>Undo after a silent add: off again, and the next add asks with the box unticked.</summary>
    private Task<bool> UndoAsync(GitRepository git, RepositoryLocation location, string caption)
    {
        RememberChoice(false);
        return TurnOffAsync(git, location, caption);
    }

    /// <summary>A user-visible operation that is not exclusive: commands stay enabled; Core serializes the writes.</summary>
    private static OperationOptions Tracked { get; } = new() { CanCancel = false };

    // ------------------------------------------------------------------ the repositories already in the list

    /// <summary>
    /// The first start of this version: when the list (as loaded) has repositories whose folders exist, asks once in the
    /// status row, after the startup open, "Speed up Git for N repositories in your list?" with Speed up and Not now. It
    /// never asks again, whatever the answer; an empty list is never asked about.
    /// </summary>
    public async Task OfferOnceAsync(IReadOnlyList<RecentRepository> listed)
    {
        if (Settings.Current.SpeedUpGitOffered)
            return;
        var existing = await Task.Run(() => listed.Where(entry => Directory.Exists(entry.CheckoutPath) || Directory.Exists(entry.MainPath))
            .ToArray()).ConfigureAwait(true);
        if (existing.Length > 0)
            await NotOpeningAsync().ConfigureAwait(true);
        if (Settings.Current.SpeedUpGitOffered)
            return;
        Settings.Update(settings => settings.SpeedUpGitOffered = true);
        if (existing.Length == 0)
            return;
        Operations.ShowNotice($"Speed up Git for {Count(existing.Length)} in your list?",
        [
            new NoticeAction("Speed up", () => _ = SpeedUpAllAsync(existing),
                Os == OsFamily.Linux ? "Turn on Git's untracked-files cache in each repository"
                    : "Turn on Git's file monitor and untracked-files cache in each repository"),
            new NoticeAction("Not now", () => { }, "Keep Git as it is. Repository settings can turn it on later.")
        ]);
    }

    /// <summary>
    /// Speeds up Git for each listed repository, one at a time, with progress in the status row; missing folders and bare
    /// repositories are skipped. Cancel stops before the next repository. Failures are collected into one error.
    /// </summary>
    public async Task SpeedUpAllAsync(IReadOnlyList<RecentRepository> entries)
    {
        var operation = Operations.Start($"Speeding up Git for {Count(entries.Count)}…", new OperationOptions());
        var shared = await _workspace.GetGitAsync().ConfigureAwait(true);
        if (shared == null)
        {
            operation.Fail(new GitException("Git was not found. Install Git and make sure it is on PATH.", -1));
            return;
        }
        int done = 0, missing = 0, bare = 0;
        var failures = new List<(string Caption, Exception Error)>();
        for (var index = 0; index < entries.Count; index++)
        {
            if (operation.Token.IsCancellationRequested)
                break;
            var entry = entries[index];
            operation.Report($"Speeding up Git · {index + 1} of {entries.Count} · {entry.Caption}…", (double)index / entries.Count);
            var path = await Task.Run(() => Directory.Exists(entry.CheckoutPath) ? entry.CheckoutPath
                : Directory.Exists(entry.MainPath) ? entry.MainPath : null).ConfigureAwait(true);
            if (path == null)
            {
                missing++;
                continue;
            }
            try
            {
                // The open repository's own Git instance, so its writes and this one share the write lock.
                var session = _workspace.Session;
                var open = session != null && PathKeys.Same(session.Location.CommonDirectory, entry.CommonDirectory);
                var git = open ? session!.Git : shared;
                var location = open ? session!.Location : await git.OpenAsync(path, CancellationToken.None).ConfigureAwait(true);
                if (location.IsBare)
                {
                    bare++;
                    continue;
                }
                using var waiting = WatchWaiting(git, location, entry.Caption);
                await Task.Run(() => Git.ApplyAsync(git, location)).ConfigureAwait(true);
                done++;
            }
            catch (Exception ex) when (OperationTracker.IsReportable(ex))
            {
                failures.Add((entry.Caption, ex));
            }
        }
        if (failures.Count > 0)
        {
            var details = string.Join("\n\n", failures.Select(failure => $"{failure.Caption}: {failure.Error.Message.Trim()}"));
            operation.Fail(new OperationError(
                $"Git speed-ups could not be turned on for {failures.Count} of {Count(entries.Count)}", details, "Speed up Git"));
            return;
        }
        if (operation.Token.IsCancellationRequested)
        {
            operation.Cancelled();
            return;
        }
        var notice = $"Git speed-ups turned on for {Count(done)}";
        if (missing > 0)
            notice += missing == 1 ? " · 1 folder missing" : $" · {missing} folders missing";
        if (bare > 0)
            notice += bare == 1 ? " · 1 bare repository skipped" : $" · {bare} bare repositories skipped";
        operation.Complete(notice);
    }

    private static string Count(int repositories) => repositories == 1 ? "1 repository" : $"{repositories} repositories";

    private Task NotOpeningAsync()
    {
        if (!_workspace.IsOpening)
            return Task.CompletedTask;
        var opened = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        void OnChanged(object? sender, System.ComponentModel.PropertyChangedEventArgs e)
        {
            if (e.PropertyName != nameof(WorkspaceController.IsOpening) || _workspace.IsOpening)
                return;
            _workspace.PropertyChanged -= OnChanged;
            opened.TrySetResult();
        }
        _workspace.PropertyChanged += OnChanged;
        return opened.Task;
    }

    // ------------------------------------------------------------------ a write that waits behind a speed-up

    /// <summary>
    /// While a speed-up runs: a write (commit, stage…) that has waited behind it for <see cref="WaitingNotice"/> shows
    /// "Waiting for Git speed-ups on orchard…" in the status row instead of a silent stall, and gets its own text back
    /// when the speed-up ends.
    /// </summary>
    private WaitingWatch WatchWaiting(GitRepository git, RepositoryLocation location, string caption) =>
        new(this, git, location, $"Waiting for Git speed-ups on {caption}…");

    private sealed class WaitingWatch : IDisposable
    {
        private readonly SpeedUpFeature _feature;
        private readonly GitRepository _git;
        private readonly RepositoryLocation _location;
        private readonly string _text;
        private readonly ITimer _timer;
        private readonly Dictionary<Operation, string> _relabeled = [];
        private long? _waitingSince;
        private bool _disposed;

        public WaitingWatch(SpeedUpFeature feature, GitRepository git, RepositoryLocation location, string text)
        {
            _feature = feature;
            _git = git;
            _location = location;
            _text = text;
            _timer = feature.Time.CreateTimer(_ => feature.Ui.Post(Check), null, TimeSpan.FromMilliseconds(100),
                TimeSpan.FromMilliseconds(100));
        }

        private void Check()
        {
            if (_disposed)
                return;
            if (_feature.Git.WritesWaitingBehind(_git, _location) <= 0)
            {
                _waitingSince = null;
                return;
            }
            _waitingSince ??= _feature.Time.GetTimestamp();
            if (_feature.Time.GetElapsedTime(_waitingSince.Value) < WaitingNotice)
                return;
            foreach (var operation in _feature.Operations.Running.Where(operation => operation.Options.Exclusive).ToArray())
            {
                if (_relabeled.ContainsKey(operation) || operation.Text == _text)
                    continue;
                _relabeled[operation] = operation.Text;
                operation.Report(_text);
            }
        }

        public void Dispose()
        {
            if (_disposed)
                return;
            _disposed = true;
            _timer.Dispose();
            foreach (var (operation, text) in _relabeled)
                if (operation.IsRunning && operation.Text == _text)
                    operation.Report(text);
        }
    }
}
