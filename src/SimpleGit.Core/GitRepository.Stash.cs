using System.Globalization;

namespace SimpleGit.Core;

/// <summary>
/// One entry of the repository's stash (<c>refs/stash</c>), newest first as <c>git stash list</c> prints it. Stashes belong
/// to the repository: every worktree sees the same list.
/// </summary>
/// <param name="Index">n in <c>stash@{n}</c>.</param>
/// <param name="Id">The stash commit (its tree is the working tree's tracked files).</param>
/// <param name="Subject">The reflog subject as Git wrote it ("On main: message", "WIP on main: 1a2b3c4 subject").</param>
/// <param name="Message">The message after "On &lt;branch&gt;: ", or after "WIP on &lt;branch&gt;: " for an automatic one.</param>
/// <param name="Branch">The branch the stash was made on; null on a detached HEAD or when the subject does not say.</param>
/// <param name="IsWorkInProgress">Git's automatic message ("WIP on &lt;branch&gt;: &lt;commit&gt; &lt;subject&gt;"): no message was given.</param>
/// <param name="Created">When the stash was made (the stash commit's committer date).</param>
/// <param name="Parents">The base commit, the index commit and, for a stash with untracked files, the untracked-files commit.</param>
public sealed record StashEntry(int Index, string Id, string Subject, string Message, string? Branch, bool IsWorkInProgress,
    DateTimeOffset Created, IReadOnlyList<string> Parents)
{
    /// <summary>The reflog name, <c>stash@{n}</c>.</summary>
    public string Name => $"stash@{{{Index}}}";

    /// <summary>The commit HEAD was at when the stash was made.</summary>
    public string BaseId => Parents[0];

    /// <summary>The commit holding the untracked files (<c>stash^3</c>), or null when the stash has none.</summary>
    public string? UntrackedId => Parents.Count > 2 ? Parents[2] : null;
}

/// <summary>A file of a stash: a tracked change (<c>stash^1</c> → <c>stash</c>) or an untracked file (from <c>stash^3</c>, Added).</summary>
public sealed record StashFile(string Path, string? OldPath, char Code, bool IsUntracked);

/// <summary>The result of <see cref="GitRepository.StashAsync"/>: <see cref="Created"/> is false when there was nothing to stash.</summary>
public sealed record StashPushResult(bool Created, string? Id);

/// <summary>
/// The result of <see cref="GitRepository.ApplyStashAsync"/>. <see cref="IndexRestored"/> is false when the stash had
/// staged changes that could not be staged again (Git applied the changes unstaged, or stopped with conflicts).
/// <see cref="Conflicts"/> lists the paths Git left unmerged; the stash is then kept.
/// </summary>
public sealed record StashApplyResult(bool IndexRestored, IReadOnlyList<string> Conflicts, bool Dropped)
{
    public bool HasConflicts => Conflicts.Count > 0;
}

/// <summary>
/// Stashes: list, push, apply (with or without dropping), drop, and a stash's files and comparisons. Writes run under the
/// repository's write lock; apply and drop first check that <c>stash@{n}</c> is still the commit the caller saw.
/// </summary>
public sealed partial class GitRepository
{
    /// <summary>What every stash write says when <c>stash@{n}</c> is no longer the stash the caller saw.</summary>
    public const string StashListChanged = "The stash list changed. Try again.";

    /// <summary>
    /// A cheap fingerprint of the stash list (the stash reference, its reflog and packed references: sizes and write
    /// times, no Git process). Equal fingerprints mean <see cref="ListStashesAsync"/> returns the same list.
    /// </summary>
    public string ReadStashStamp(RepositoryLocation repository) => FileStamps.Combine(
    [
        Path.Combine(repository.CommonDirectory, "logs", "refs", "stash"),
        Path.Combine(repository.CommonDirectory, "refs", "stash"),
        Path.Combine(repository.CommonDirectory, "packed-refs"),
        // The reftable backend keeps references and logs in tables; its table list changes with every update.
        Path.Combine(repository.CommonDirectory, "reftable", "tables.list")
    ]);

