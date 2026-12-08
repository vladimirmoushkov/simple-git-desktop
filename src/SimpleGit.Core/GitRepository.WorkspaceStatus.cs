using System.Diagnostics;
using LibGit2Sharp;

namespace SimpleGit.Core;

public sealed partial class GitRepository
{
    public async Task<RepositoryLocation> ReopenWorkspaceAsync(string path, string previousCommonDirectory, CancellationToken token = default)
    {
        var read = Task.Run(() => TryReopenWorkspace(path, previousCommonDirectory), token);
        return await read.WaitAsync(token).ConfigureAwait(false) ??
            await OpenAsync(path, token).ConfigureAwait(false);
    }

    private RepositoryLocation? TryReopenWorkspace(string path, string previousCommonDirectory)
    {
        try
        {
            if (_git.StandardAttributeFiles() == null)
                return null;
            var directory = Path.TrimEndingDirectorySeparator(Path.GetFullPath(path));
            var gitDirectory = Path.Combine(directory, ".git");
            if (!SamePreviewPath(gitDirectory, previousCommonDirectory) || !Directory.Exists(gitDirectory) ||
                File.Exists(Path.Combine(gitDirectory, "commondir")) ||
                File.GetAttributes(directory).HasFlag(FileAttributes.ReparsePoint) ||
                File.GetAttributes(gitDirectory).HasFlag(FileAttributes.ReparsePoint))
                return null;

            var candidate = new RepositoryLocation(gitDirectory, gitDirectory, directory, false);
            using var lease = _handles.Open(directory, candidate);
            var repo = lease.Repository;
            var paths = PathText.For(repo);
            return !repo.Info.IsBare && PathText.Same(repo.Info.WorkingDirectory, directory, paths) &&
                PathText.Same(repo.Info.Path, gitDirectory, paths) && repo.Config.Get<string>("core.worktree") == null
                ? candidate
                : null;
        }
        catch (Exception ex) when (IsNativeWorkspaceReadError(ex))
        {
            return null;
        }
    }

    /// <summary>
    /// The status the workspace shows: in-process on small simple checkouts, otherwise <c>git status</c> without the
    /// submodules' content (<see cref="RepositoryStatus.SubmoduleContent"/> false), so its time does not grow with what
    /// lies inside them. Where a configuration sets submodule ignore rules, Git's own answer is read in full instead.
    /// </summary>
    public async Task<RepositoryStatus> ReadWorkspaceStatusAsync(RepositoryLocation checkout, CancellationToken token = default)
    {
        var started = Stopwatch.GetTimestamp();
        var native = checkout.WorktreePath != null && UseNativeStatus(checkout);
        if (native)
        {
            var read = Task.Run(() => TryReadWorkspaceStatus(checkout, token), token);
            var status = await read.WaitAsync(token).ConfigureAwait(false);
            _statusRoutes.Record(checkout.GitDirectory, native: true,
                status == null ? double.PositiveInfinity : Stopwatch.GetElapsedTime(started).TotalMilliseconds);
            if (status != null)
                return status;
            started = Stopwatch.GetTimestamp();
        }

        var result = await GetStatusAsync(checkout, submoduleContent: !CanLeaveSubmoduleContent(checkout), token).ConfigureAwait(false);
        if (checkout.WorktreePath != null)
            _statusRoutes.Record(checkout.GitDirectory, native: false, Stopwatch.GetElapsedTime(started).TotalMilliseconds);
        return result;
    }

    /// <summary>
    /// Native status only pays off on small indexes: libgit2's status and the attribute pre-checks grow
    /// with the entry and directory count much faster than Git's own status (docs/perf/CORE.md has the
    /// crossover). The header read is 12 bytes; above the limit no native pre-check runs at all. Below it
    /// the route is chosen per repository from observed times (<see cref="RouteSelector"/>).
    /// </summary>
    private bool UseNativeStatus(RepositoryLocation checkout) => ReadOptions.Status switch
    {
        ReadRoute.Native => true,
        ReadRoute.Command or ReadRoute.Helper => false,
        _ => GitIndexFile.ReadHeader(Path.Combine(checkout.GitDirectory, "index")) is { } header &&
             header.Count <= ReadOptions.NativeStatusEntryLimit && _statusRoutes.PreferNative(checkout.GitDirectory)
    };

