using System.Globalization;
using System.Runtime.CompilerServices;
using System.Text;
using System.Text.RegularExpressions;

namespace GitWorktreeClient.Core;

public sealed partial class GitRepository
{
    private const int SyntaxSourceLimit = 2 * 1024 * 1024;

    public async Task<IReadOnlyList<CommitFile>> ListCommitFilesAsync(RepositoryLocation repository,
        Commit commit, string? parent, CancellationToken token = default)
    {
        ValidateCommitParent(commit, parent);
        var route = ReadOptions.CommitFiles == ReadRoute.Auto ? CommitFilesRoute(repository) : ReadOptions.CommitFiles;
        if (route == ReadRoute.Native && commit.Id.Length == 40 &&
            await Task.Run(() => TryListPlainCommitFiles(repository, commit.Id, parent, token), token)
                .ConfigureAwait(false) is { } filesFromTree)
            return filesFromTree;
        if (route is ReadRoute.Native or ReadRoute.Helper &&
            await TryListCommitFilesWithHelperAsync(repository, commit.Id, parent, token).ConfigureAwait(false) is { } filesFromHelper)
            return filesFromHelper;

        return await ListCommitFilesWithProcessAsync(repository, commit, parent, token).ConfigureAwait(false);
    }

    /// <summary>
    /// A running diff-tree helper answers in a few milliseconds on any repository size. Without one, small
    /// repositories are answered in-process (libgit2's tree comparison grows with the tree, not the change),
    /// and larger ones start the helper, which costs one process start like the command line and makes the
    /// following selections cheap.
    /// </summary>
    private ReadRoute CommitFilesRoute(RepositoryLocation repository)
    {
        if (_helpers.IsWarm<DiffTreeHelper>(repository))
            return ReadRoute.Helper;
        var index = repository.WorktreePath == null ? null : GitIndexFile.ReadHeader(Path.Combine(repository.GitDirectory, "index"));
        return index is { } header && header.Count <= ReadOptions.NativeStatusEntryLimit ? ReadRoute.Native : ReadRoute.Helper;
    }

    internal async Task<IReadOnlyList<CommitFile>?> TryListCommitFilesWithHelperAsync(RepositoryLocation repository,
        string commit, string? parent, CancellationToken token)
    {
        // `git diff A B` (porcelain, used by the command route for a parent) differs from diff-tree only
        // through these settings and submodule ignore rules; leave those cases to the command line.
        if (parent != null && !PorcelainDiffMatchesPlumbing(repository))
            return null;
        var (answered, changes) = await _helpers.TryUseAsync<DiffTreeHelper, IReadOnlyList<DiffTreeHelper.RawChange>>(repository,
            (helper, limit) => helper.ChangesAsync(commit.ToLowerInvariant(), parent?.ToLowerInvariant(), limit), token).ConfigureAwait(false);
        if (!answered || parent != null && changes.Any(change => change.SourceMode == "160000" || change.TargetMode == "160000"))
            return null;
        return changes.Select(change => new CommitFile(change.Path, change.OldPath, change.Status)).ToArray();
    }

    private bool PorcelainDiffMatchesPlumbing(RepositoryLocation repository)
    {
        try
        {
            if (_git.StandardAttributeFiles() == null)
                return false;
            using var lease = _handles.Open(ObjectDirectory(repository), repository);
            var config = lease.Repository.Config;
            return config.Get<string>("diff.relative") == null && config.Get<string>("diff.orderFile") == null &&
                   config.Get<string>("diff.ignoreSubmodules") == null && config.Get<string>("diff.external") == null &&
                   !config.Any(entry => entry.Key.StartsWith("submodule.", StringComparison.OrdinalIgnoreCase) &&
                                        entry.Key.EndsWith(".ignore", StringComparison.OrdinalIgnoreCase));
        }
        catch (Exception ex) when (IsNativeWorkspaceReadError(ex))
        {
            return false;
        }
    }

    internal async Task<IReadOnlyList<CommitFile>> ListCommitFilesWithProcessAsync(RepositoryLocation repository,
        Commit commit, string? parent, CancellationToken token)
    {
        var args = parent == null
            ? new[] { "diff-tree", "--root", "--no-commit-id", "-r", "--name-status", "-z", "-M", "-l500",
                commit.Id, "--" }
            : new[] { "diff", "--name-status", "-z", "-M", "-l500", parent, commit.Id, "--" };
        var result = await _git.RunAsync(repository.CommandDirectory, args, token).ConfigureAwait(false);
        result.EnsureSuccess();
        var fields = result.Output.Split('\0');
        var files = new List<CommitFile>(fields.Length / 2);
        for (var index = 0; index + 1 < fields.Length && fields[index].Length > 0;)
        {
            var code = fields[index++][0];
            var first = fields[index++];
            if (code is 'R' or 'C' && index < fields.Length)
                files.Add(new CommitFile(fields[index++], first, code));
            else
                files.Add(new CommitFile(first, null, code));
        }
        return files;
    }

