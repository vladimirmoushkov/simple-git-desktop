namespace GitWorktreeClient.Core;

/// <summary>What changed between two <see cref="GitRepositoryStamp"/>s.</summary>
[Flags]
public enum GitRepositoryChanges
{
    None = 0,
    /// <summary>The checkout's HEAD file (branch switch, detach, commit on a detached HEAD).</summary>
    Head = 1,
    /// <summary>The checkout's index (stage, unstage, commit, checkout).</summary>
    Index = 2,
    /// <summary>Loose or packed references of the repository and the checkout (commits, branches, fetch, tags).</summary>
    References = 4,
    /// <summary>Repository, worktree, global or system configuration (remotes, upstreams) and their literal includes.</summary>
    Configuration = 8,
    /// <summary>Worktree metadata: added, moved, removed, locked or unlocked worktrees and every worktree's HEAD.</summary>
    Worktrees = 16,
    /// <summary>FETCH_HEAD (a fetch ran, even if it changed no reference).</summary>
    FetchHead = 32,
    All = Head | Index | References | Configuration | Worktrees | FetchHead,
    /// <summary>The changes that can alter branches, worktrees or remotes (<see cref="GitRepositoryInventory"/>).</summary>
    Inventory = References | Configuration | Worktrees
}

/// <summary>
/// File system fingerprint of a repository: sizes and write times only, no content and no Git process
/// (about one directory listing of <c>refs</c> plus a dozen file stats). Equal stamps mean Git's answer for
/// the corresponding reads cannot have changed; a different stamp means it may have. Working tree files are
/// not covered: status must still be read when the user may have edited files.
/// </summary>
public sealed record GitRepositoryStamp(long Head, long Index, long References, long Configuration, long Worktrees, long FetchHead)
{
    /// <summary>The components that differ from <paramref name="previous"/> (everything when there is none).</summary>
    public GitRepositoryChanges CompareTo(GitRepositoryStamp? previous)
    {
        if (previous == null)
            return GitRepositoryChanges.All;
        var changes = GitRepositoryChanges.None;
        if (Head != previous.Head) changes |= GitRepositoryChanges.Head;
        if (Index != previous.Index) changes |= GitRepositoryChanges.Index;
        if (References != previous.References) changes |= GitRepositoryChanges.References;
        if (Configuration != previous.Configuration) changes |= GitRepositoryChanges.Configuration;
        if (Worktrees != previous.Worktrees) changes |= GitRepositoryChanges.Worktrees;
        if (FetchHead != previous.FetchHead) changes |= GitRepositoryChanges.FetchHead;
        return changes;
    }
}

/// <summary>Branches, worktrees and remotes as <c>ListBranchesAsync</c>, <c>ListWorktreesAsync</c> and <c>ListRemotesAsync</c> return them.</summary>
public sealed record GitRepositoryInventory(IReadOnlyList<BranchReference> Branches, IReadOnlyList<Worktree> Worktrees,
    IReadOnlyList<string> Remotes, GitRepositoryStamp Stamp);

/// <summary>Builds stamps from the file system.</summary>
internal static class StampReader
{
    public static GitRepositoryStamp Read(RepositoryLocation repository, IReadOnlyList<string> sharedConfigFiles)
    {
        var common = repository.CommonDirectory;
        var git = repository.GitDirectory;
        var linked = !PathText.Same(common, git, PathText.Default);

        var references = new Fnv();
        references.Add(FileStamps.Of(Path.Combine(common, "packed-refs")));
        AddTree(references, Path.Combine(common, "refs"));
        if (linked)
            AddTree(references, Path.Combine(git, "refs"));

        var configuration = new Fnv();
        var configs = new List<string> { Path.Combine(common, "config"), Path.Combine(git, "config.worktree") };
        configs.AddRange(sharedConfigFiles.Where(file => file.Length > 0));
        foreach (var file in configs.Distinct(StringComparer.Ordinal).ToArray())
        {
            configuration.Add(file).Add(FileStamps.Of(file));
            foreach (var include in Includes(file))
                configuration.Add(include).Add(FileStamps.Of(include));
        }
        configuration.Add(FileStamps.Of(Path.Combine(common, "remotes"))).Add(FileStamps.Of(Path.Combine(common, "branches")));

        var worktrees = new Fnv();
        worktrees.Add(FileStamps.Of(Path.Combine(common, "HEAD")));
        var metadata = Path.Combine(common, "worktrees");
        worktrees.Add(FileStamps.Of(metadata));
        if (Directory.Exists(metadata))
        {
            foreach (var entry in Directory.EnumerateDirectories(metadata).Order(StringComparer.Ordinal))
            {
                worktrees.Add(Path.GetFileName(entry));
                foreach (var name in new[] { "HEAD", "gitdir", "locked", "commondir" })
                    worktrees.Add(FileStamps.Of(Path.Combine(entry, name)));
                // A worktree whose folder disappeared becomes "prunable".
                var gitdir = Path.Combine(entry, "gitdir");
                if (File.Exists(gitdir))
                {
                    try { worktrees.Add(File.Exists(File.ReadAllText(gitdir).Trim()) ? "present" : "missing"); }
                    catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException) { worktrees.Add("?"); }
                }
            }
        }

