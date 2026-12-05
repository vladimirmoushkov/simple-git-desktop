namespace GitWorktreeClient.Core;

/// <summary>
/// Finds the Git and common directories of a checkout root without starting Git, for the plain layouts
/// Git itself creates: a <c>.git</c> directory, or a <c>.git</c> file ("gitdir: …") of a linked worktree
/// with a <c>commondir</c> file. Anything else returns null and callers use Git's command line.
/// </summary>
internal static class RepositoryLayout
{
    public static RepositoryLocation? Locate(string checkout)
    {
        try
        {
            var root = Path.TrimEndingDirectorySeparator(Path.GetFullPath(checkout));
            var dotGit = Path.Combine(root, ".git");
            string gitDirectory;
            if (Directory.Exists(dotGit))
                gitDirectory = dotGit;
            else if (File.Exists(dotGit))
            {
                var text = File.ReadAllText(dotGit).TrimEnd('\r', '\n');
                if (!text.StartsWith("gitdir: ", StringComparison.Ordinal) || text.Contains('\n'))
                    return null;
                gitDirectory = Path.GetFullPath(Path.Combine(root, text[8..]));
            }
            else
                return null;

            if (!File.Exists(Path.Combine(gitDirectory, "HEAD")))
                return null;
            var common = gitDirectory;
            var commonFile = Path.Combine(gitDirectory, "commondir");
            if (File.Exists(commonFile))
            {
                var text = File.ReadAllText(commonFile).TrimEnd('\r', '\n');
                if (text.Length == 0 || text.Contains('\n'))
                    return null;
                common = Path.GetFullPath(Path.Combine(gitDirectory, text));
            }
            return Directory.Exists(Path.Combine(common, "objects"))
                ? new RepositoryLocation(Path.TrimEndingDirectorySeparator(common), Path.TrimEndingDirectorySeparator(gitDirectory), root, false)
                : null;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException or NotSupportedException)
        {
            return null;
        }
    }
}
