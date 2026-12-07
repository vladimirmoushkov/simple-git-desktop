namespace SimpleGit.Desktop.Shots;

/// <summary>
/// Before a self-check fixture writes with Git after the app wrote: the app runs no operation, and Git's index lock of
/// the checkout is gone. On a loaded machine an app write (an undo, a stash apply) can still be finishing when the
/// check moves on, and the fixture's Git then fails with "index.lock: File exists".
/// </summary>
internal static class AppIdle
{
    /// <summary>Generous: a write under heavy load can take tens of seconds.</summary>
    public const int TimeoutMs = 120_000;

    /// <summary>Waits until <paramref name="window"/>'s app is idle and <paramref name="checkout"/> has no index lock.</summary>
    public static void Wait(MainWindow window, string checkout)
    {
        var lockFile = Path.Combine(GitDirectory(checkout), "index.lock");
        HeaderShots.Pump(() => !window.Shell.Operations.IsBusy && !File.Exists(lockFile), TimeoutMs);
    }

    /// <summary>The checkout's Git directory: <c>.git</c>, or for a linked worktree the one its <c>.git</c> file names.</summary>
    private static string GitDirectory(string checkout)
    {
        var dotGit = Path.Combine(checkout, ".git");
        if (File.Exists(dotGit) && File.ReadAllText(dotGit).Trim() is var text && text.StartsWith("gitdir:", StringComparison.Ordinal))
            return Path.GetFullPath(Path.Combine(checkout, text["gitdir:".Length..].Trim()));
        return dotGit;
    }
}
