namespace SimpleGit.Workspace.Tests;

/// <summary>
/// The one private global Git configuration of this test process. <c>GIT_CONFIG_GLOBAL</c> is process-wide and Core's
/// Git processes inherit it, so every harness (header sandbox, Changes' TestGit) must use the same file: two files
/// set by different harnesses replaced each other and broke whichever tests ran later (for example the header's
/// <c>ext::</c> transport was refused with Changes' configuration). Never the user's configuration.
/// </summary>
internal static class TestGitConfig
{
    private static readonly Lazy<string> File = new(() =>
    {
        var file = Path.Combine(Path.GetTempPath(), $"simplegit-workspace-tests-gitconfig-{Environment.ProcessId}");
        System.IO.File.WriteAllText(file,
            "[user]\n\tname = Test Author\n\temail = test@example.invalid\n[init]\n\tdefaultBranch = main\n" +
            "[advice]\n\tdetachedHead = false\n[gc]\n\tauto = 0\n[maintenance]\n\tauto = false\n" +
            "[protocol \"file\"]\n\tallow = always\n[protocol \"ext\"]\n\tallow = always\n[credential]\n\thelper =\n" +
            "[core]\n\tautocrlf = false\n");
        Environment.SetEnvironmentVariable("GIT_CONFIG_GLOBAL", file);
        Environment.SetEnvironmentVariable("GIT_CONFIG_NOSYSTEM", "1");
        Environment.SetEnvironmentVariable("GIT_TERMINAL_PROMPT", "0");
        Environment.SetEnvironmentVariable("GCM_INTERACTIVE", "never");
        AppDomain.CurrentDomain.ProcessExit += (_, _) =>
        {
            try { System.IO.File.Delete(file); }
            catch (IOException) { }
        };
        return file;
    });

    /// <summary>Writes the file once and points this process (and every Git it starts) at it. Returns its path.</summary>
    public static string Ensure() => File.Value;

    /// <summary>
    /// Set before any test runs: set lazily by the first harness, the variables changed while tests in other classes
    /// were already starting Git processes in parallel.
    /// </summary>
    [System.Runtime.CompilerServices.ModuleInitializer]
    internal static void Initialize() => Ensure();
}
