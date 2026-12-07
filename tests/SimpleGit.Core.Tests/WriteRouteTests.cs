using System.Diagnostics;

namespace SimpleGit.Core.Tests;

/// <summary>Local writes start Git for Windows' real binary; hooks must see exactly what the cmd\git.exe wrapper gives them.</summary>
public sealed class WriteRouteTests
{
    [Fact]
    public async Task Hooks_see_the_same_environment_as_through_the_wrapper()
    {
        if (!OperatingSystem.IsWindows() || !TestEnvironment.Git.EndsWith(Path.Combine("cmd", "git.exe"), StringComparison.OrdinalIgnoreCase))
            Assert.Skip("Git for Windows' cmd\\git.exe wrapper is not the selected Git here.");
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        var output = sandbox.Root.Replace('\\', '/');
        sandbox.Write(repo, ".git/hooks/pre-commit",
            $"#!/bin/sh\nenv | sort > \"{output}/env-$SIMPLE_GIT_DESKTOP_ROUTE.txt\"\nfor c in sh git gpg ssh ssh-keygen perl; do command -v $c >> \"{output}/env-$SIMPLE_GIT_DESKTOP_ROUTE.txt\"; done\n");

        // Through the wrapper, as R32 did.
        var info = new ProcessStartInfo(TestEnvironment.Git) { WorkingDirectory = repo, UseShellExecute = false, CreateNoWindow = true, RedirectStandardError = true };
        foreach (var arg in new[] { "--no-pager", "-c", "color.ui=false", "-c", "core.quotepath=false", "commit", "--allow-empty", "--message", "wrapper" })
            info.ArgumentList.Add(arg);
        info.Environment["SIMPLE_GIT_DESKTOP_ROUTE"] = "wrapper";
        info.Environment["LC_ALL"] = "C";
        info.Environment["GIT_TERMINAL_PROMPT"] = "0";
        info.Environment["GCM_INTERACTIVE"] = "0";
        using (var process = Process.Start(info)!)
        {
            await process.StandardError.ReadToEndAsync();
            await process.WaitForExitAsync();
            Assert.Equal(0, process.ExitCode);
        }

        // Through the library (the real binary).
        var core = new GitRepository(TestEnvironment.Git, new Dictionary<string, string> { ["SIMPLE_GIT_DESKTOP_ROUTE"] = "library" });
        var location = await core.OpenAsync(repo);
        sandbox.Write(repo, "a.txt", "a\n");
        await core.StageAsync(location, (await core.GetStatusAsync(location)).Changes.Single());
        await core.CommitAsync(location, "library");

        static string[] Read(string path) => File.ReadAllLines(path)
            .Where(line => !line.StartsWith("SIMPLE_GIT_DESKTOP_ROUTE=", StringComparison.Ordinal) && !line.StartsWith("GIT_AUTHOR_DATE=", StringComparison.Ordinal) &&
                           !line.StartsWith("_=", StringComparison.Ordinal) && !line.StartsWith("GIT_INDEX_FILE=", StringComparison.Ordinal))
            .ToArray();
        Assert.Equal(Read(Path.Combine(sandbox.Root, "env-wrapper.txt")), Read(Path.Combine(sandbox.Root, "env-library.txt")));
        Assert.True(GitProcess.UsesLocalClient(["commit", "-m", "x"], interactive: false));
        Assert.False(GitProcess.UsesLocalClient(["fetch"], interactive: true));
        Assert.False(GitProcess.UsesLocalClient(["-c", "credential.helper=", "credential-manager", "--version"], interactive: false));
        Assert.False(GitProcess.UsesLocalClient(["--version"], interactive: false));
    }
}
