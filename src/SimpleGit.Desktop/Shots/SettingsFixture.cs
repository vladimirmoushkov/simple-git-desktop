using System.Diagnostics;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Headless;
using Avalonia.Threading;
using SimpleGit.Core;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Settings;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// A disposable repository and throwaway settings for the settings feature's renders and checks. Git runs with an
/// empty global configuration and no system configuration (set for this process), so the user's identity, remotes
/// and credentials never appear and nothing of theirs is read or changed. Remotes:
/// <list type="bullet">
/// <item><c>origin</c> https://github.com/example/orchard.git (Git defaults)</item>
/// <item><c>mirror</c> ssh://git@git.example.invalid/example/orchard.git with OpenSSH agent mode and a fake client that
/// waits 30 s (a sign-in that never completes)</item>
/// <item><c>backup</c> a local bare repository (a connection check that succeeds)</item>
/// <item><c>staging</c> https://git.example.invalid/… (a host that does not exist: a check that fails)</item>
/// </list>
/// </summary>
internal sealed class SettingsFixture : IDisposable
{
    public static readonly GitIdentity Work = new("Alex Morgan", "alex.morgan@example.com");
    public static readonly GitIdentity Home = new("Alex Morgan", "alex@home.example");
    public static readonly GitIdentity Legacy = new("Sam Lee", "sam.lee@example.com");

    private SettingsFixture(string root, string git)
    {
        Root = root;
        Git = git;
    }

    public string Root { get; }
    public string Git { get; }
    public string Repository => Path.Combine(Root, "orchard");
    public string Bare => Path.Combine(Root, "orchard-backup.git");
    public string SlowSsh => Path.Combine(Root, "bin", OperatingSystem.IsWindows() ? "ssh.exe" : "ssh");
    public string Key => Path.Combine(Root, "keys", "id_ed25519");
    public string CommonDirectory => Path.Combine(Repository, ".git");

    public static SettingsFixture Create()
    {
        var root = Directory.CreateDirectory(Path.Combine(Path.GetTempPath(), $"simplegit-settings-{Environment.ProcessId}")).FullName;
        var global = Path.Combine(root, "global.gitconfig");
        File.WriteAllText(global, "");
        Environment.SetEnvironmentVariable("GIT_CONFIG_GLOBAL", global);
        Environment.SetEnvironmentVariable("GIT_CONFIG_NOSYSTEM", "1");
        var git = ToolDiscovery.Current.GitCandidates().FirstOrDefault()
                  ?? throw new InvalidOperationException("Git was not found.");
        var fixture = new SettingsFixture(root, git);
        fixture.Build();
        return fixture;
    }

    private void Build()
    {
        Directory.CreateDirectory(Repository);
        Run(Repository, "init", "--initial-branch=main");
        Run(Repository, "-c", "user.name=Shots", "-c", "user.email=shots@example.invalid", "commit", "--allow-empty", "-m", "Initial commit");
        Run(Repository, "remote", "add", "origin", "https://github.com/example/orchard.git");
        Run(Repository, "remote", "add", "mirror", "ssh://git@git.example.invalid/example/orchard.git");
        Run(Root, "init", "--bare", Bare);
        Run(Repository, "remote", "add", "backup", Bare);
        Run(Repository, "remote", "add", "staging", "https://git.example.invalid/example/orchard.git");
        Directory.CreateDirectory(Path.GetDirectoryName(SlowSsh)!);
        File.WriteAllText(SlowSsh, "#!/bin/sh\nsleep 30\nexit 255\n");
        if (!OperatingSystem.IsWindows())
            File.SetUnixFileMode(SlowSsh, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
        Directory.CreateDirectory(Path.GetDirectoryName(Key)!);
        File.WriteAllText(Key, "placeholder, not a key");
    }

    /// <summary>Throwaway settings: the repository registered, two profiles, a default, a legacy identity, the mirror's mode.</summary>
    public SettingsStore NewSettings(ThemePreference theme)
    {
        var store = new SettingsStore(new SettingsLocation(Path.Combine(Root, "settings", $"{Guid.NewGuid():N}.json")));
        store.Load();
        store.Update(settings =>
        {
            settings.Theme = theme;
            settings.SpeedUpGitOffered = true;
            settings.GitPath = Git;
            settings.Recent.Add(new RecentRepository(CommonDirectory, Repository, Repository, "orchard"));
            settings.AuthorProfiles.AddRange([Work, Home]);
            CommitIdentities.SetDefault(settings, Work);
            settings.AuthorByRepository[PathKeys.Normalize(Path.Combine(Root, "other", ".git"))] = Legacy;
            RemoteAuthenticationStore.Set(settings, CommonDirectory, "mirror",
                new GitAuthentication(GitAuthenticationKind.OpenSshAgent, SlowSsh));
        });
        return store;
    }

    public string Run(string directory, params string[] args)
    {
        var info = new ProcessStartInfo(Git) { WorkingDirectory = directory, RedirectStandardOutput = true, RedirectStandardError = true, UseShellExecute = false, CreateNoWindow = true };
        foreach (var argument in args)
            info.ArgumentList.Add(argument);
        using var process = Process.Start(info)!;
        var output = process.StandardOutput.ReadToEnd();
        process.StandardError.ReadToEnd();
        process.WaitForExit();
        if (process.ExitCode != 0)
            throw new InvalidOperationException($"git {string.Join(' ', args)} failed with {process.ExitCode}.");
        return output;
    }

    public void Dispose()
    {
        // A speed-up step may have started the repository's file monitor daemon: never leave one running.
        SpeedUpCheck.StopDaemons(Git, Repository);
        for (var attempt = 0; attempt < 5; attempt++)
        {
            try
            {
                foreach (var file in Directory.EnumerateFiles(Root, "*", SearchOption.AllDirectories))
                    File.SetAttributes(file, FileAttributes.Normal);
                Directory.Delete(Root, recursive: true);
                return;
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
            {
                Thread.Sleep(200);
            }
        }
    }

    // ------------------------------------------------------------------ headless helpers

    public static void Setup() => AppBuilder.Configure<App>()
        .UseSkia()
        .UseHarfBuzz()
        .UseHeadless(new AvaloniaHeadlessPlatformOptions { UseHeadlessDrawing = false })
        .WithInterFont()
        .SetupWithoutStarting();

    public static void Pump(Func<bool> done, int timeoutMs)
    {
        var clock = Stopwatch.StartNew();
        while (clock.ElapsedMilliseconds < timeoutMs)
        {
            Dispatcher.UIThread.RunJobs();
            AvaloniaHeadlessPlatform.ForceRenderTimerTick();
            Dispatcher.UIThread.RunJobs();
            if (done())
                return;
            Thread.Sleep(5);
        }
    }

    public static MainWindow OpenWindow(SettingsStore settings, ThemePreference theme, int width, int height, string? repository)
    {
        var window = new MainWindow(settings, Task.CompletedTask, null, theme) { Width = width, Height = height };
        window.Show();
        window.Shell.Start(repository);
        if (repository != null)
            Pump(() => window.Controller.Session != null || window.Shell.Operations.Error != null, 30_000);
        Pump(() => false, 200);
        return window;
    }

    public static void Close(Window window)
    {
        window.SetRenderScaling(1);
        window.Close();
        Pump(() => false, 20);
    }
}
