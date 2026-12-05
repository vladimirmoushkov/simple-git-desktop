using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Caching;

namespace GitWorktreeClient.Workspace.Comparison;

public readonly record struct FileStamp(long Size, DateTime WriteTime, DateTime CreationTime, FileAttributes Attributes);

/// <summary>Inputs that change whenever an uncommitted comparison could change.</summary>
public sealed record WorktreeStamp(FileStamp? Index, FileStamp? File, FileStamp? OldFile, string? Head);

/// <summary>
/// Cache key for one comparison. Commit comparisons are immutable (object IDs); worktree and index
/// comparisons carry a <see cref="WorktreeStamp"/> so any edit, stage or commit produces a new key.
/// </summary>
public sealed record ComparisonKey(string Repository, DiffKind Kind, string Path, string? OldPath, string? Commit,
    string? Parent, bool IgnoreWhitespace, bool FullContext, WorktreeStamp? Stamp)
{
    public bool IsImmutable => Kind == DiffKind.Commit;

    internal static ComparisonKey ForTest() => new("test", DiffKind.Worktree, "file", null, null, null, false, false, null);
}

/// <summary>Starts comparison reads and keeps completed comparisons in a bounded LRU cache.</summary>
public sealed class ComparisonService
{
    private readonly LruCache<ComparisonKey, ComparisonDocument> _completed;

    public ComparisonService(int maxEntries = 48, long maxBytes = 160L * 1024 * 1024)
    {
        _completed = new LruCache<ComparisonKey, ComparisonDocument>(maxEntries, maxBytes, document => document.EstimatedBytes);
    }

    public LruCache<ComparisonKey, ComparisonDocument> Cache => _completed;

    /// <summary>Builds the key. Reads file metadata for uncommitted comparisons, so call it off the UI thread.</summary>
    public static ComparisonKey CreateKey(RepositoryLocation checkout, DiffRequest request, string? head) =>
        new(checkout.CommonDirectory, request.Kind, request.Path, request.OldPath, request.Commit, request.Parent,
            request.IgnoreWhitespace, request.FullContext,
            request.Kind == DiffKind.Commit ? null : ReadStamp(checkout, request, head));

    public static WorktreeStamp ReadStamp(RepositoryLocation checkout, DiffRequest request, string? head)
    {
        var index = Stamp(Path.Combine(checkout.GitDirectory, "index"));
        return request.Kind == DiffKind.Index
            ? new WorktreeStamp(index, null, null, head)
            : new WorktreeStamp(index, Stamp(Path.Combine(request.Directory, request.Path)),
                request.OldPath != null ? Stamp(Path.Combine(request.Directory, request.OldPath)) : null, head);

        static FileStamp? Stamp(string path)
        {
            var file = new FileInfo(path);
            return file.Exists ? new FileStamp(file.Length, file.LastWriteTimeUtc, file.CreationTimeUtc, file.Attributes) : null;
        }
    }

    public bool TryGetCached(ComparisonKey key, out ComparisonDocument document) => _completed.TryGet(key, out document);

    /// <summary>Starts streaming the comparison on a worker. The document is returned at once and fills in.</summary>
    public ComparisonDocument Start(GitRepository git, RepositoryLocation checkout, ComparisonKey key, DiffRequest request,
        CancellationToken token, out Task completion, int? rowLimit = null)
    {
        var document = new ComparisonDocument(key, request) { RowLimit = rowLimit ?? ComparisonDocument.SourceRowLimit };
        completion = Task.Run(async () =>
        {
            Diagnostics.PerfTrace.Phase("comparison-read-start");
            try
            {
                await ComparisonBuilder.BuildAsync(git.ReadPreviewDiffLinesAsync(checkout, request, PatchReadOptions.Complete, token), document, token)
                    .ConfigureAwait(false);
            }
            catch (OperationCanceledException) { return; }
            Diagnostics.PerfTrace.Phase("comparison-read-end");

            if (!document.IsComplete || token.IsCancellationRequested)
                return;
            // An uncommitted comparison is cached only if its inputs did not change during the read.
            if (key.Stamp != null && ReadStamp(checkout, request, key.Stamp.Head) != key.Stamp)
                return;
            _completed.Set(key, document);
        }, CancellationToken.None);
        return document;
    }
}
