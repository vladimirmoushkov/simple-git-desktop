using System.Globalization;

namespace SimpleGit.Core;

/// <summary>
/// A submodule of a checkout as its index records it (a gitlink), and what its own checkout holds, read from files:
/// <paramref name="Recorded"/> is the commit the superproject's index records; <paramref name="GitDirectory"/> is null
/// while it is not initialized (its folder has no <c>.git</c>); <paramref name="Head"/> is the commit its HEAD names
/// and <paramref name="Branch"/> its branch (null when detached), both null when HEAD cannot be read from files
/// (an unborn branch, the reftable format); <paramref name="Stamp"/> is <see cref="SubmoduleCheckout.Stamp"/>.
/// </summary>
public sealed record SubmoduleEntry(string Path, string Recorded, string Directory, string? GitDirectory, string? Head,
    string? Branch, string? Stamp)
{
    public bool IsInitialized => GitDirectory != null;

    /// <summary>The folder name ("lint" for "tools/lint").</summary>
    public string Name => Path[(Path.LastIndexOf('/') + 1)..];

    /// <summary>The submodule's checkout, for the status read inside it; null while it is not initialized.</summary>
    public SubmoduleCheckout? Checkout => GitDirectory is { } gitDirectory ? new SubmoduleCheckout(Path, Directory, gitDirectory, Stamp ?? "") : null;
}

/// <summary>A submodule as <c>.gitmodules</c> declares it: its name, path, URL and the branch <c>--remote</c> follows (null: the remote's HEAD).</summary>
public sealed record SubmoduleDeclaration(string Name, string Path, string? Url, string? Branch);

/// <summary>
/// Two commits of a submodule compared: <paramref name="From"/> (what the superproject records) and <paramref name="To"/>
/// (what is checked out, or staged), each null when that commit is not in the submodule's repository
/// (<paramref name="FromMissing"/>, <paramref name="ToMissing"/>: not fetched there). <paramref name="Ahead"/> counts the
/// commits only <paramref name="To"/> has, <paramref name="Behind"/> those only <paramref name="From"/> has, with up to the
/// requested number of each, newest first. <paramref name="ToOnRemote"/>: some remote-tracking branch of the submodule
/// contains <paramref name="To"/> (null when not read).
/// </summary>
public sealed record SubmoduleCommits(Commit? From, Commit? To, int Ahead, int Behind, IReadOnlyList<Commit> AheadCommits,
    IReadOnlyList<Commit> BehindCommits, bool FromMissing, bool ToMissing, bool? ToOnRemote)
{
    public bool IsComparable => !FromMissing && !ToMissing;
}

/// <summary>Where a checkout sits inside a superproject: the superproject's working tree and the submodule's path in it ('/').</summary>
public sealed record SuperprojectLink(string Worktree, string Path)
{
    public string Name => System.IO.Path.GetFileName(System.IO.Path.TrimEndingDirectorySeparator(Worktree)) is { Length: > 0 } name ? name : Worktree;
}

/// <summary>
/// The submodules as sub-repositories: the list (from the index and the files of each submodule, no Git process), what
/// <c>.gitmodules</c> declares, the commits between what the superproject records and what is checked out, and how many
/// changes a submodule has inside. Every Git read here runs on demand (the user opens the list or a submodule).
/// </summary>
public sealed partial class GitRepository
{
    /// <summary>
    /// Every submodule of the checkout, initialized or not, in path order: the index's gitlinks with their recorded
    /// commits, and each initialized one's HEAD read from its files. No Git process. Empty without <c>.gitmodules</c> or
    /// for a bare repository; null when the index cannot be read here (missing, split, an unknown format).
    /// </summary>
    public IReadOnlyList<SubmoduleEntry>? ListSubmodules(RepositoryLocation checkout)
    {
        if (checkout.WorktreePath is not { } worktree)
            return [];
        if (!File.Exists(Path.Combine(worktree, ".gitmodules")))
            return [];
        if (Gitlinks(Path.Combine(checkout.GitDirectory, "index")) is not { } links)
            return null;
        var entries = new List<SubmoduleEntry>(links.Length);
        foreach (var (path, recorded) in links.OrderBy(link => link.Path, StringComparer.Ordinal))
        {
            var directory = Path.GetFullPath(Path.Combine(worktree, path));
            if (SubmoduleGitDirectory(directory) is { } gitDirectory)
            {
                var (head, branch) = ReadSubmoduleHead(gitDirectory);
                entries.Add(new SubmoduleEntry(path, recorded, directory, gitDirectory, head, branch, SubmoduleStamp(gitDirectory)));
            }
            else
                entries.Add(new SubmoduleEntry(path, recorded, directory, null, null, null, null));
        }
        return entries;
    }