    public PagedStream<PatchLine> OpenDiff(DiffRequest request, int pageSize = 400) =>
        new(token => StreamPatchAsync(request, PatchReadOptions.Default, token), pageSize);

    /// <summary>As <see cref="OpenDiff(DiffRequest, int)"/>, with a per-line limit and carriage-return handling of the caller's choice.</summary>
    public PagedStream<PatchLine> OpenDiff(DiffRequest request, PatchReadOptions options, int pageSize = 400) =>
        new(token => StreamPatchAsync(request, options, token), pageSize);

    public IAsyncEnumerable<PatchLine> ReadDiffLinesAsync(DiffRequest request, CancellationToken token = default) =>
        StreamPatchAsync(request, PatchReadOptions.Default, token);

    /// <summary>As <see cref="ReadDiffLinesAsync(DiffRequest, CancellationToken)"/>, with <paramref name="options"/>.</summary>
    public IAsyncEnumerable<PatchLine> ReadDiffLinesAsync(DiffRequest request, PatchReadOptions options, CancellationToken token = default) =>
        StreamPatchAsync(request, options, token);

    public IAsyncEnumerable<PatchLine> ReadPreviewDiffLinesAsync(RepositoryLocation checkout, DiffRequest request,
        CancellationToken token = default) => ReadPreviewDiffLinesAsync(checkout, request, PatchReadOptions.Default, token);

    /// <summary>
    /// As <see cref="ReadPreviewDiffLinesAsync(RepositoryLocation, DiffRequest, CancellationToken)"/>, with <paramref name="options"/>.
    /// The in-process and the Git route split, shorten and keep carriage returns identically.
    /// </summary>
    public async IAsyncEnumerable<PatchLine> ReadPreviewDiffLinesAsync(RepositoryLocation checkout, DiffRequest request,
        PatchReadOptions options, [EnumeratorCancellation] CancellationToken token = default)
    {
        string? preview = null;
        if (request is { OldPath: null, FullContext: false, IgnoreWhitespace: false } && checkout.WorktreePath == request.Directory)
        {
            if (request.Kind == DiffKind.Worktree)
                preview = await Task.Run(() => TryReadSmallWorkingPatch(checkout, request, token), token).ConfigureAwait(false);
            else if (request is { Kind: DiffKind.Commit, Commit.Length: 40 } && checkout.WorktreePath != null)
                preview = await Task.Run(() => TryReadSmallCommitPatch(checkout, request, token), token).ConfigureAwait(false);
        }
        var lines = preview == null ? ReadGitPatchAsync(request, options, token) : ReadPreviewPatchAsync(preview, options, token);
        await foreach (var line in ParsePatchAsync(lines).ConfigureAwait(false))
            yield return line;
    }

    public Task ExportDiffAsync(DiffRequest request, Stream destination, CancellationToken token = default) =>
        _git.CopyOutputAsync(request.Directory, PatchArguments(request), destination, request.Kind == DiffKind.Untracked,
            token);

