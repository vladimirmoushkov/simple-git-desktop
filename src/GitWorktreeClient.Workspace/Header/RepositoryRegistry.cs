using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Settings;

namespace GitWorktreeClient.Workspace.Header;

/// <summary>
/// The repository registry in settings: removal (with everything saved for the repository), saved authentication per
/// remote, and the names the clone and worktree dialogs suggest. Pure functions over <see cref="AppSettings"/>; call
/// them inside <see cref="SettingsStore.Update"/>.
/// </summary>
public static class RepositoryRegistry
{
    /// <summary>
    /// Removes every registry entry of the repository and what is saved for it: the per-repository commit identity
    /// and the saved authentication of each remote (inconsistency 10: R32 left both behind). Returns the caption of
    /// the removed entry, or null when it was not registered.
    /// </summary>
    public static string? Remove(AppSettings settings, string commonDirectory)
    {
        var entry = settings.Recent.FirstOrDefault(item => PathKeys.Same(item.CommonDirectory, commonDirectory));
        settings.Recent.RemoveAll(item => PathKeys.Same(item.CommonDirectory, commonDirectory));
        foreach (var key in settings.AuthorByRepository.Keys.Where(key => PathKeys.Same(key, commonDirectory)).ToArray())
            settings.AuthorByRepository.Remove(key);
        settings.RemoteAuthentications.RemoveAll(item => PathKeys.Same(item.CommonDirectory, commonDirectory));
        return entry?.Caption;
    }

    /// <summary>The latest saved authentication per remote of the repository (R32 <c>TransportProfiles</c>).</summary>
    public static IReadOnlyDictionary<string, GitAuthentication> TransportProfiles(AppSettings settings, string commonDirectory) =>
        settings.RemoteAuthentications.Where(item => PathKeys.Same(item.CommonDirectory, commonDirectory))
            .GroupBy(item => item.Remote, StringComparer.Ordinal)
            .ToDictionary(group => group.Key, group => group.Last().Authentication, StringComparer.Ordinal);

    public static GitAuthentication? Authentication(AppSettings settings, string commonDirectory, string remote) =>
        settings.RemoteAuthentications.LastOrDefault(item => PathKeys.Same(item.CommonDirectory, commonDirectory) && item.Remote == remote)
            ?.Authentication;

    /// <summary>Saves (or with Git defaults, forgets) the authentication of one remote.</summary>
    public static void SetAuthentication(AppSettings settings, string commonDirectory, string remote, GitAuthentication? authentication)
    {
        settings.RemoteAuthentications.RemoveAll(item => PathKeys.Same(item.CommonDirectory, commonDirectory) && item.Remote == remote);
        if (authentication is { Kind: not GitAuthenticationKind.GitDefaults })
            settings.RemoteAuthentications.Add(new SavedRemoteAuthentication(commonDirectory, remote, authentication));
    }

    /// <summary>"orchard" for <c>https://host/team/orchard.git</c> or <c>git@host:team/orchard.git</c>; null when unclear.</summary>
    public static string? RepositoryNameFromUrl(string? url)
    {
        if (string.IsNullOrWhiteSpace(url))
            return null;
        var text = url.Trim().TrimEnd('/', '\\');
        var cut = text.LastIndexOfAny(['/', '\\', ':']);
        var name = cut >= 0 ? text[(cut + 1)..] : text;
        if (name.EndsWith(".git", StringComparison.OrdinalIgnoreCase))
            name = name[..^4];
        name = new string(name.Where(character => !Path.GetInvalidFileNameChars().Contains(character)).ToArray()).Trim('.', ' ');
        return name.Length > 0 ? name : null;
    }

    /// <summary>A worktree folder next to the main checkout: <c>&lt;parent&gt;\&lt;repository&gt;-&lt;branch slug&gt;</c>.</summary>
    public static string SuggestWorktreeFolder(string mainPath, string repositoryName, string branch)
    {
        var parent = Path.GetDirectoryName(Path.TrimEndingDirectorySeparator(mainPath)) ?? mainPath;
        var slug = Slug(branch);
        return Path.Combine(parent, slug.Length > 0 ? $"{repositoryName}-{slug}" : repositoryName);
    }

    /// <summary>The last path segment of a branch name, safe as a folder name ("feature/redirect-cleanup" → "redirect-cleanup").</summary>
    public static string Slug(string branch)
    {
        var last = branch.Trim().Split('/', StringSplitOptions.RemoveEmptyEntries).LastOrDefault() ?? "";
        var invalid = Path.GetInvalidFileNameChars();
        return new string(last.Select(character => invalid.Contains(character) || char.IsWhiteSpace(character) ? '-' : character).ToArray())
            .Trim('-', '.');
    }