    internal RepositoryStatus? TryReadWorkspaceStatus(RepositoryLocation checkout, CancellationToken token)
    {
        try
        {
            if (_git.StandardAttributeFiles() is not { } systemFiles ||
                Operation(checkout.GitDirectory) != null)
                return null;

            var directory = checkout.WorktreePath!;
            var indexPath = Path.Combine(checkout.GitDirectory, "index");
            var indexStamp = IndexStamp(indexPath);
            if (indexStamp == null || File.Exists(indexPath + ".lock") || _indexes.Read(indexPath) is not { } index ||
                !HasSimpleIndex(index) || IndexStamp(indexPath) != indexStamp)
                return null;

            using var lease = _handles.Open(directory, checkout);
            var repo = lease.Repository;
            var paths = PathText.For(repo);
            if (repo.Info.IsBare || repo.Info.IsHeadUnborn || repo.Info.IsShallow ||
                !PathText.Same(repo.Info.WorkingDirectory, directory, paths) ||
                !PathText.Same(repo.Info.Path, checkout.GitDirectory, paths) ||
                !SupportsWorkspaceStatus(repo.Config) ||
                !SupportsWorkspaceAttributes(repo, checkout, index, systemFiles, token))
                return null;

            var head = repo.Head;
            if (head.Tip is not { } tip)
                return null;
            var branch = repo.Info.IsHeadDetached ? null : head.FriendlyName;
            var tracked = branch == null ? null : head.TrackedBranch;
            var ahead = 0;
            var behind = 0;
            if (tracked != null)
            {
                if (tracked.Tip is not { } upstream || !TryCountLinearTracking(tip, upstream, out ahead, out behind))
                    return null;
            }
            else if (branch != null && repo.Config.Get<string>($"branch.{branch}.merge") != null)
                return null;

            token.ThrowIfCancellationRequested();
            var entries = repo.RetrieveStatus(new StatusOptions
            {
                IncludeUntracked = true,
                RecurseUntrackedDirs = true,
                IncludeIgnored = false,
                DetectRenamesInIndex = true,
                DetectRenamesInWorkDir = false
            });
            var changes = new List<Change>();
            foreach (var item in entries)
            {
                token.ThrowIfCancellationRequested();
                if (WorkspaceChange(item) is not { } change)
                    return null;
                changes.Add(change);
            }

            // Report Git's rename pairing when both sides of a staged move may be present.
            if (changes.Any(item => item.IndexCode == 'A') && changes.Any(item => item.IndexCode == 'D'))
                return null;
            if (IndexStamp(indexPath) != indexStamp || File.Exists(indexPath + ".lock") ||
                Operation(checkout.GitDirectory) != null)
                return null;

            return new RepositoryStatus(tip.Sha, branch, tracked?.FriendlyName, ahead, behind,
                changes.OrderBy(item => item.IsUntracked).ThenBy(item => item.Path, StringComparer.Ordinal).ToArray(), null);
        }
        catch (Exception ex) when (IsNativeWorkspaceReadError(ex))
        {
            // Git handles index formats, native load errors and configuration outside this read path.
            return null;
        }
    }

    private static bool IsNativeWorkspaceReadError(Exception error) =>
        error is LibGit2SharpException or IOException or UnauthorizedAccessException or NotSupportedException or
            DllNotFoundException or TypeInitializationException or BadImageFormatException or ArgumentException or ObjectDisposedException;

    private static (long Length, DateTime WriteTime)? IndexStamp(string path)
    {
        var index = new FileInfo(path);
        return index.Exists ? (index.Length, index.LastWriteTimeUtc) : null;
    }

    // Versions 3 and 4 can carry intent-to-add and skip-worktree entry flags, and a split or sparse
    // index needs Git's own expansion. Leave those to Git so the staged and unstaged labels remain authoritative.
    private static bool HasSimpleIndex(GitIndexFile index) =>
        index.Version == 2 && !index.Extensions.Contains("link") && !index.Extensions.Contains("sdir");

    private static bool SupportsWorkspaceStatus(Configuration config) =>
        config.Get<bool>("core.sparsecheckout")?.Value != true &&
        config.Get<bool>("core.splitindex")?.Value != true &&
        config.Get<bool>("core.ignorestat")?.Value != true &&
        config.Get<bool>("extensions.worktreeconfig")?.Value != true &&
        config.Get<string>("extensions.objectformat") == null &&
        config.Get<string>("core.attributesfile") == null &&
        config.Get<string>("core.excludesfile") == null &&
        config.Get<string>("core.checkstat") == null &&
        config.Get<string>("status.renames") == null &&
        config.Get<string>("diff.renames") == null &&
        config.Get<bool>("core.trustctime")?.Value != false &&
        !config.Any(entry => entry.Key.StartsWith("filter.", StringComparison.OrdinalIgnoreCase) &&
                             !entry.Key.StartsWith("filter.lfs.", StringComparison.OrdinalIgnoreCase));