    public async Task<string?> ReadDiffSideAsync(DiffRequest request, bool old, CancellationToken token = default)
    {
        var path = old ? request.OldPath ?? request.Path : request.Path;
        if (!old && request.Kind is DiffKind.Worktree or DiffKind.Untracked or DiffKind.Conflict)
        {
            var filePath = Path.GetFullPath(Path.Combine(request.Directory, path));
            var relative = Path.GetRelativePath(request.Directory, filePath);
            if (Path.IsPathRooted(relative) || relative == ".." ||
                relative.StartsWith($"..{Path.DirectorySeparatorChar}", StringComparison.Ordinal))
                return null;

            try
            {
                var info = new FileInfo(filePath);
                if (!info.Exists || info.Length > SyntaxSourceLimit ||
                    info.Attributes.HasFlag(FileAttributes.ReparsePoint))
                    return null;
                using var input = new FileStream(filePath, FileMode.Open, FileAccess.Read,
                    FileShare.ReadWrite | FileShare.Delete, 4096, useAsync: true);
                var length = input.Length;
                if (length > SyntaxSourceLimit)
                    return null;
                using var reader = new StreamReader(input, Encoding.UTF8, detectEncodingFromByteOrderMarks: true);
                var buffer = new char[(int)length + 1];
                var count = await reader.ReadBlockAsync(buffer.AsMemory(), token).ConfigureAwait(false);
                var source = count < buffer.Length && input.Length <= SyntaxSourceLimit ? new string(buffer, 0, count) : null;
                return source?.Contains('\0') == false ? source : null;
            }
            catch (IOException) { return null; }
            catch (UnauthorizedAccessException) { return null; }
        }

        string? revision = request.Kind switch
        {
            DiffKind.Untracked => null,
            DiffKind.Worktree => "",
            DiffKind.Index => old ? "HEAD" : "",
            DiffKind.Conflict => "HEAD",
            DiffKind.Commit => old ? request.Parent : request.Commit,
            _ => throw new ArgumentOutOfRangeException(nameof(request))
        };
        if (revision == null)
            return null;

        var objectSpec = $"{revision}:{path}";
        if (ReadOptions.ObjectContent != ReadRoute.Command && request.Directory == Path.GetFullPath(request.Directory) &&
            await TryReadSourceWithHelperAsync(request, revision, path, objectSpec, token).ConfigureAwait(false) is { } answer)
            return answer.Source;

        var size = await _git.RunAsync(request.Directory, ["cat-file", "-s", objectSpec], token).ConfigureAwait(false);
        if (size.ExitCode != 0 || !long.TryParse(size.Output, CultureInfo.InvariantCulture, out var bytes) ||
            bytes > SyntaxSourceLimit)
            return null;

        var body = await _git.RunAsync(request.Directory, ["cat-file", "blob", objectSpec], token,
            outputLimit: SyntaxSourceLimit + 1).ConfigureAwait(false);
        return body.ExitCode == 0 && !body.Output.Contains('\0') ? body.Output : null;
    }

    private sealed record SourceAnswer(string? Source);

    /// <summary>
    /// The same answer as <c>cat-file -s</c> plus <c>cat-file blob</c>, from the long-lived cat-file helper.
    /// Index paths (":path") are resolved through the parsed index, because a long-lived Git process reads
    /// the index once; HEAD and object IDs are resolved by Git on every request. Null: use the command line.
    /// </summary>
    private async Task<SourceAnswer?> TryReadSourceWithHelperAsync(DiffRequest request, string revision, string path, string objectSpec,
        CancellationToken token)
    {
        if (RepositoryLayout.Locate(request.Directory) is not { } location)
            return null;
        var name = objectSpec;
        if (revision.Length == 0)
        {
            if (location.WorktreePath == null || _indexes.Read(Path.Combine(location.GitDirectory, "index")) is not { } index ||
                index.Extensions.Contains("link") || index.Extensions.Contains("sdir"))
                return null;
            if (index.Find(path) is not { } entry)
                return new SourceAnswer(null);
            name = entry.ObjectId;
        }

        var (answered, blob) = await _helpers.TryUseAsync<CatFileHelper, (CatFileHelper.ObjectInfo? Info, byte[]? Content)>(location,
            (helper, limit) => helper.ReadBlobAsync(name, SyntaxSourceLimit, limit), token).ConfigureAwait(false);
        if (!answered)
            return null;
        if (blob.Content == null)
            return new SourceAnswer(null);
        // Decode exactly as Process.StandardOutput does for the command line (UTF-8, byte order marks honoured).
        using var reader = new StreamReader(new MemoryStream(blob.Content), new UTF8Encoding(false), detectEncodingFromByteOrderMarks: true);
        var text = await reader.ReadToEndAsync(token).ConfigureAwait(false);
        return new SourceAnswer(text.Contains('\0') ? null : text);
    }

    private async IAsyncEnumerable<PatchLine> StreamPatchAsync(DiffRequest request, PatchReadOptions options,
        [EnumeratorCancellation] CancellationToken token)
    {
        await foreach (var line in ParsePatchAsync(ReadGitPatchAsync(request, options, token)).ConfigureAwait(false))
            yield return line;
    }

    private IAsyncEnumerable<string> ReadGitPatchAsync(DiffRequest request, PatchReadOptions options, CancellationToken token) =>
        _git.StreamAsync(request.Directory, PatchArguments(request), '\n', options.LineLimit, literalPaths: true,
            allowCodeOne: request.Kind == DiffKind.Untracked, token: token, keepCarriageReturn: options.KeepCarriageReturn);

