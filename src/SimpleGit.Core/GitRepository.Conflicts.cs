namespace SimpleGit.Core;

/// <summary>Which side of a conflict to keep: this checkout's (HEAD, "ours") or the commit being merged or picked ("theirs").</summary>
public enum ConflictSide { Ours, Theirs }

/// <summary>Resolving a conflicted path with one side's version, through Git (the index is only written by Git).</summary>
public sealed partial class GitRepository
{
    /// <summary>
    /// Resolves <paramref name="path"/> with one side's version and stages it: <c>git checkout --ours|--theirs -- path</c>
    /// then <c>git add -A -- path</c>. When that side deleted the file (it has no stage 2 or 3), the resolution is the
    /// deletion: the working file is removed and the removal staged.
    /// </summary>
    public Task TakeConflictSideAsync(RepositoryLocation repository, string path, ConflictSide side, CancellationToken token = default)
    {
        ArgumentException.ThrowIfNullOrEmpty(path);
        return InWriteLockAsync(repository, async () =>
        {
            var directory = RequireWorktree(repository);
            var unmerged = await _git.RunAsync(directory, ["ls-files", "--unmerged", "-z", "--", path], CancellationToken.None,
                literalPaths: true).ConfigureAwait(false);
            unmerged.EnsureSuccess();
            // "<mode> <object> <stage>\t<path>": the stages this path has.
            var stages = unmerged.Output.Split('\0', StringSplitOptions.RemoveEmptyEntries)
                .Where(entry => entry[(entry.IndexOf('\t') + 1)..] == path)
                .Select(entry => entry.Split('\t')[0].Split(' ')[^1]).ToHashSet(StringComparer.Ordinal);
            if (stages.Count == 0)
                throw new GitException($"{path} has no conflict to resolve.", -1);
            if (stages.Contains(side == ConflictSide.Ours ? "2" : "3"))
                await RunMutationAsync(directory, ["checkout", side == ConflictSide.Ours ? "--ours" : "--theirs", "--", path], true, false)
                    .ConfigureAwait(false);
            else
            {
                var full = Path.Combine(directory, path);
                if (File.Exists(full))
                    File.Delete(full);
            }
            await RunMutationAsync(directory, ["add", "-A", "--", path], true, false).ConfigureAwait(false);
        }, token);
    }
}
