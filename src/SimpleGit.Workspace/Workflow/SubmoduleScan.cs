using SimpleGit.Core;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Threading;

namespace SimpleGit.Workspace.Workflow;

/// <summary>
/// "Changed inside" for the open checkout's submodules, read after the workspace status was applied (that status leaves
/// the submodules' content out, see <see cref="RepositoryStatus.SubmoduleContent"/>). One <c>git status</c> per
/// submodule, at most <see cref="Parallel"/> at a time, in the background. An answer is kept while the submodule's own
/// stamp (index, HEAD, references) is unchanged and, when the checkout is watched, no file under the submodule changed;
/// F5 reads every submodule again. Opening another checkout cancels the reads; the latest scan's answers are applied.
/// UI thread, except the reads.
/// </summary>
public sealed class SubmoduleScan
{
    /// <summary>Submodule reads that run at the same time.</summary>
    public const int Parallel = 2;

    /// <summary>Changes inside one submodule are counted up to this many ("10,000+ changed inside").</summary>
    public const int InsideLimit = 10_000;

    private readonly IUiDispatcher _ui;
    private readonly LatestRequest _list = new();
    private readonly Dictionary<string, Entry> _entries = new(StringComparer.Ordinal);
    private CancellationTokenSource _lifetime = new();
    private SemaphoreSlim _slots = new(Parallel, Parallel);
    private string? _checkout;

    /// <summary>One submodule's answer: the stamp and change sequence it was read at, and the read (null while unknown).</summary>
    private sealed class Entry(SubmoduleCheckout submodule, long? sequence, CancellationTokenSource cancel)
    {
        public SubmoduleCheckout Submodule { get; } = submodule;
        public long? Sequence { get; } = sequence;
        public CancellationTokenSource Cancel { get; } = cancel;
        /// <summary>How many changes inside (0: none), up to <see cref="InsideLimit"/>; null while unknown.</summary>
        public int? Inside { get; set; }
        public bool? ChangedInside => Inside is { } count ? count > 0 : null;
        public bool Done { get; set; }
    }

    public SubmoduleScan(IUiDispatcher ui) => _ui = ui;

    /// <summary>
    /// The watcher's change count for a folder (events at or below it), or null when the folder is not watched. Without
    /// it every scan reads every submodule again, since edits inside a submodule change none of its stamps.
    /// </summary>
    public Func<string, long?>? ChangeSequence { get; set; }

    /// <summary>Raised on the UI thread when <see cref="ChangedInside"/> changed.</summary>
    public event Action? Changed;

    /// <summary>Raised on the UI thread when a scan has every answer it asked for (<see cref="IsBusy"/> turned false).</summary>
    public event Action? Settled;

    /// <summary>Submodule reads started so far (tests).</summary>
    public int ReadsStarted { get; private set; }

    /// <summary>A scan is listing the submodules or reads are still running (tests, self-checks, the refresh benchmark).</summary>
    public bool IsBusy => _listing is { IsCurrent: true } || _entries.Values.Any(entry => !entry.Done);

    private RequestTicket? _listing;

    /// <summary>The submodule paths of <paramref name="checkout"/> known to have changes inside (empty for another checkout).</summary>
    public IReadOnlySet<string> ChangedInsideFor(RepositoryLocation checkout) =>
        _checkout != null && PathKeys.Same(_checkout, checkout.GitDirectory) ? ChangedInside : EmptySet;

    /// <summary>The submodule paths of the scanned checkout known to have changes inside.</summary>
    public IReadOnlySet<string> ChangedInside { get; private set; } = EmptySet;

    /// <summary>How many changes each read submodule of <paramref name="checkout"/> has inside (0: none); empty for another checkout.</summary>
    public IReadOnlyDictionary<string, int> InsideCountsFor(RepositoryLocation checkout) =>
        _checkout != null && PathKeys.Same(_checkout, checkout.GitDirectory) ? InsideCounts : EmptyCounts;

    /// <summary>How many changes each read submodule of the scanned checkout has inside (0: none).</summary>
    public IReadOnlyDictionary<string, int> InsideCounts { get; private set; } = EmptyCounts;

    /// <summary>The submodule's answer is still being read (a first read, not a re-read that keeps the previous answer).</summary>
    public bool IsReading(string path) => _entries.TryGetValue(path, out var entry) && !entry.Done && entry.Inside == null;

    private static readonly IReadOnlySet<string> EmptySet = new HashSet<string>(StringComparer.Ordinal);
    private static readonly IReadOnlyDictionary<string, int> EmptyCounts = new Dictionary<string, int>(StringComparer.Ordinal);