    /// <summary>Splits an in-process patch exactly as <see cref="GitProcess.StreamAsync"/> splits Git's output.</summary>
    private static async IAsyncEnumerable<string> ReadPreviewPatchAsync(string patch, PatchReadOptions options,
        [EnumeratorCancellation] CancellationToken token)
    {
        var start = 0;
        while (start < patch.Length)
        {
            token.ThrowIfCancellationRequested();
            var end = patch.IndexOf('\n', start);
            var line = patch.AsSpan(start, (end < 0 ? patch.Length : end) - start);
            var truncated = line.Length > options.LineLimit;
            if (truncated)
                line = line[..options.LineLimit];
            if (!options.KeepCarriageReturn && line.EndsWith("\r"))
                line = line[..^1];
            yield return truncated ? string.Concat(line, GitProcess.ShortenedLineMarker) : line.ToString();
            if (end < 0)
                break;
            start = end + 1;
        }
        await Task.CompletedTask.ConfigureAwait(false);
    }

    private static async IAsyncEnumerable<PatchLine> ParsePatchAsync(IAsyncEnumerable<string> lines)
    {
        var oldLine = 0;
        var newLine = 0;
        var oldRemaining = 0;
        var newRemaining = 0;
        await foreach (var line in lines.ConfigureAwait(false))
        {
            if (HunkHeader().Match(line) is { Success: true } match)
            {
                oldLine = ParseNumber(match.Groups[1].Value);
                oldRemaining = match.Groups[2].Success ? ParseNumber(match.Groups[2].Value) : 1;
                newLine = ParseNumber(match.Groups[3].Value);
                newRemaining = match.Groups[4].Success ? ParseNumber(match.Groups[4].Value) : 1;
                yield return new PatchLine(line, PatchLineKind.Hunk);
            }
            else if (line.Length > 0 && (oldRemaining > 0 || newRemaining > 0))
            {
                switch (line[0])
                {
                    case '+':
                        newRemaining--;
                        yield return new PatchLine(line, PatchLineKind.Added, NewLine: newLine++);
                        break;
                    case '-':
                        oldRemaining--;
                        yield return new PatchLine(line, PatchLineKind.Removed, oldLine++);
                        break;
                    case ' ':
                        oldRemaining--;
                        newRemaining--;
                        yield return new PatchLine(line, PatchLineKind.Context, oldLine++, newLine++);
                        break;
                    default:
                        yield return new PatchLine(line, PatchLineKind.Plain);
                        break;
                }
            }
            else
            {
                var kind = line.StartsWith('\\') ? PatchLineKind.Plain : PatchLineKind.Header;
                yield return new PatchLine(line, kind);
            }
        }
    }

    internal static IReadOnlyList<string> PatchArguments(DiffRequest request)
    {
        var flags = new[] { "--no-color", "--no-ext-diff", "--no-textconv", "--no-relative",
            "--diff-algorithm=myers", "--src-prefix=a/", "--dst-prefix=b/", "--output-indicator-new=+",
            "--output-indicator-old=-", "--output-indicator-context= ", "--submodule=short", "-M", "-l500",
            request.FullContext ? "--unified=1000000" : "--unified=3" };
        if (request.IgnoreWhitespace)
            flags = [.. flags, "--ignore-all-space"];
        string[] paths = request.OldPath is { } old && old != request.Path ? [old, request.Path] : [request.Path];

        if (request.Kind == DiffKind.Untracked)
            return ["diff", "--no-index", .. flags, "--", "/dev/null", request.Path];

        if (request.Kind == DiffKind.Commit)
        {
            EnsureObjectId(request.Commit ?? "");
            if (request.Parent == null)
                return ["diff-tree", "--root", "--no-commit-id", "-r", "-p", .. flags, request.Commit!, "--", .. paths];

            EnsureObjectId(request.Parent);
            return ["diff", .. flags, request.Parent, request.Commit!, "--", .. paths];
        }

        return request.Kind switch
        {
            DiffKind.Index => ["diff", "--cached", .. flags, "--", .. paths],
            // Unmerged: plain "git diff" prints a combined diff; against HEAD the conflict markers are added lines.
            DiffKind.Conflict => ["diff", .. flags, "HEAD", "--", .. paths],
            _ => ["diff", .. flags, "--", .. paths]
        };
    }

    private static void ValidateCommitParent(Commit commit, string? parent)
    {
        EnsureObjectId(commit.Id);
        if (parent == null && commit.Parents.Count == 0)
            return;

        if (parent == null || !commit.Parents.Contains(parent, StringComparer.Ordinal))
            throw new ArgumentException("Choose a parent of the selected commit.", nameof(parent));

        EnsureObjectId(parent);
    }

    private static int ParseNumber(string value) =>
        int.TryParse(value, NumberStyles.None, CultureInfo.InvariantCulture, out var parsed) ? parsed : 0;

    [GeneratedRegex(@"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@")]
    private static partial Regex HunkHeader();
}
