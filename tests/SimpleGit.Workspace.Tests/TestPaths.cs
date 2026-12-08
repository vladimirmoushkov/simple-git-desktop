namespace SimpleGit.Workspace.Tests;

/// <summary>Example paths written the Windows way, made rooted paths of the system the tests run on.</summary>
internal static class TestPaths
{
    /// <summary><c>C:\dev\orchard</c> as it is on Windows; <c>/dev/orchard</c> elsewhere (no drive, slashes).</summary>
    public static string Rooted(string windowsPath) =>
        OperatingSystem.IsWindows() ? windowsPath : windowsPath[2..].Replace('\\', '/');
}
