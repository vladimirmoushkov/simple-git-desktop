using System.Text.RegularExpressions;

namespace SimpleGit.Core;

/// <summary>
/// An initialized submodule of a checkout: its path in the superproject (with '/'), its folder, its own Git directory, and
/// a stamp of the files a commit, a stage or a branch switch inside it changes (its index, HEAD and references). Edits to
/// its working files do not change the stamp.
/// </summary>
public sealed record SubmoduleCheckout(string Path, string Directory, string GitDirectory, string Stamp);

/// <summary>
/// Submodules without the cost of Git's recursive status: the workspace status leaves their content out
/// (<c>--ignore-submodules=dirty</c>), and "changed inside" is read per submodule afterwards, in the background.
/// </summary>
public sealed partial class GitRepository
{
    /// <summary>Mode of a gitlink (a submodule's commit) in the index: 0160000.</summary>
    private const uint GitlinkMode = 0xE000;

    /// <summary>
    /// The checkout's initialized submodules, from its index (gitlinks) and their <c>.git</c> files or folders, without a
    /// Git process. Empty for a bare repository or a checkout without submodules; null when the index cannot be read here
    /// (missing, a split index, an unknown format).
    /// </summary>
    public IReadOnlyList<SubmoduleCheckout>? ListSubmoduleCheckouts(RepositoryLocation checkout)
    {
        if (checkout.WorktreePath is not { } worktree)
            return [];
        // Submodules are declared in .gitmodules: without it the index is not read at all.
        if (!File.Exists(Path.Combine(worktree, ".gitmodules")))
            return [];
        if (Gitlinks(Path.Combine(checkout.GitDirectory, "index")) is not { } links)
            return null;
        var submodules = new List<SubmoduleCheckout>();
        foreach (var (path, _) in links)
        {
            var directory = Path.GetFullPath(Path.Combine(worktree, path));
            if (SubmoduleGitDirectory(directory) is { } gitDirectory)
                submodules.Add(new SubmoduleCheckout(path, directory, gitDirectory, SubmoduleStamp(gitDirectory)));
        }
        return submodules;
    }

    /// <summary>The last index's gitlinks (path and recorded commit), by index path, length and write time (no parsed index is kept).</summary>
    private readonly System.Collections.Concurrent.ConcurrentDictionary<string, (long Length, DateTime Time, (string Path, string Commit)[] Links)> _gitlinks =
        new(StringComparer.Ordinal);

    private (string Path, string Commit)[]? Gitlinks(string indexPath)
    {
        var info = new FileInfo(indexPath);
        if (!info.Exists)
            return null;
        if (_gitlinks.TryGetValue(indexPath, out var known) && known.Length == info.Length && known.Time == info.LastWriteTimeUtc)
            return known.Links;
        var index = GitIndexFile.Read(indexPath);
        if (index == null || index.Extensions.Contains("link"))
            return null;
        var links = index.Entries.Where(entry => entry.Mode == GitlinkMode && entry.Stage == 0 && !entry.SkipWorktree)
            .Select(entry => (entry.Path, entry.ObjectId)).ToArray();
        if (_gitlinks.Count >= 16)
            _gitlinks.Clear();
        _gitlinks[indexPath] = (index.Length, index.WriteTimeUtc, links);
        return links;
    }

    /// <summary>
    /// Whether the submodule's checkout has modified or untracked files: what Git's recursive status reports as "modified
    /// content" or "untracked content" (it runs <c>git status --porcelain=2</c> inside the submodule; any entry counts).
    /// Git stops as soon as the first entry arrives. Status and the index stay with Git.
    /// </summary>
    public async Task<bool> HasChangesInsideAsync(SubmoduleCheckout submodule, CancellationToken token = default)
    {
        await foreach (var record in _git.StreamAsync(submodule.Directory, SubmoduleStatusArguments,
                           '\0', 4096, token: token).ConfigureAwait(false))
        {
            if (record.Length > 0)
                return true;
        }
        return false;
    }

    /// <summary>
    /// The arguments of the status read inside one submodule (<see cref="HasChangesInsideAsync"/>); the speed-up's warm-up
    /// runs the same command in each initialized submodule, so the untracked cache it stores there is the one this read uses.
    /// </summary>
    internal static readonly string[] SubmoduleStatusArguments = ["status", "--porcelain=v2", "-z", "--no-renames"];

    /// <summary>The submodule's Git directory: its <c>.git</c> folder, or the one its <c>.git</c> file names; null when not initialized.</summary>
    internal static string? SubmoduleGitDirectory(string directory)
    {
        try
        {
            var dotGit = Path.Combine(directory, ".git");
            string candidate;
            if (Directory.Exists(dotGit))
                candidate = dotGit;
            else if (File.Exists(dotGit) && File.ReadAllText(dotGit).Trim() is var text &&
                     text.StartsWith("gitdir:", StringComparison.Ordinal))
                candidate = Path.GetFullPath(Path.Combine(directory, text["gitdir:".Length..].Trim()));
            else
                return null;
            return File.Exists(Path.Combine(candidate, "HEAD")) ? candidate : null;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException or NotSupportedException)
        {
            return null;
        }
    }