    /// <summary>
    /// After a status of <paramref name="session"/> was applied: lists the submodules (no Git process) and reads those whose
    /// answer is not known for their current stamp. <paramref name="force"/> reads all of them again (F5).
    /// <paramref name="listed"/>: the submodules as <see cref="GitRepository.ListSubmoduleCheckouts"/> listed them on the
    /// worker that read the status, so the scan starts at once (a checkout without submodules is never busy).
    /// </summary>
    public void Scan(WorkspaceSession session, bool force, IReadOnlyList<SubmoduleCheckout>? listed = null)
    {
        if (session.Status.SubmoduleContent || session.Location.WorktreePath == null)
        {
            // The status itself says which submodules changed inside (or there is no checkout): nothing to read.
            Reset(session.Location.GitDirectory);
            return;
        }
        if (_checkout == null || !PathKeys.Same(_checkout, session.Location.GitDirectory))
            Reset(session.Location.GitDirectory);
        if (listed != null)
        {
            _list.Cancel();
            _listing = null;
            Reconcile(session.Git, listed, force);
            return;
        }
        var ticket = _list.Begin();
        _listing = ticket;
        var git = session.Git;
        var location = session.Location;
        var lifetime = _lifetime.Token;
        _ = Task.Run(() =>
        {
            IReadOnlyList<SubmoduleCheckout> submodules;
            try { submodules = git.ListSubmoduleCheckouts(location) ?? []; }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { submodules = []; }
            _ui.Post(() =>
            {
                if (!ticket.IsCurrent || lifetime.IsCancellationRequested)
                    return;
                _listing = null;
                Reconcile(git, submodules, force);
            });
        }, ticket.Token);
    }

    /// <summary>Another checkout (or none): pending reads stop and the answers are dropped.</summary>
    public void Reset(string? checkout = null)
    {
        _list.Cancel();
        _lifetime.Cancel();
        _lifetime = new CancellationTokenSource();
        _slots = new SemaphoreSlim(Parallel, Parallel);
        _entries.Clear();
        _checkout = checkout;
        Publish();
    }

    private void Reconcile(GitRepository git, IReadOnlyList<SubmoduleCheckout> submodules, bool force)
    {
        var present = submodules.Select(submodule => submodule.Path).ToHashSet(StringComparer.Ordinal);
        foreach (var gone in _entries.Keys.Where(path => !present.Contains(path)).ToArray())
        {
            _entries[gone].Cancel.Cancel();
            _entries.Remove(gone);
        }
        foreach (var submodule in submodules)
        {
            var sequence = ChangeSequence?.Invoke(submodule.Directory);
            if (!force && _entries.TryGetValue(submodule.Path, out var known) && known.Submodule.Stamp == submodule.Stamp &&
                sequence != null && known.Sequence == sequence && (!known.Done || known.ChangedInside != null))
                continue;
            _entries.TryGetValue(submodule.Path, out var replaced);
            replaced?.Cancel.Cancel();
            // The previous answer stays shown until the new one arrives (no caption flicker on every refresh).
            var entry = new Entry(submodule, sequence, CancellationTokenSource.CreateLinkedTokenSource(_lifetime.Token))
            {
                Inside = replaced?.Inside
            };
            _entries[submodule.Path] = entry;
            Read(git, entry);
        }
        Publish();
        if (!IsBusy)
            Settled?.Invoke();
    }

    private void Read(GitRepository git, Entry entry)
    {
        ReadsStarted++;
        var slots = _slots;
        var token = entry.Cancel.Token;
        _ = Task.Run(async () =>
        {
            int? answer = null;
            try
            {
                await slots.WaitAsync(token).ConfigureAwait(false);
                try { answer = await git.CountChangesInsideAsync(entry.Submodule, InsideLimit, token).ConfigureAwait(false); }
                finally { slots.Release(); }
            }
            catch (OperationCanceledException) { return; }
            catch (Exception ex) when (Operations.OperationTracker.IsReportable(ex) || ex is ObjectDisposedException)
            {
                // A broken submodule shows no caption; the next scan asks again.
            }
            _ui.Post(() =>
            {
                if (token.IsCancellationRequested || !_entries.TryGetValue(entry.Submodule.Path, out var current) ||
                    !ReferenceEquals(current, entry))
                    return;
                entry.Inside = answer;
                entry.Done = true;
                Publish();
                if (!IsBusy)
                    Settled?.Invoke();
            });
        }, CancellationToken.None);
    }

    private void Publish()
    {
        var next = _entries.Values.Where(entry => entry.ChangedInside == true).Select(entry => entry.Submodule.Path)
            .ToHashSet(StringComparer.Ordinal);
        var counts = _entries.Values.Where(entry => entry.Inside != null)
            .ToDictionary(entry => entry.Submodule.Path, entry => entry.Inside!.Value, StringComparer.Ordinal);
        var sameCounts = counts.Count == InsideCounts.Count && counts.All(pair => InsideCounts.TryGetValue(pair.Key, out var known) && known == pair.Value);
        if (next.SetEquals(ChangedInside) && sameCounts)
            return;
        ChangedInside = next;
        InsideCounts = counts;
        Changed?.Invoke();
    }
}
