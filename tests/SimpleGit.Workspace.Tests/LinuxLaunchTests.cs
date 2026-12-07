using System.Diagnostics;
using SimpleGit.Workspace.Platform;

namespace SimpleGit.Workspace.Tests;

/// <summary>
/// Linux only (run in a container): discovery and launch plans against this machine's real probe, with fake
/// <c>xdg-open</c>, <c>dbus-send</c>, terminals, <c>ssh</c> and <c>git-credential-manager</c> first on PATH that record how
/// they were started. The plans are run the way the desktop launcher runs them (arguments one by one).
/// </summary>
public sealed class LinuxLaunchTests : IDisposable
{
    private readonly string _root = Directory.CreateDirectory(
        Path.Combine(Path.GetTempPath(), "simplegit-linux-launch", Guid.NewGuid().ToString("N"))).FullName;
    private readonly string _bin;
    private readonly string _log;
    private readonly FakesFirst _probe;

    public LinuxLaunchTests()
    {
        _bin = Directory.CreateDirectory(Path.Combine(_root, "bin")).FullName;
        _log = Path.Combine(_root, "log");
        _probe = new FakesFirst($"{_bin}:/usr/bin:/bin");
    }

    public void Dispose()
    {
        try { Directory.Delete(_root, recursive: true); }
        catch (IOException) { }
    }

    /// <summary>
    /// This machine's real probe, but with its own PATH (the fakes first) and <c>$TERMINAL</c>: the planner and discovery
    /// read the environment through the probe, so nothing is set on the test process while other tests run.
    /// </summary>
    private sealed class FakesFirst(string path) : ISystemProbe
    {
        private readonly ISystemProbe _machine = SystemProbe.Instance;

        public string? Terminal { get; set; }
        public OsFamily Os => _machine.Os;
        public bool FileExists(string file) => _machine.FileExists(file);
        public bool DirectoryExists(string directory) => _machine.DirectoryExists(directory);
        public IEnumerable<string> Directories(string directory, string pattern) => _machine.Directories(directory, pattern);
        public string? Environment(string name) => name switch
        {
            "PATH" => path,
            "TERMINAL" => Terminal,
            _ => _machine.Environment(name)
        };
        public string Folder(KnownFolder folder) => _machine.Folder(folder);
        public IReadOnlyList<string> NamedPipes() => _machine.NamedPipes();
        public string RealPath(string file) => _machine.RealPath(file);
    }

    private void Fake(string name, int exit = 0)
    {
        var path = Path.Combine(_bin, name);
        File.WriteAllText(path, $"#!/bin/sh\nprintf '%s|%s|%s\\n' \"$(basename \"$0\")\" \"$PWD\" \"$*\" >> '{_log}'\nexit {exit}\n");
        if (!OperatingSystem.IsWindows())
            File.SetUnixFileMode(path, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
    }

    /// <summary>Runs a plan like the desktop launcher: the first step that starts (or, for checks, exits 0) wins.</summary>
    private static string? Execute(LaunchPlan plan)
    {
        foreach (var step in plan.Steps)
        {
            var info = new ProcessStartInfo(step.FileName) { UseShellExecute = false, WorkingDirectory = step.WorkingDirectory ?? "" };
            foreach (var argument in step.Arguments)
                info.ArgumentList.Add(argument);
            using var process = Process.Start(info)!;
            process.WaitForExit(5_000);
            if (step.Mode != LaunchMode.StartAndCheck || process.ExitCode == 0)
                return step.FileName;
        }
        return null;
    }

    private string[] Log() => File.Exists(_log) ? File.ReadAllLines(_log) : [];

    [Fact]
    public void Launchers_run_xdg_open_dbus_and_terminals_from_path()
    {
        if (!OperatingSystem.IsLinux())
            return;
        Fake("xdg-open");
        Fake("dbus-send", exit: 1);           // no file manager service: reveal falls back to opening the folder
        Fake("konsole");
        var folder = Directory.CreateDirectory(Path.Combine(_root, "my repo")).FullName;
        var file = Path.Combine(folder, "a b.txt");
        File.WriteAllText(file, "x");
        var planner = new LaunchPlanner(_probe);

        Execute(planner.OpenFolder(folder));
        Execute(planner.RevealFile(file));
        Execute(planner.OpenTerminal(folder));
        _probe.Terminal = "xdg-open";
        Execute(planner.OpenTerminal(folder));
        Execute(planner.OpenInEditor(null, file));

        var log = Log();
        Assert.Equal($"xdg-open|{Directory.GetCurrentDirectory()}|{folder}", log[0]);
        Assert.StartsWith("dbus-send|", log[1]);
        Assert.Contains($"array:string:file://{folder.Replace(" ", "%20")}/a%20b.txt", log[1]);
        Assert.EndsWith($"|{folder}", log[2]);                                   // reveal fell back to xdg-open on the folder
        Assert.Equal($"konsole|{folder}|--workdir {folder}", log[3]);
        Assert.Equal($"xdg-open|{folder}|", log[4]);                             // $TERMINAL wins, working directory only
        Assert.EndsWith($"|{file}", log[5]);
    }

    [Fact]
    public void Discovery_finds_fake_git_ssh_and_gcm_on_path()
    {
        if (!OperatingSystem.IsLinux())
            return;
        Fake("git");
        Fake("ssh");
        Fake("git-credential-manager");
        var discovery = new ToolDiscovery(_probe);
        Assert.Equal(Path.Combine(_bin, "git"), discovery.GitCandidates()[0]);
        Assert.Contains(Path.Combine(_bin, "ssh"), discovery.SshClients(SshClientKind.OpenSsh, null));
        Assert.Empty(discovery.SshClients(SshClientKind.Plink, null));
        Assert.Equal(Path.Combine(_bin, "git-credential-manager"), discovery.CredentialManager(null).Path);
    }
}