    /// <summary>The repository's stashes, newest first (<c>git stash list</c>). Empty for a bare repository.</summary>
    public async Task<IReadOnlyList<StashEntry>> ListStashesAsync(RepositoryLocation repository, CancellationToken token = default)
    {
        if (repository.WorktreePath is not { } directory)
            return [];
        // Git lists the stash from its reflog. With the files backend and no reflog there is nothing to list (Git prints
        // nothing even when refs/stash itself exists), so no process is needed: the common case of a repository that
        // never stashed.
        if (!Directory.Exists(Path.Combine(repository.CommonDirectory, "reftable")) &&
            !File.Exists(Path.Combine(repository.CommonDirectory, "logs", "refs", "stash")))
            return [];
        if (ReadOptions.Stash != ReadRoute.Command &&
            await Task.Run(() => TryReadStashList(repository, token), token).ConfigureAwait(false) is { } native)
            return ParseStashList(native);
        var result = await _git.RunAsync(directory,
            ["stash", "list", "-z", "--no-show-signature", "--format=%H%x00%gs%x00%ct%x00%P"], token).ConfigureAwait(false);
        result.EnsureSuccess();
        return ParseStashList(result.Output);
    }

    /// <summary>
    /// What <c>git stash list -z --format=%H%x00%gs%x00%ct%x00%P</c> prints, read in-process: the stash reflog
    /// (<c>logs/refs/stash</c>, newest entry last in the file, first in the list) and each entry's commit (committer time
    /// and parents, through libgit2). Null where Git could answer differently: the reftable backend, replace references,
    /// grafts, a shallow repository, environment variables that change what Git reads, an entry without a commit.
    /// </summary>
    internal string? TryReadStashList(RepositoryLocation repository, CancellationToken token)
    {
        try
        {
            var common = repository.CommonDirectory;
            var log = Path.Combine(common, "logs", "refs", "stash");
            if (_git.StandardAttributeFiles() == null || Directory.Exists(Path.Combine(common, "reftable")) ||
                File.Exists(Path.Combine(common, "shallow")) || File.Exists(Path.Combine(common, "info", "grafts")) ||
                Directory.Exists(Path.Combine(common, "refs", "replace")) && Directory.EnumerateFileSystemEntries(Path.Combine(common, "refs", "replace")).Any() ||
                File.Exists(Path.Combine(common, "packed-refs")) && File.ReadLines(Path.Combine(common, "packed-refs")).Any(line => line.Contains(" refs/replace/", StringComparison.Ordinal)))
                return null;
            if (!File.Exists(log))
                return "";
            // Git walks the reflog of an existing refs/stash only.
            if (!File.Exists(Path.Combine(common, "refs", "stash")) &&
                !(File.Exists(Path.Combine(common, "packed-refs")) &&
                  File.ReadLines(Path.Combine(common, "packed-refs")).Any(line => line.EndsWith(" refs/stash", StringComparison.Ordinal))))
                return null;
            var lines = new System.Text.UTF8Encoding(false, true).GetString(File.ReadAllBytes(log))
                .Split('\n', StringSplitOptions.RemoveEmptyEntries);
            using var lease = _handles.Open(repository.CommandDirectory, repository);
            var repo = lease.Repository;
            var output = new System.Text.StringBuilder();
            for (var index = lines.Length - 1; index >= 0; index--)
            {
                token.ThrowIfCancellationRequested();
                // "<old> <new> <committer> <time> <zone>\t<message>"
                var line = lines[index];
                var tab = line.IndexOf('\t');
                var id = line.Length >= 82 && line[40] == ' ' && line[81] == ' ' ? line[41..81] : null;
                if (id == null || id.AsSpan().IndexOfAnyExcept("0123456789abcdef") >= 0 || id.All(c => c == '0') ||
                    LibGit2Sharp.RepositoryExtensions.Lookup<LibGit2Sharp.Commit>(repo, id) is not { } commit)
                    return null;
                var subject = tab < 0 ? "" : line[(tab + 1)..];
                if (output.Length > 0)
                    output.Append('\0');
                output.Append(id).Append('\0').Append(subject).Append('\0')
                    .Append(commit.Committer.When.ToUnixTimeSeconds().ToString(CultureInfo.InvariantCulture)).Append('\0')
                    .AppendJoin(' ', commit.Parents.Select(parent => parent.Sha));
            }
            return output.ToString();
        }
        catch (Exception ex) when (IsNativeWorkspaceReadError(ex) || ex is System.Text.DecoderFallbackException)
        {
            return null;
        }
    }