    /// <summary>
    /// <see cref="ListSubmodules(RepositoryLocation)"/> for the checkout at <paramref name="worktree"/> (a superproject the
    /// app has not opened, such as the one of an open submodule). Files only; null when its Git directory or index cannot be read.
    /// </summary>
    public IReadOnlyList<SubmoduleEntry>? ListSubmodulesOf(string worktree)
    {
        var full = Path.GetFullPath(worktree);
        return SubmoduleGitDirectory(full) is { } gitDirectory ? ListSubmodules(new RepositoryLocation(gitDirectory, gitDirectory, full, false)) : null;
    }

    /// <summary>
    /// The commit a submodule's HEAD names, and its branch, from its files: HEAD, then a loose reference or
    /// <c>packed-refs</c> in its common directory. (null, branch) for an unborn branch; (null, null) when the files do
    /// not say (the reftable format, an unexpected HEAD).
    /// </summary>
    internal static (string? Commit, string? Branch) ReadSubmoduleHead(string gitDirectory)
    {
        try
        {
            var head = File.ReadAllText(Path.Combine(gitDirectory, "HEAD")).Trim();
            if (IsObjectId(head))
                return (head.ToLowerInvariant(), null);
            if (!head.StartsWith("ref: ", StringComparison.Ordinal))
                return (null, null);
            var name = head[5..].Trim();
            // The reftable format keeps a placeholder HEAD file; its references are not files.
            if (!name.StartsWith("refs/heads/", StringComparison.Ordinal) || name == "refs/heads/.invalid")
                return (null, null);
            var branch = name["refs/heads/".Length..];
            var common = gitDirectory;
            var commonFile = Path.Combine(gitDirectory, "commondir");
            if (File.Exists(commonFile))
                common = Path.GetFullPath(Path.Combine(gitDirectory, File.ReadAllText(commonFile).Trim()));
            var loose = Path.Combine(common, name.Replace('/', Path.DirectorySeparatorChar));
            if (File.Exists(loose))
                return File.ReadAllText(loose).Trim() is var value && IsObjectId(value) ? (value.ToLowerInvariant(), branch) : (null, branch);
            var packed = Path.Combine(common, "packed-refs");
            if (File.Exists(packed))
                foreach (var line in File.ReadLines(packed))
                {
                    if (line.Length > 41 && line[0] != '#' && line[0] != '^' && line.IndexOf(' ') is var space and (40 or 64) &&
                        string.Equals(line[(space + 1)..], name, StringComparison.Ordinal))
                        return (line[..space].ToLowerInvariant(), branch);
                }
            return (null, branch);
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException or NotSupportedException)
        {
            return (null, null);
        }
    }

    /// <summary>
    /// What <c>.gitmodules</c> in the checkout declares (<c>git config --file .gitmodules</c>): name, path, URL and branch
    /// of each submodule. Empty without the file.
    /// </summary>
    public async Task<IReadOnlyList<SubmoduleDeclaration>> ReadSubmoduleDeclarationsAsync(RepositoryLocation checkout,
        CancellationToken token = default)
    {
        if (checkout.WorktreePath is not { } worktree || !File.Exists(Path.Combine(worktree, ".gitmodules")))
            return [];
        var result = await _git.RunAsync(worktree, ["config", "--file", ".gitmodules", "--null", "--get-regexp", @"^submodule\."],
            token).ConfigureAwait(false);
        result.EnsureSuccess(1);
        return ParseDeclarations(result.Output);
    }

    /// <summary>"submodule.&lt;name&gt;.&lt;key&gt;\nvalue\0" records; a name may hold dots, the key is after the last one.</summary>
    internal static IReadOnlyList<SubmoduleDeclaration> ParseDeclarations(string output)
    {
        var values = new Dictionary<string, Dictionary<string, string>>(StringComparer.Ordinal);
        var order = new List<string>();
        foreach (var record in output.Split('\0', StringSplitOptions.RemoveEmptyEntries))
        {
            var newline = record.IndexOf('\n');
            var key = newline < 0 ? record : record[..newline];
            var value = newline < 0 ? "" : record[(newline + 1)..];
            var dot = key.LastIndexOf('.');
            if (!key.StartsWith("submodule.", StringComparison.OrdinalIgnoreCase) || dot <= "submodule.".Length)
                continue;
            var name = key["submodule.".Length..dot];
            if (!values.TryGetValue(name, out var fields))
            {
                values[name] = fields = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
                order.Add(name);
            }
            fields[key[(dot + 1)..]] = value;
        }
        return order.Where(name => values[name].ContainsKey("path"))
            .Select(name => new SubmoduleDeclaration(name, values[name]["path"].Replace('\\', '/').Trim('/'),
                values[name].GetValueOrDefault("url"), values[name].GetValueOrDefault("branch")))
            .ToArray();
    }

