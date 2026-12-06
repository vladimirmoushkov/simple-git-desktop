using System.Diagnostics;
using GitWorktreeClient.Core;

namespace GitWorktreeClient.Desktop.Shots;

/// <summary>
/// A disposable repository under %TEMP% stopped in a merge with one file per common unmerged state: UU
/// <c>src/both.txt</c>, AA <c>added.txt</c>, UD <c>deleted-there.txt</c> (deleted on the other side, still here) and DU
/// <c>deleted-here.txt</c>. Private global Git configuration; removed on dispose.
/// </summary>
internal sealed class ConflictFixture : IDisposable
{
    private readonly string _git;
    private readonly string _globalConfig;

    private ConflictFixture(string root, string git)
    {
        Root = root;
        _git = git;
        _globalConfig = root + ".gitconfig";
        File.WriteAllText(_globalConfig, "[user]\n\tname = Alex Morgan\n\temail = alex@example.invalid\n[core]\n\tautocrlf = false\n" +
                                          "[init]\n\tdefaultBranch = main\n[commit]\n\tgpgsign = false\n");
    }

    public string Root { get; }

    public static ConflictFixture Create()
    {
        var git = GitRepository.FindGit() ?? throw new InvalidOperationException("Git is required.");
        var root = Path.Combine(Path.GetTempPath(), $"gwc-conflict-fixture-{Environment.ProcessId}-{Guid.NewGuid():N}"[..48]);
        Directory.CreateDirectory(root);
        var fixture = new ConflictFixture(root, git);
        fixture.Build();
        return fixture;
    }

    private void Build()
    {
        Git(true, "init", "--quiet");
        Write("src/both.txt", "namespace Orchard;\n\npublic static class Watering\n{\n    public const int Minutes = 10;\n}\n");
        Write("deleted-there.txt", "Keep the old schedule.\n");
        Write("deleted-here.txt", "Retired notes.\n");
        Git(true, "add", "-A");
        Git(true, "commit", "--quiet", "-m", "Base");
        Git(true, "checkout", "--quiet", "-b", "theirs");
        Write("src/both.txt", "namespace Orchard;\n\npublic static class Watering\n{\n    public const int Minutes = 15;\n}\n");
        File.Delete(Path.Combine(Root, "deleted-there.txt"));
        Write("deleted-here.txt", "Retired notes, updated on the other branch.\n");
        Write("added.txt", "Added on the other branch.\n");
        Git(true, "add", "-A");
        Git(true, "commit", "--quiet", "-m", "Theirs");
        Git(true, "checkout", "--quiet", "main");
        Write("src/both.txt", "namespace Orchard;\n\npublic static class Watering\n{\n    public const int Minutes = 12;\n}\n");
        Write("deleted-there.txt", "Keep the old schedule, changed here.\n");
        File.Delete(Path.Combine(Root, "deleted-here.txt"));
        Write("added.txt", "Added on this branch.\n");
        Git(true, "add", "-A");
        Git(true, "commit", "--quiet", "-m", "Ours");
        Git(false, "merge", "--quiet", "theirs");
    }

    private void Write(string path, string text)
    {
        var full = Path.Combine(Root, path.Replace('/', Path.DirectorySeparatorChar));
        Directory.CreateDirectory(Path.GetDirectoryName(full)!);
        File.WriteAllText(full, text);
    }

    private void Git(bool mustSucceed, params string[] args)
    {
        var info = new ProcessStartInfo(_git)
        {
            WorkingDirectory = Root, UseShellExecute = false, RedirectStandardOutput = true, RedirectStandardError = true,
            CreateNoWindow = true
        };
        foreach (var arg in args)
            info.ArgumentList.Add(arg);
        info.Environment["GIT_CONFIG_GLOBAL"] = _globalConfig;
        info.Environment["GIT_CONFIG_NOSYSTEM"] = "1";
        using var process = Process.Start(info)!;
        var output = process.StandardOutput.ReadToEndAsync();
        var error = process.StandardError.ReadToEnd();
        process.WaitForExit();
        _ = output.Result;
        if (mustSucceed && process.ExitCode != 0)
            throw new InvalidOperationException($"git {string.Join(' ', args)} failed: {error}");
    }

    public void Dispose()
    {
        try
        {
            foreach (var file in Directory.EnumerateFiles(Root, "*", SearchOption.AllDirectories))
                File.SetAttributes(file, FileAttributes.Normal);
            Directory.Delete(Root, recursive: true);
            File.Delete(_globalConfig);
        }
        catch (IOException) { }
        catch (UnauthorizedAccessException) { }
    }
}