    internal static IReadOnlyList<StashEntry> ParseStashList(string output)
    {
        // -z ends every entry with NUL, and the format separates its four fields with NUL.
        var fields = output.Split('\0');
        var stashes = new List<StashEntry>();
        for (var index = 0; index + 3 < fields.Length; index += 4)
        {
            var id = fields[index].Trim('\n', '\r');
            if (id.Length == 0)
                break;
            var subject = fields[index + 1];
            var created = long.TryParse(fields[index + 2], NumberStyles.Integer, CultureInfo.InvariantCulture, out var seconds)
                ? DateTimeOffset.FromUnixTimeSeconds(seconds) : DateTimeOffset.MinValue;
            var parents = fields[index + 3].Split(' ', StringSplitOptions.RemoveEmptyEntries);
            if (parents.Length < 2)
                continue; // not a stash commit (Git's reflog may hold anything a script stored)
            var (branch, message, automatic) = ParseStashSubject(subject);
            stashes.Add(new StashEntry(stashes.Count, id, subject, message, branch, automatic, created, parents));
        }
        return stashes;
    }

    /// <summary>
    /// Splits Git's stash subject: "On &lt;branch&gt;: &lt;message&gt;" (a message was given), "WIP on &lt;branch&gt;: &lt;commit&gt;
    /// &lt;subject&gt;" (none was). A detached HEAD reads "(no branch)". Branch names cannot contain ':'.
    /// </summary>
    internal static (string? Branch, string Message, bool WorkInProgress) ParseStashSubject(string subject)
    {
        foreach (var (prefix, automatic) in new[] { ("WIP on ", true), ("On ", false) })
        {
            if (!subject.StartsWith(prefix, StringComparison.Ordinal))
                continue;
            var colon = subject.IndexOf(": ", prefix.Length, StringComparison.Ordinal);
            if (colon < 0)
                break;
            var branch = subject[prefix.Length..colon];
            return (branch is "(no branch)" or "" ? null : branch, subject[(colon + 2)..], automatic);
        }
        return (null, subject, false);
    }

    /// <summary>
    /// <c>git stash push [--include-untracked] [-m message]</c>. "No local changes to save" is a result
    /// (<see cref="StashPushResult.Created"/> false), not an error. <paramref name="token"/> applies only while waiting for
    /// another write to the repository.
    /// </summary>
    public async Task<StashPushResult> StashAsync(RepositoryLocation repository, string? message, bool includeUntracked = true,
        CancellationToken token = default)
    {
        StashPushResult? pushed = null;
        await InWriteLockAsync(repository, async () =>
        {
            var directory = RequireWorktree(repository);
            if (Operation(repository.GitDirectory) is { } operation)
                throw new GitException($"{operation}. Finish it before stashing.", 1);
            var before = await StashTipAsync(directory).ConfigureAwait(false);
            string[] untracked = includeUntracked ? ["--include-untracked"] : [];
            string[] described = string.IsNullOrWhiteSpace(message) ? [] : ["--message", message.Trim()];
            var result = await _git.RunAsync(directory, ["stash", "push", .. untracked, .. described], CancellationToken.None,
                readOnly: false).ConfigureAwait(false);
            result.EnsureSuccess();
            var after = await StashTipAsync(directory).ConfigureAwait(false);
            pushed = after != null && after != before ? new StashPushResult(true, after) : new StashPushResult(false, null);
        }, token).ConfigureAwait(false);
        return pushed!;
    }