    /// <summary>
    /// How many changes the submodule's checkout has (<see cref="SubmoduleStatusArguments"/>: modified, staged, deleted and
    /// untracked entries, an untracked folder counting once), up to <paramref name="limit"/>. Git collects the whole
    /// status before it prints any of it, so counting costs what the yes-or-no answer costs.
    /// </summary>
    public async Task<int> CountChangesInsideAsync(SubmoduleCheckout submodule, int limit, CancellationToken token = default)
    {
        var count = 0;
        await foreach (var record in _git.StreamAsync(submodule.Directory, SubmoduleStatusArguments,
                           '\0', 4096, token: token).ConfigureAwait(false))
        {
            if (record.Length > 0 && ++count >= limit)
                break;
        }
        return count;
    }

    /// <summary>
    /// Compares two commits of the submodule at <paramref name="directory"/>: their subjects, how many commits each has that
    /// the other lacks (<c>git rev-list --left-right --count</c>), up to <paramref name="limit"/> of each, and whether a
    /// remote-tracking branch has <paramref name="to"/>. A commit the submodule does not have is reported as missing.
    /// </summary>
    public async Task<SubmoduleCommits> CompareSubmoduleCommitsAsync(string directory, string from, string to, int limit,
        CancellationToken token = default)
    {
        EnsureObjectId(from);
        EnsureObjectId(to);
        if (string.Equals(from, to, StringComparison.OrdinalIgnoreCase))
        {
            // At the recorded commit: its subject is all there is to read.
            var same = await ReadCommitsAsync(directory, ["--no-walk", to], 1, token).ConfigureAwait(false);
            if (same is [var commit, ..])
                return new SubmoduleCommits(commit, commit, 0, 0, [], [], false, false, null);
            return new SubmoduleCommits(null, null, 0, 0, [], [], true, true, null);
        }
        var endpoints = ReadCommitsAsync(directory, ["--no-walk=unsorted", from, to], 2, token);
        var counts = _git.RunAsync(directory, ["rev-list", "--left-right", "--count", $"{from}...{to}", "--"], token);
        var found = await endpoints.ConfigureAwait(false);
        var counted = await counts.ConfigureAwait(false);
        if (found == null || counted.ExitCode != 0)
        {
            // One of them is not in the submodule's repository (not fetched there): say which.
            var check = await _git.RunAsync(directory, ["cat-file", "--batch-check=%(objectname) %(objecttype)"], token,
                standardInput: $"{from}\n{to}\n").ConfigureAwait(false);
            check.EnsureSuccess();
            var present = Lines(check.Output).Where(line => line.EndsWith(" commit", StringComparison.Ordinal))
                .Select(line => line[..line.IndexOf(' ')]).ToHashSet(StringComparer.OrdinalIgnoreCase);
            var existing = new[] { from, to }.Where(present.Contains).Distinct(StringComparer.OrdinalIgnoreCase).ToArray();
            var known = existing.Length == 0 ? [] : await ReadCommitsAsync(directory, ["--no-walk=unsorted", .. existing], 2, token)
                .ConfigureAwait(false) ?? [];
            return new SubmoduleCommits(Find(known, from), Find(known, to), 0, 0, [], [], !present.Contains(from), !present.Contains(to), null);
        }
        var parts = counted.Output.Trim().Split('\t', ' ');
        var behind = parts.Length == 2 ? int.Parse(parts[0], NumberStyles.Integer, CultureInfo.InvariantCulture) : 0;
        var ahead = parts.Length == 2 ? int.Parse(parts[1], NumberStyles.Integer, CultureInfo.InvariantCulture) : 0;
        var aheadRead = ahead > 0 ? ReadCommitsAsync(directory, [$"--max-count={limit}", to, "--not", from], limit, token) : null;
        var behindRead = behind > 0 ? ReadCommitsAsync(directory, [$"--max-count={limit}", from, "--not", to], limit, token) : null;
        // "rev-list -n 1 <to> --not --remotes" prints <to> when no remote-tracking branch contains it (asked only when
        // <to> has commits of its own: otherwise the recorded commit's history holds it).
        var remote = ahead > 0 ? _git.RunAsync(directory, ["rev-list", "--max-count=1", to, "--not", "--remotes", "--"], token) : null;
        var aheadCommits = aheadRead == null ? [] : await aheadRead.ConfigureAwait(false) ?? [];
        var behindCommits = behindRead == null ? [] : await behindRead.ConfigureAwait(false) ?? [];
        var onRemote = remote == null ? null : await remote.ConfigureAwait(false);
        return new SubmoduleCommits(Find(found, from), Find(found, to), ahead, behind, aheadCommits, behindCommits, false, false,
            onRemote is { ExitCode: 0 } ? onRemote.Output.Trim().Length == 0 : null);

        static Commit? Find(IReadOnlyList<Commit> commits, string id) =>
            commits.FirstOrDefault(commit => string.Equals(commit.Id, id, StringComparison.OrdinalIgnoreCase));
    }

