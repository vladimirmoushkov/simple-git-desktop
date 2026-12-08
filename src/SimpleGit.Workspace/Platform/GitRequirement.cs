namespace SimpleGit.Workspace.Platform;

/// <summary>
/// The app needs the user's Git. What it says when none was found, and where to get Git, per OS: the Welcome view's
/// notice and the error of any action that needs Git.
/// </summary>
public static class GitRequirement
{
    public const string MinimumVersion = "2.36";

    /// <summary>The git-scm.com download page for the OS.</summary>
    public static Uri DownloadPage(OsFamily os) => new(os switch
    {
        OsFamily.Windows => "https://git-scm.com/downloads/win",
        OsFamily.MacOS => "https://git-scm.com/downloads/mac",
        _ => "https://git-scm.com/downloads/linux"
    });

    /// <summary>"Git for Windows" on Windows, else "Git".</summary>
    public static string GitName(OsFamily os) => os == OsFamily.Windows ? "Git for Windows" : "Git";

    /// <summary>The error of an action that needs Git when none was found.</summary>
    public static string NotFound(OsFamily os) =>
        $"Git was not found. Simple Git Desktop needs {GitName(os)} {MinimumVersion} or later: install it from git-scm.com, then try again.";

    /// <summary>The Welcome view's notice when no Git was found.</summary>
    public static string Notice(OsFamily os) =>
        $"Simple Git Desktop works through Git, and no Git was found on this computer. Install {GitName(os)} {MinimumVersion} or later, then choose Check again.";
}