    private static bool SupportsWorkspaceAttributes(Repository repo, RepositoryLocation checkout, GitIndexFile index,
        IReadOnlyList<string> systemFiles, CancellationToken token)
    {
        foreach (var attrs in SharedAttributeFiles(checkout, systemFiles))
            if (!HasSimpleAttributes(attrs, name: null))
                return false;

        // Check the working attribute file at each ancestor of a tracked path, including
        // attributes which exist on disk but are excluded from Git's untracked-file list.
        // Ordinal on every platform: checking a directory twice is harmless, skipping one is not.
        var directories = new HashSet<string>(StringComparer.Ordinal) { "" };
        foreach (var entry in index.Entries)
        {
            token.ThrowIfCancellationRequested();
            if (entry.Stage != 0 || entry.AssumeValid || !entry.IsRegularFile)
                return false;
            var relative = entry.Path;
            while (relative.LastIndexOf('/') is var split && split >= 0)
            {
                relative = relative[..split];
                if (!directories.Add(relative))
                    break;
            }
        }

        foreach (var relative in directories)
        {
            token.ThrowIfCancellationRequested();
            var directory = new DirectoryInfo(Path.Combine(checkout.WorktreePath!, relative));
            if (directory.Exists && directory.Attributes.HasFlag(FileAttributes.ReparsePoint))
                return false;
            var path = Path.Combine(directory.FullName, ".gitattributes");
            var indexPath = relative.Length == 0 ? ".gitattributes" : $"{relative}/.gitattributes";
            if (!HasSimpleAttributes(path, name: null) ||
                !File.Exists(path) && index.AttributesEntry(indexPath) is { } attributes &&
                (repo.Lookup<Blob>(attributes.ObjectId) is not { Size: <= SmallWorkingFileLimit, IsBinary: false } source ||
                 !HasSimpleAttributes(new StreamReader(source.GetContentStream(), PreviewEncoding), name: null)))
                return false;
        }
        return true;
    }

    private static bool TryCountLinearTracking(LibGit2Sharp.Commit tip, LibGit2Sharp.Commit upstream, out int ahead, out int behind)
    {
        ahead = Distance(tip, upstream);
        if (ahead >= 0)
        {
            behind = 0;
            return true;
        }
        ahead = 0;
        behind = Distance(upstream, tip);
        return behind >= 0;

        static int Distance(LibGit2Sharp.Commit from, LibGit2Sharp.Commit to)
        {
            for (var count = 0; count <= 12; count++)
            {
                if (from.Id == to.Id)
                    return count;
                using var parents = from.Parents.GetEnumerator();
                if (!parents.MoveNext())
                    break;
                var parent = parents.Current;
                if (parents.MoveNext())
                    break;
                from = parent;
            }
            return -1;
        }
    }

    private static Change? WorkspaceChange(StatusEntry entry)
    {
        if (entry.FilePath.EndsWith('/'))
            return null;
        if (entry.State == FileStatus.NewInWorkdir)
            return new Change(entry.FilePath, null, '?', '?', true, false);

        const FileStatus indexChanges = FileStatus.NewInIndex | FileStatus.ModifiedInIndex | FileStatus.DeletedFromIndex;
        const FileStatus workingChanges = FileStatus.ModifiedInWorkdir | FileStatus.DeletedFromWorkdir;
        if (entry.State == FileStatus.Unaltered || (entry.State & ~(indexChanges | workingChanges)) != 0)
            return null;

        var index = (entry.State & indexChanges) switch
        {
            FileStatus.NewInIndex => 'A',
            FileStatus.ModifiedInIndex => 'M',
            FileStatus.DeletedFromIndex => 'D',
            0 => '.',
            _ => '\0'
        };
        var working = (entry.State & workingChanges) switch
        {
            FileStatus.ModifiedInWorkdir => 'M',
            FileStatus.DeletedFromWorkdir => 'D',
            0 => '.',
            _ => '\0'
        };
        return index == '\0' || working == '\0' ? null : new Change(entry.FilePath, null, index, working, false, false);
    }
}