    /// <summary>
    /// Applies <paramref name="stash"/> to the checkout as <c>git stash apply --index</c> does, after checking that
    /// <c>stash@{n}</c> is still that commit. When Git cannot restore the staged state ("conflicts in index") the changes are
    /// applied unstaged instead (<see cref="StashApplyResult.IndexRestored"/> false). Conflicts are a result with the
    /// unmerged paths, and the stash is kept. With <paramref name="drop"/> the stash is dropped after a clean apply (checked
    /// by commit ID again). Git's refusals (local changes or untracked files in the way) are errors and change nothing it
    /// did not report.
    /// </summary>
    public async Task<StashApplyResult> ApplyStashAsync(RepositoryLocation repository, StashEntry stash, bool drop,
        CancellationToken token = default)
    {
        EnsureObjectId(stash.Id);
        StashApplyResult? applied = null;
        await InWriteLockAsync(repository, async () =>
        {
            var directory = RequireWorktree(repository);
            if (Operation(repository.GitDirectory) is { } operation)
                throw new GitException($"{operation}. Finish it before applying a stash.", 1);
            await VerifyStashAsync(directory, stash).ConfigureAwait(false);
            if ((await UnmergedPathsAsync(directory).ConfigureAwait(false)).Count > 0)
                throw new GitException("Resolve the conflicts in this checkout before applying a stash.", 1);
            var staged = await HasStagedChangesAsync(directory, stash).ConfigureAwait(false);

            // Apply by commit ID: exactly the stash that was checked, whatever happens to the list meanwhile.
            var result = await _git.RunAsync(directory, ["stash", "apply", "--index", stash.Id], CancellationToken.None,
                readOnly: false).ConfigureAwait(false);
            var indexRestored = true;
            if (result.ExitCode != 0 && IsIndexConflict(result))
            {
                // The staged state cannot be restored on this index: apply the changes unstaged (Git left the checkout as it was).
                indexRestored = false;
                result = await _git.RunAsync(directory, ["stash", "apply", stash.Id], CancellationToken.None, readOnly: false)
                    .ConfigureAwait(false);
            }
            if (result.ExitCode != 0)
            {
                var conflicts = await UnmergedPathsAsync(directory).ConfigureAwait(false);
                if (conflicts.Count == 0)
                    result.EnsureSuccess();
                // With conflicts Git does not restore the index ("Index was not unstashed").
                applied = new StashApplyResult(!staged, conflicts, Dropped: false);
                return;
            }
            var dropped = false;
            if (drop && await StashAtAsync(directory, stash.Index).ConfigureAwait(false) == stash.Id)
            {
                await RunMutationAsync(directory, ["stash", "drop", "--quiet", stash.Name], false, false).ConfigureAwait(false);
                dropped = true;
            }
            applied = new StashApplyResult(indexRestored || !staged, [], dropped);
        }, token).ConfigureAwait(false);
        return applied!;
    }

    /// <summary>Drops <paramref name="stash"/> (<c>git stash drop stash@{n}</c>) after checking that it is still that commit.</summary>
    public Task DropStashAsync(RepositoryLocation repository, StashEntry stash, CancellationToken token = default)
    {
        EnsureObjectId(stash.Id);
        return InWriteLockAsync(repository, async () =>
        {
            var directory = RequireWorktree(repository);
            await VerifyStashAsync(directory, stash).ConfigureAwait(false);
            await RunMutationAsync(directory, ["stash", "drop", "--quiet", stash.Name], false, false).ConfigureAwait(false);
        }, token);
    }

    /// <summary>
    /// The files of <paramref name="stash"/>: its tracked changes (<c>stash^1</c> → <c>stash</c>, with renames) followed by
    /// its untracked files (the tree of <c>stash^3</c>, as Added). Read the same way History reads a commit's files.
    /// </summary>
    public async Task<IReadOnlyList<StashFile>> StashChangesAsync(RepositoryLocation repository, StashEntry stash,
        CancellationToken token = default)
    {
        EnsureObjectId(stash.Id);
        var tracked = await ListCommitFilesAsync(repository, new Commit(stash.Id, stash.Parents, "", "", ""), stash.BaseId, token)
            .ConfigureAwait(false);
        var files = tracked.Select(file => new StashFile(file.Path, file.OldPath, file.Code, IsUntracked: false)).ToList();
        if (stash.UntrackedId is { } untracked)
        {
            var added = await ListCommitFilesAsync(repository, new Commit(untracked, [], "", "", ""), null, token).ConfigureAwait(false);
            files.AddRange(added.Select(file => new StashFile(file.Path, null, 'A', IsUntracked: true)));
        }
        return files;
    }