    /// <summary>
    /// A quick check of a new branch name against Git's ref rules (<c>git check-ref-format --branch</c>); Git has the
    /// last word, this only catches typing mistakes before a write starts. Null when the name looks valid.
    /// </summary>
    public static string? BranchNameProblem(string? name)
    {
        if (string.IsNullOrWhiteSpace(name))
            return "Enter a branch name.";
        if (name != name.Trim())
            return "A branch name cannot start or end with a space.";
        if (name.StartsWith('-'))
            return "A branch name cannot start with “-”.";
        if (name == "HEAD" || name == "@")
            return $"“{name}” is reserved by Git.";
        if (name.Any(character => char.IsControl(character) || character is ' ' or '~' or '^' or ':' or '?' or '*' or '[' or '\\'))
            return "A branch name cannot contain spaces or any of ~ ^ : ? * [ \\.";
        if (name.Contains("..", StringComparison.Ordinal) || name.Contains("@{", StringComparison.Ordinal) ||
            name.Contains("//", StringComparison.Ordinal))
            return "A branch name cannot contain “..”, “@{” or “//”.";
        if (name.EndsWith('/') || name.StartsWith('/') || name.EndsWith('.') || name.EndsWith(".lock", StringComparison.Ordinal) ||
            name.Split('/').Any(part => part.StartsWith('.')))
            return "A branch name cannot start or end with “/”, end with “.” or “.lock”, or have a part starting with “.”.";
        return null;
    }
}

/// <summary>R32's worktree action rules (<c>MainWindow.Worktrees.cs:12-27, 114-145</c>), applied per row.</summary>
public static class WorktreeRules
{
    /// <summary>Lock, move and delete apply to linked worktrees: not the main checkout, not bare, not missing.</summary>
    public static bool IsLinked(Worktree tree) => !tree.IsMain && !tree.IsBare && !tree.IsPrunable;

    /// <summary>Move and Lock: a linked, unlocked worktree.</summary>
    public static bool CanMove(Worktree tree) => IsLinked(tree) && !tree.IsLocked;

    public static bool CanLock(Worktree tree) => IsLinked(tree) && !tree.IsLocked;

    public static bool CanUnlock(Worktree tree) => IsLinked(tree) && tree.IsLocked;

    /// <summary>Delete: a linked, unlocked, present worktree (Git also refuses one with changes).</summary>
    public static bool CanDelete(Worktree tree) => !tree.IsMain && !tree.IsBare && !tree.IsLocked && !tree.IsPrunable;

    /// <summary>
    /// Where Git runs, and what opens afterwards, when the open worktree itself is deleted: the main checkout if it
    /// is present, else any other present worktree. Null means "open a different checkout first".
    /// </summary>
    public static Worktree? DeleteFallback(IReadOnlyList<Worktree> trees, Worktree deleted) =>
        trees.FirstOrDefault(item => item.IsMain && !item.IsPrunable && !PathKeys.Same(item.Path, deleted.Path))
        ?? trees.FirstOrDefault(item => !item.IsPrunable && !PathKeys.Same(item.Path, deleted.Path));

    /// <summary>
    /// R32's move target: an existing folder means "put it inside, under the worktree's name"; the final path must
    /// not exist. Touches the disk: call it off the UI thread. Returns the destination or throws <see cref="IOException"/>.
    /// </summary>
    public static string MoveDestination(Worktree tree, string input)
    {
        if (string.IsNullOrWhiteSpace(input))
            throw new IOException("Choose a folder.");
        var destination = Path.GetFullPath(input.Trim());
        if (Directory.Exists(destination))
            destination = Path.Combine(destination, tree.Name);
        if (PathKeys.Same(destination, tree.Path))
            throw new IOException("The worktree is already in this folder.");
        if (Path.Exists(destination))
            throw new IOException("An item already exists at the destination path.");
        return destination;
    }

    /// <summary>A new checkout folder must not exist yet, or be an empty folder. Touches the disk.</summary>
    public static string? NewFolderProblem(string path)
    {
        try
        {
            var full = Path.GetFullPath(path.Trim());
            if (File.Exists(full))
                return "A file already exists at this path.";
            if (Directory.Exists(full) && Directory.EnumerateFileSystemEntries(full).Any())
                return "The folder already exists and is not empty.";
            return null;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException or NotSupportedException)
        {
            return ex.Message;
        }
    }
}
