using System.Buffers.Binary;
using LibGit2Sharp;

namespace GitWorktreeClient.Core;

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
            if (_git.StandardAttributesDirectories() == null)
                return null;
            var directory = Path.TrimEndingDirectorySeparator(Path.GetFullPath(path));
            var gitDirectory = Path.Combine(directory, ".git");
            if (!SamePreviewPath(gitDirectory, previousCommonDirectory) || !Directory.Exists(gitDirectory) ||
                File.Exists(Path.Combine(gitDirectory, "commondir")) ||
                File.GetAttributes(directory).HasFlag(FileAttributes.ReparsePoint) ||
                File.GetAttributes(gitDirectory).HasFlag(FileAttributes.ReparsePoint))
                return null;

            using var repo = new Repository(directory);
            return !repo.Info.IsBare && SamePreviewPath(repo.Info.WorkingDirectory, directory) &&
                SamePreviewPath(repo.Info.Path, gitDirectory) && repo.Config.Get<string>("core.worktree") == null
                ? new RepositoryLocation(gitDirectory, gitDirectory, directory, false)
                : null;
        }
        catch (Exception ex) when (IsNativeWorkspaceReadError(ex))
        {
            return null;
        }
    }

    public async Task<RepositoryStatus> ReadWorkspaceStatusAsync(RepositoryLocation checkout, CancellationToken token = default)
    {
        if (checkout.WorktreePath != null)
        {
            var read = Task.Run(() => TryReadWorkspaceStatus(checkout, token), token);
            if (await read.WaitAsync(token).ConfigureAwait(false) is { } status)
                return status;
        }

        return await GetStatusAsync(checkout, token).ConfigureAwait(false);
    }

    private RepositoryStatus? TryReadWorkspaceStatus(RepositoryLocation checkout, CancellationToken token)
    {
        try
        {
            if (_git.StandardAttributesDirectories() is not { } systemDirectories ||
                Operation(checkout.GitDirectory) != null)
                return null;

            var directory = checkout.WorktreePath!;
            var indexPath = Path.Combine(checkout.GitDirectory, "index");
            var indexStamp = IndexStamp(indexPath);
            if (indexStamp == null || File.Exists(indexPath + ".lock") || !HasSimpleIndex(indexPath))
                return null;

            using var repo = new Repository(directory);
            if (repo.Info.IsBare || repo.Info.IsHeadUnborn || repo.Info.IsShallow ||
                !SamePreviewPath(repo.Info.WorkingDirectory, directory) ||
                !SamePreviewPath(repo.Info.Path, checkout.GitDirectory) ||
                !SupportsWorkspaceStatus(repo.Config) ||
                !SupportsWorkspaceAttributes(repo, checkout, systemDirectories, token))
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
            DllNotFoundException or TypeInitializationException or BadImageFormatException or ArgumentException;

    private static (long Length, DateTime WriteTime)? IndexStamp(string path)
    {
        var index = new FileInfo(path);
        return index.Exists ? (index.Length, index.LastWriteTimeUtc) : null;
    }

    private static bool HasSimpleIndex(string path)
    {
        // Versions 3 and 4 can carry intent-to-add and skip-worktree entry flags.
        // Leave those indexes to Git so the staged and unstaged labels remain authoritative.
        using var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
        Span<byte> header = stackalloc byte[8];
        stream.ReadExactly(header);
        return header[..4].SequenceEqual("DIRC"u8) && BinaryPrimitives.ReadUInt32BigEndian(header[4..]) == 2;
    }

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

    private static bool SupportsWorkspaceAttributes(Repository repo, RepositoryLocation checkout,
        IReadOnlyList<string> systemDirectories, CancellationToken token)
    {
        foreach (var attrs in SharedAttributeFiles(checkout, systemDirectories))
            if (!HasSimpleAttributes(attrs, name: null))
                return false;

        // Check the working attribute file at each ancestor of a tracked path, including
        // attributes which exist on disk but are excluded from Git's untracked-file list.
        var directories = new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "" };
        var index = repo.Index;
        foreach (var entry in index)
        {
            token.ThrowIfCancellationRequested();
            if (entry.StageLevel != StageLevel.Staged || entry.AssumeUnchanged ||
                entry.Mode is not (Mode.NonExecutableFile or Mode.ExecutableFile))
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
                !File.Exists(path) && index[indexPath] is { } attributes &&
                (repo.Lookup<Blob>(attributes.Id) is not { Size: <= SmallWorkingFileLimit, IsBinary: false } source ||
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