    /// <summary>
    /// The comparison of one file of a stash, as History compares a commit with a chosen parent: a tracked change is the
    /// stash commit against its base commit, an untracked file the untracked-files commit against nothing (Added).
    /// </summary>
    public static DiffRequest StashDiffRequest(RepositoryLocation repository, StashEntry stash, StashFile file) =>
        file.IsUntracked
            ? new DiffRequest(repository.CommandDirectory, file.Path, null, DiffKind.Commit, stash.UntrackedId, null)
            : new DiffRequest(repository.CommandDirectory, file.Path, file.OldPath, DiffKind.Commit, stash.Id, stash.BaseId);

    // ------------------------------------------------------------------ helpers

    private async Task VerifyStashAsync(string directory, StashEntry stash)
    {
        if (!string.Equals(await StashAtAsync(directory, stash.Index).ConfigureAwait(false), stash.Id, StringComparison.OrdinalIgnoreCase))
            throw new GitException(StashListChanged, 1);
    }

    /// <summary>The commit of <c>stash@{n}</c>, or null when there is no such entry.</summary>
    private async Task<string?> StashAtAsync(string directory, int index)
    {
        var result = await _git.RunAsync(directory, ["rev-parse", "--verify", "--quiet", $"refs/stash@{{{index}}}^{{commit}}"],
            CancellationToken.None).ConfigureAwait(false);
        result.EnsureSuccess(1, 128);
        return result.ExitCode == 0 ? result.Output.Trim() : null;
    }

    private async Task<string?> StashTipAsync(string directory)
    {
        var result = await _git.RunAsync(directory, ["rev-parse", "--verify", "--quiet", "refs/stash^{commit}"],
            CancellationToken.None).ConfigureAwait(false);
        result.EnsureSuccess(1, 128);
        return result.ExitCode == 0 ? result.Output.Trim() : null;
    }

    /// <summary>The stash's index commit differs from its base: it holds staged changes.</summary>
    private async Task<bool> HasStagedChangesAsync(string directory, StashEntry stash)
    {
        if (stash.Parents.Count < 2)
            return false;
        var result = await _git.RunAsync(directory, ["rev-parse", $"{stash.BaseId}^{{tree}}", $"{stash.Parents[1]}^{{tree}}"],
            CancellationToken.None).ConfigureAwait(false);
        result.EnsureSuccess();
        var trees = Lines(result.Output);
        return trees.Length == 2 && trees[0] != trees[1];
    }

    /// <summary>Paths with unmerged index entries (<c>git ls-files --unmerged</c>), each once.</summary>
    private async Task<IReadOnlyList<string>> UnmergedPathsAsync(string directory)
    {
        var result = await _git.RunAsync(directory, ["ls-files", "--unmerged", "-z"], CancellationToken.None).ConfigureAwait(false);
        result.EnsureSuccess();
        var paths = new List<string>();
        foreach (var entry in result.Output.Split('\0', StringSplitOptions.RemoveEmptyEntries))
        {
            var tab = entry.IndexOf('\t');
            if (tab >= 0 && entry[(tab + 1)..] is { Length: > 0 } path && !paths.Contains(path, StringComparer.Ordinal))
                paths.Add(path);
        }
        return paths;
    }

    /// <summary>Git refused <c>--index</c> because the staged changes do not apply to the current index.</summary>
    private static bool IsIndexConflict(GitResult result)
    {
        var text = result.Error + "\n" + result.Output;
        return text.Contains("conflicts in index", StringComparison.OrdinalIgnoreCase) ||
               text.Contains("Try without --index", StringComparison.OrdinalIgnoreCase);
    }
}
