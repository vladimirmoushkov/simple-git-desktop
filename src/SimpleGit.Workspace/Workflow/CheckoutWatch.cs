using System.Collections.Concurrent;
using SimpleGit.Core;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Settings;

namespace SimpleGit.Workspace.Workflow;

/// <summary>
/// The open checkout's change signal, from the platform's <see cref="IFileWatcher"/>: its working tree, the repository's
/// common Git directory and the checkout's own Git directory, each watched recursively. Every event that can change what a
/// refresh shows moves <see cref="Sequence"/> on. Left out: object files (<c>objects/</c>), the fsmonitor daemon's files,
/// and the checkout's own index and its lock (the index is in the repository stamp, and Git rewrites it when a status takes
/// the optional lock). Lost events (buffer overflow, a watcher failure) count as a change; so does every write the app runs
/// (<see cref="MarkChanged"/>). Thread-safe: events arrive on worker threads.
/// </summary>
/// <remarks>
/// Each root's events are matched against paths spelled like that root (Git may name the Git directory with a long path
/// where the checkout was opened by a short or differently cased one), so the Git directories are watched as roots of their
/// own and the working tree's watch leaves its <c>.git</c> folder to them.
/// </remarks>
public sealed class CheckoutWatch : IDisposable
{
    private readonly IFileWatcher? _watcher;
    private readonly object _gate = new();
    private readonly ConcurrentDictionary<string, long> _folders = new(PathKeys.Comparer);
    private Watched? _current;
    private long _sequence;
    private int _generation;

    /// <summary>One watched folder and the paths below it whose events do not count (folders end with a separator).</summary>
    internal sealed record Root(string Folder, string[] IgnoredFolders, string[] IgnoredFiles)
    {
        public bool Ignores(string path) =>
            IgnoredFolders.Any(folder => path.StartsWith(folder, PathKeys.Comparison)) ||
            IgnoredFiles.Any(file => string.Equals(path, file, PathKeys.Comparison));
    }

    private sealed record Watched(RepositoryLocation Location, IDisposable[] Watches, bool Complete);

    public CheckoutWatch(IFileWatcher? watcher) => _watcher = watcher;

    /// <summary>Moves on with every counted event, lost event and app write.</summary>
    public long Sequence => Interlocked.Read(ref _sequence);

    /// <summary>The platform offers a watcher (without one every activation reads the status).</summary>
    public bool HasWatcher => _watcher != null;

    /// <summary>Every root of <paramref name="location"/> is watched, so an unchanged <see cref="Sequence"/> means no change.</summary>
    public bool IsWatching(RepositoryLocation location) =>
        Volatile.Read(ref _current) is { Complete: true } current && Same(current.Location, location);

    private static bool Same(RepositoryLocation left, RepositoryLocation right) =>
        PathKeys.Same(left.GitDirectory, right.GitDirectory) && PathKeys.Same(left.WorktreePath, right.WorktreePath);

    /// <summary>
    /// Watches <paramref name="location"/> (the previous checkout's watches stop). The watches start on a worker; until all
    /// of them run, <see cref="IsWatching"/> is false. Watching the same checkout again keeps the running watches.
    /// </summary>
    public void Watch(RepositoryLocation location)
    {
        if (_watcher == null)
            return;
        lock (_gate)
        {
            if (_current is { } current && Same(current.Location, location))
                return;
        }
        Stop();
        var generation = Interlocked.Increment(ref _generation);
        _ = Task.Run(() => Start(location, generation));
    }

    /// <summary>The checkout was closed: nothing is watched.</summary>
    public void Stop()
    {
        Interlocked.Increment(ref _generation);
        Watched? previous;
        lock (_gate)
        {
            previous = _current;
            _current = null;
        }
        _folders.Clear();
        Bump();
        if (previous != null)
            foreach (var watch in previous.Watches)
                watch.Dispose();
    }

    /// <summary>The app is about to write (or wrote): the checkout counts as changed.</summary>
    public void MarkChanged() => Bump();

    /// <summary>
    /// The <see cref="Sequence"/> of the last counted event at or below <paramref name="folder"/> (a folder of the working
    /// tree), or of the moment the folder was first asked about (it is followed from then on); null when nothing is
    /// watched. Equal answers mean no change below the folder in between.
    /// </summary>
    public long? SequenceUnder(string folder)
    {
        if (Volatile.Read(ref _current) is not { Complete: true })
            return null;
        var key = Path.TrimEndingDirectorySeparator(Path.GetFullPath(folder));
        return _folders.GetOrAdd(key, _ => Sequence);
    }

    private void Start(RepositoryLocation location, int generation)
    {
        var watches = new List<IDisposable>();
        var complete = true;
        foreach (var root in Roots(location))
        {
            try { watches.Add(_watcher!.Watch(root.Folder, path => OnEvent(root, path))); }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException or PlatformNotSupportedException
                                           or InvalidOperationException or NotSupportedException)
            {
                complete = false;
            }
        }
        var watched = new Watched(location, watches.ToArray(), complete);
        var adopted = false;
        lock (_gate)
        {
            if (generation == Volatile.Read(ref _generation))
            {
                _current = watched;
                adopted = true;
            }
        }
        // A newer Watch or Stop came first: these watches are not needed.
        if (!adopted)
            foreach (var watch in watched.Watches)
                watch.Dispose();
    }

    /// <summary>
    /// The working tree (without its <c>.git</c> folder), the common Git directory, and the checkout's Git directory when it
    /// is not inside the common one; each with the paths below it that do not count.
    /// </summary>
    internal static IReadOnlyList<Root> Roots(RepositoryLocation location)
    {
        static string Full(string folder) => Path.TrimEndingDirectorySeparator(Path.GetFullPath(folder));
        static string Below(string folder) => folder + Path.DirectorySeparatorChar;
        static string[] OwnFiles(string git) =>
            [Path.Combine(git, "index"), Path.Combine(git, "index.lock"), Path.Combine(git, "fsmonitor--daemon.ipc")];

        var common = Full(location.CommonDirectory);
        var git = Full(location.GitDirectory);
        var gitInsideCommon = PathKeys.Same(git, common) || git.StartsWith(Below(common), PathKeys.Comparison);
        var roots = new List<Root>();
        if (location.WorktreePath is { } worktree)
        {
            var tree = Full(worktree);
            roots.Add(new Root(tree, [Below(Path.Combine(tree, ".git"))], [Path.Combine(tree, ".git")]));
        }
        roots.Add(new Root(common,
            [Below(Path.Combine(common, "objects")), Below(Path.Combine(common, "fsmonitor--daemon")),
             .. gitInsideCommon ? new[] { Below(Path.Combine(git, "fsmonitor--daemon")) } : []],
            gitInsideCommon ? OwnFiles(git) : []));
        if (!gitInsideCommon)
            roots.Add(new Root(git, [Below(Path.Combine(git, "fsmonitor--daemon"))], OwnFiles(git)));
        return roots;
    }

    /// <summary>One event from the platform watcher of <paramref name="root"/> (null: events were lost).</summary>
    internal void OnEvent(Root root, string? path)
    {
        if (path != null && root.Ignores(path))
            return;
        var sequence = Interlocked.Increment(ref _sequence);
        foreach (var folder in _folders.Keys)
            if (path == null || PathKeys.Same(path, folder) || path.StartsWith(folder + Path.DirectorySeparatorChar, PathKeys.Comparison))
                _folders[folder] = sequence;
    }

    private void Bump() => Interlocked.Increment(ref _sequence);

    public void Dispose() => Stop();
}