        var fetch = new Fnv().Add(FileStamps.Of(Path.Combine(git, "FETCH_HEAD"))).Add(FileStamps.Of(Path.Combine(common, "FETCH_HEAD")));
        return new GitRepositoryStamp(new Fnv().Add(FileStamps.Of(Path.Combine(git, "HEAD"))).Value,
            new Fnv().Add(FileStamps.Of(Path.Combine(git, "index"))).Value,
            references.Value, configuration.Value, worktrees.Value, fetch.Value);
    }

    private static void AddTree(Fnv hash, string root)
    {
        if (!Directory.Exists(root))
        {
            hash.Add("-");
            return;
        }
        var options = new EnumerationOptions { RecurseSubdirectories = true, AttributesToSkip = 0, IgnoreInaccessible = true };
        var entries = new List<(string Name, long Length, long Time)>();
        foreach (var file in new DirectoryInfo(root).EnumerateFiles("*", options))
            entries.Add((Path.GetRelativePath(root, file.FullName), file.Length, file.LastWriteTimeUtc.Ticks));
        entries.Sort((left, right) => string.CompareOrdinal(left.Name, right.Name));
        foreach (var (name, length, time) in entries)
            hash.Add(name).Add(length).Add(time);
    }

    /// <summary>Literal <c>path =</c> values of [include] and [includeIf] sections (resolved like Git: relative to the file, "~/" to HOME).</summary>
    private static IEnumerable<string> Includes(string file)
    {
        string[] lines;
        try
        {
            if (!File.Exists(file) || new FileInfo(file).Length > 1 << 20)
                yield break;
            lines = File.ReadAllLines(file);
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            yield break;
        }
        var inInclude = false;
        foreach (var raw in lines)
        {
            var line = raw.Trim();
            if (line.StartsWith('['))
            {
                inInclude = line.StartsWith("[include", StringComparison.OrdinalIgnoreCase);
                continue;
            }
            if (!inInclude || !line.StartsWith("path", StringComparison.OrdinalIgnoreCase))
                continue;
            var equals = line.IndexOf('=');
            if (equals < 0)
                continue;
            var value = line[(equals + 1)..].Trim().Trim('"');
            if (value.StartsWith("~/", StringComparison.Ordinal))
                value = Path.Combine(Environment.GetEnvironmentVariable("HOME") ?? Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), value[2..]);
            string? resolved = null;
            try { resolved = Path.GetFullPath(Path.Combine(Path.GetDirectoryName(file)!, value)); }
            catch (Exception ex) when (ex is ArgumentException or NotSupportedException) { }
            if (resolved != null)
                yield return resolved;
        }
    }

    /// <summary>64-bit FNV-1a over UTF-16 code units and numbers.</summary>
    private sealed class Fnv
    {
        public long Value { get; private set; } = unchecked((long)14695981039346656037UL);

        public Fnv Add(string text)
        {
            foreach (var c in text)
                Mix(c);
            Mix('\u0001');
            return this;
        }

        public Fnv Add(long number)
        {
            for (var shift = 0; shift < 64; shift += 16)
                Mix((char)(number >> shift));
            return this;
        }

        private void Mix(char value) => Value = unchecked((Value ^ value) * 1099511628211L);
    }
}