    /// <summary>Sizes and write times of the submodule's index, HEAD, HEAD's branch, packed references and exclude file.</summary>
    internal static string SubmoduleStamp(string gitDirectory)
    {
        var files = new List<string>
        {
            Path.Combine(gitDirectory, "index"), Path.Combine(gitDirectory, "HEAD"), Path.Combine(gitDirectory, "packed-refs"),
            Path.Combine(gitDirectory, "info", "exclude")
        };
        try
        {
            var head = File.ReadAllText(Path.Combine(gitDirectory, "HEAD")).Trim();
            if (head.StartsWith("ref: ", StringComparison.Ordinal))
                files.Add(Path.Combine(gitDirectory, head[5..].Trim()));
            files.Add(head);
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException or NotSupportedException)
        {
            files.Add("?");
        }
        return FileStamps.Combine(files);
    }

    /// <summary>
    /// The workspace status may leave the submodules' content out: no configuration file Git reads for this checkout (its
    /// repository and worktree configuration, the global and system files with their includes, <c>.gitmodules</c>) sets a
    /// submodule ignore rule (<c>submodule.&lt;name&gt;.ignore</c>, <c>diff.ignoreSubmodules</c>), and no environment variable
    /// adds configuration. With a rule, <c>--ignore-submodules=dirty</c> would override it, so Git's own answer is read.
    /// </summary>
    internal bool CanLeaveSubmoduleContent(RepositoryLocation checkout)
    {
        if (checkout.WorktreePath is not { } worktree)
            return true;
        if (!string.IsNullOrEmpty(_git.Variable("GIT_CONFIG_PARAMETERS")) || !string.IsNullOrEmpty(_git.Variable("GIT_CONFIG_COUNT")) ||
            !string.IsNullOrEmpty(_git.Variable("GIT_CONFIG")))
            return false;
        var files = new List<string>
        {
            Path.Combine(checkout.CommonDirectory, "config"), Path.Combine(checkout.GitDirectory, "config.worktree"),
            Path.Combine(worktree, ".gitmodules")
        };
        var locations = _git.Locations.Current;
        // Global: GIT_CONFIG_GLOBAL replaces the usual files.
        if (_git.Variable("GIT_CONFIG_GLOBAL") is { Length: > 0 } global)
            files.Add(global);
        else if (locations != null)
            files.AddRange(locations.ConfigGlobal);
        else
            return false; // Where Git reads its global configuration is not known yet.
        // System: none with GIT_CONFIG_NOSYSTEM; GIT_CONFIG_SYSTEM replaces the installation's file. Git for Windows also
        // reads %ProgramData%\Git\config.
        if (!IsTrue(_git.Variable("GIT_CONFIG_NOSYSTEM")))
        {
            if (_git.Variable("GIT_CONFIG_SYSTEM") is { Length: > 0 } system)
                files.Add(system);
            else if (locations?.ConfigSystem is { } installed)
                files.Add(installed);
            else
                return false;
            if (OperatingSystem.IsWindows() && Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData) is { Length: > 0 } programData)
                files.Add(Path.Combine(programData, "Git", "config"));
        }
        foreach (var file in files.Distinct(StringComparer.Ordinal).ToArray())
        {
            if (SetsSubmoduleIgnore(file))
                return false;
            foreach (var include in StampReader.Includes(file))
                if (SetsSubmoduleIgnore(include))
                    return false;
        }
        return true;
    }

    /// <summary>Git's boolean reading of an environment variable's value (set, and not 0, false, no or off).</summary>
    private static bool IsTrue(string? value) =>
        !string.IsNullOrEmpty(value) && value.Trim().ToLowerInvariant() is not ("0" or "false" or "no" or "off");

    /// <summary>A line "ignore = …" or "ignoreSubmodules = …" (any case, any section): a cautious, cheap text test.</summary>
    private static bool SetsSubmoduleIgnore(string file)
    {
        try
        {
            return File.Exists(file) && new FileInfo(file).Length <= 1 << 20 && IgnoreSetting().IsMatch(File.ReadAllText(file));
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException or NotSupportedException)
        {
            return true;
        }
    }

    [GeneratedRegex(@"^\s*ignore(submodules)?\s*(=|$)", RegexOptions.IgnoreCase | RegexOptions.Multiline | RegexOptions.CultureInvariant)]
    private static partial Regex IgnoreSetting();
}