    /// <summary>
    /// How far apart two commits of the submodule at <paramref name="directory"/> are: the commits only <paramref name="to"/>
    /// has (ahead) and those only <paramref name="from"/> has (behind), one <c>git rev-list --left-right --count</c>. Null
    /// when the submodule lacks one of them.
    /// </summary>
    public async Task<(int Ahead, int Behind)?> CountSubmoduleDistanceAsync(string directory, string from, string to,
        CancellationToken token = default)
    {
        EnsureObjectId(from);
        EnsureObjectId(to);
        var counted = await _git.RunAsync(directory, ["rev-list", "--left-right", "--count", $"{from}...{to}", "--"], token)
            .ConfigureAwait(false);
        if (counted.ExitCode != 0)
            return null;
        var parts = counted.Output.Trim().Split('	', ' ');
        return parts.Length == 2 &&
               int.TryParse(parts[0], NumberStyles.Integer, CultureInfo.InvariantCulture, out var behind) &&
               int.TryParse(parts[1], NumberStyles.Integer, CultureInfo.InvariantCulture, out var ahead)
            ? (ahead, behind) : null;
    }

    /// <summary>One <c>git log</c> in <paramref name="directory"/>; null when Git refuses (an unknown commit).</summary>
    private async Task<IReadOnlyList<Commit>?> ReadCommitsAsync(string directory, IReadOnlyList<string> range, int capacity,
        CancellationToken token)
    {
        var result = await _git.RunAsync(directory, ["log", "-z", "--no-notes", "--format=%H%x00%P%x00%an%x00%aI%x00%s",
            "--encoding=UTF-8", .. range, "--"], token).ConfigureAwait(false);
        if (result.ExitCode != 0)
            return null;
        var fields = result.Output.Split('\0');
        var commits = new List<Commit>(Math.Min(capacity, 16));
        for (var index = 0; index + 4 < fields.Length; index += 5)
            commits.Add(new Commit(fields[index].Trim('\n'), fields[index + 1].Split(' ', StringSplitOptions.RemoveEmptyEntries),
                fields[index + 2], fields[index + 3], fields[index + 4]));
        return commits;
    }

    /// <summary>
    /// The commits a detached submodule checkout would leave behind if it moved: those reachable from its HEAD and from no
    /// branch, tag or remote-tracking branch. 0 on a branch (the branch keeps them) and without a commit.
    /// </summary>
    public async Task<int> CountUnreferencedCommitsAsync(SubmoduleEntry submodule, CancellationToken token = default)
    {
        if (submodule is not { IsInitialized: true, Branch: null })
            return 0;
        var result = await _git.RunAsync(submodule.Directory, ["rev-list", "--count", "HEAD", "--not", "--branches", "--tags", "--remotes", "--"],
            token).ConfigureAwait(false);
        if (result.ExitCode != 0)
            return 0;
        return int.TryParse(result.Output.Trim(), NumberStyles.Integer, CultureInfo.InvariantCulture, out var count) ? count : 0;
    }

    /// <summary>
    /// The superproject whose index records <paramref name="worktree"/> as a submodule, from files only: the nearest
    /// folder above it with a <c>.git</c>, whose <c>.gitmodules</c> names the path and whose index has a gitlink there.
    /// Null for a checkout that is not a submodule (or whose superproject cannot be read here).
    /// </summary>
    public SuperprojectLink? FindSuperproject(string worktree)
    {
        try
        {
            var full = Path.TrimEndingDirectorySeparator(Path.GetFullPath(worktree));
            for (var parent = Path.GetDirectoryName(full); parent != null; parent = Path.GetDirectoryName(parent))
            {
                var dotGit = Path.Combine(parent, ".git");
                if (!Directory.Exists(dotGit) && !File.Exists(dotGit))
                    continue;
                var relative = Path.GetRelativePath(parent, full).Replace('\\', '/');
                var gitmodules = Path.Combine(parent, ".gitmodules");
                if (!File.Exists(gitmodules) || new FileInfo(gitmodules).Length > 1 << 20 ||
                    !File.ReadAllText(gitmodules).Contains(relative, StringComparison.Ordinal))
                    return null;
                if (SubmoduleGitDirectory(parent) is not { } gitDirectory ||
                    Gitlinks(Path.Combine(gitDirectory, "index")) is not { } links ||
                    !links.Any(link => string.Equals(link.Path, relative, StringComparison.Ordinal)))
                    return null;
                return new SuperprojectLink(parent, relative);
            }
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException or NotSupportedException) { }
        return null;
    }
}
