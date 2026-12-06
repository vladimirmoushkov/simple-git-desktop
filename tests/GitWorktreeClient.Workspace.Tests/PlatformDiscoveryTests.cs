using GitWorktreeClient.Workspace.Platform;

namespace GitWorktreeClient.Workspace.Tests;

/// <summary>A machine of any OS made of a file list, folders, environment variables and named pipes.</summary>
internal sealed class FakeProbe : ISystemProbe
{
    private readonly HashSet<string> _files;
    private readonly HashSet<string> _directories;

    public FakeProbe(OsFamily os, IEnumerable<string>? files = null, IEnumerable<string>? directories = null,
        Dictionary<string, string>? environment = null, Dictionary<KnownFolder, string>? folders = null, IEnumerable<string>? pipes = null)
    {
        Os = os;
        _files = new HashSet<string>(files ?? [], OsPaths.Comparer(os));
        _directories = new HashSet<string>(directories ?? [], OsPaths.Comparer(os));
        Variables = environment ?? [];
        Folders = folders ?? (os == OsFamily.Windows
            ? new Dictionary<KnownFolder, string>
            {
                [KnownFolder.Home] = @"C:\Users\alex",
                [KnownFolder.LocalAppData] = @"C:\Users\alex\AppData\Local",
                [KnownFolder.ProgramFiles] = @"C:\Program Files",
                [KnownFolder.ProgramFilesX86] = @"C:\Program Files (x86)",
                [KnownFolder.System] = @"C:\Windows\System32",
                [KnownFolder.Windows] = @"C:\Windows"
            }
            : new Dictionary<KnownFolder, string> { [KnownFolder.Home] = os == OsFamily.MacOS ? "/Users/alex" : "/home/alex" });
        Pipes = [.. pipes ?? []];
        // Every file's folders exist.
        foreach (var file in _files.ToArray())
            for (var parent = OsPaths.Parent(os, file); parent != null; parent = OsPaths.Parent(os, parent))
                _directories.Add(parent);
    }

    public OsFamily Os { get; }
    public Dictionary<string, string> Variables { get; }
    public Dictionary<KnownFolder, string> Folders { get; }
    public List<string> Pipes { get; }

    public void AddFile(string path)
    {
        _files.Add(path);
        for (var parent = OsPaths.Parent(Os, path); parent != null; parent = OsPaths.Parent(Os, parent))
            _directories.Add(parent);
    }

    public bool FileExists(string path) => _files.Contains(path);
    public bool DirectoryExists(string path) => _directories.Contains(path);

    public IEnumerable<string> Directories(string path, string pattern)
    {
        var prefix = pattern.TrimEnd('*');
        return _directories.Where(directory => OsPaths.Comparer(Os).Equals(OsPaths.Parent(Os, directory), path) &&
                                               OsPaths.FileName(Os, directory).StartsWith(prefix, StringComparison.OrdinalIgnoreCase))
            .OrderBy(directory => directory, StringComparer.Ordinal);
    }

    public string? Environment(string name) => Variables.GetValueOrDefault(name);
    public string Folder(KnownFolder folder) => Folders.GetValueOrDefault(folder, "");
    public IReadOnlyList<string> NamedPipes() => Pipes;

    /// <summary>Folder links ("/bin" → "/usr/bin"): a path under a link resolves to the same path under its target.</summary>
    public Dictionary<string, string> Links { get; } = [];

    public string RealPath(string path)
    {
        foreach (var (link, target) in Links)
            if (path.StartsWith(link + "/", StringComparison.Ordinal))
                return target + path[link.Length..];
        return path;
    }
}

public sealed class ToolDiscoveryTests
{
    // ------------------------------------------------------------------ Git

    [Fact]
    public void Windows_git_comes_from_path_then_git_for_windows_locations()
    {
        var probe = new FakeProbe(OsFamily.Windows,
            [@"C:\Program Files\Git\cmd\git.exe", @"C:\Users\alex\AppData\Local\Programs\Git\cmd\git.exe", @"D:\tools\git.exe",
             @"C:\Users\alex\scoop\apps\git\current\cmd\git.exe"],
            environment: new() { ["PATH"] = @"D:\tools;relative\bin;C:\Program Files\Git\cmd" });
        Assert.Equal(
        [
            @"D:\tools\git.exe", @"C:\Program Files\Git\cmd\git.exe", @"C:\Users\alex\AppData\Local\Programs\Git\cmd\git.exe",
            @"C:\Users\alex\scoop\apps\git\current\cmd\git.exe"
        ], new ToolDiscovery(probe).GitCandidates());
    }

    [Fact]
    public void Mac_skips_the_usr_bin_shim_without_developer_tools_and_prefers_homebrew()
    {
        // Without the command-line tools, /usr/bin/git would open the install prompt: it is never offered.
        var bare = new FakeProbe(OsFamily.MacOS, ["/usr/bin/git", "/opt/homebrew/bin/git", "/usr/local/bin/git"],
            environment: new() { ["PATH"] = "/usr/bin:/bin:/usr/sbin" });
        Assert.Equal(["/opt/homebrew/bin/git", "/usr/local/bin/git"], new ToolDiscovery(bare).GitCandidates());

        var tools = new FakeProbe(OsFamily.MacOS, ["/usr/bin/git", "/Library/Developer/CommandLineTools/usr/bin/git"],
            environment: new() { ["PATH"] = "/usr/bin:/bin" });
        Assert.Equal(["/usr/bin/git", "/Library/Developer/CommandLineTools/usr/bin/git"], new ToolDiscovery(tools).GitCandidates());

        var xcode = new FakeProbe(OsFamily.MacOS, ["/usr/bin/git", "/Applications/Xcode.app/Contents/Developer/usr/bin/git"]);
        Assert.Equal("/usr/bin/git", new ToolDiscovery(xcode).GitCandidates()[0]);
    }

    [Fact]
    public void A_git_reached_through_a_linked_folder_is_listed_once_under_the_first_path_found()
    {
        // Merged /usr (Ubuntu 24.04): /bin is a link to /usr/bin, so /bin/git and /usr/bin/git are one file (QA Linux D8).
        var probe = new FakeProbe(OsFamily.Linux, ["/usr/bin/git", "/bin/git"], environment: new() { ["PATH"] = "/usr/local/bin:/usr/bin:/bin" });
        probe.Links["/bin"] = "/usr/bin";
        Assert.Equal(["/usr/bin/git"], new ToolDiscovery(probe).GitCandidates());
        probe.Variables["PATH"] = "/bin:/usr/bin";
        Assert.Equal(["/bin/git"], new ToolDiscovery(probe).GitCandidates());
    }

    [Fact]
    public void The_real_path_resolves_a_linked_folder()
    {
        var root = Path.Combine(Path.GetTempPath(), "gwc-realpath-" + Guid.NewGuid().ToString("N")[..8]);
        var target = Directory.CreateDirectory(Path.Combine(root, "usr", "bin")).FullName;
        File.WriteAllText(Path.Combine(target, "git"), "");
        var link = Path.Combine(root, "bin");
        try
        {
            try { Directory.CreateSymbolicLink(link, Path.Combine("usr", "bin")); }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
            {
                return; // Windows without the symbolic-link privilege: covered by the simulated probe above.
            }
            Assert.Equal(Path.Combine(target, "git"), SystemProbe.Instance.RealPath(Path.Combine(link, "git")));
            Assert.Equal(Path.Combine(target, "git"), SystemProbe.Instance.RealPath(Path.Combine(target, "git")));
        }
        finally
        {
            try { Directory.Delete(root, recursive: true); }
            catch (IOException) { }
        }
    }

    [Fact]
    public void Linux_git_comes_from_path_then_distribution_paths()
    {
        var probe = new FakeProbe(OsFamily.Linux, ["/usr/bin/git", "/home/linuxbrew/.linuxbrew/bin/git", "/opt/git/bin/git"],
            environment: new() { ["PATH"] = "/opt/git/bin:/usr/bin" });
        Assert.Equal(["/opt/git/bin/git", "/usr/bin/git", "/home/linuxbrew/.linuxbrew/bin/git"], new ToolDiscovery(probe).GitCandidates());
        Assert.Empty(new ToolDiscovery(new FakeProbe(OsFamily.Linux)).GitCandidates());
    }

    [Fact]
    public void Git_for_windows_root_is_found_from_cmd_bin_or_mingw()
    {
        var probe = new FakeProbe(OsFamily.Windows, [@"C:\Program Files\Git\git-bash.exe", @"C:\Program Files\Git\cmd\git.exe"]);
        var discovery = new ToolDiscovery(probe);
        Assert.Equal(@"C:\Program Files\Git", discovery.GitForWindowsRoot(@"C:\Program Files\Git\cmd\git.exe"));
        Assert.Equal(@"C:\Program Files\Git", discovery.GitForWindowsRoot(@"C:\Program Files\Git\mingw64\bin\git.exe"));
        Assert.Null(discovery.GitForWindowsRoot(@"D:\tools\git.exe"));
        Assert.Null(discovery.GitForWindowsRoot(null));
    }

    // ------------------------------------------------------------------ editors

    [Fact]
    public void Windows_editors_include_path_user_installs_program_files_and_rider()
    {
        var probe = new FakeProbe(OsFamily.Windows,
        [
            @"C:\Users\alex\AppData\Local\Programs\Microsoft VS Code\Code.exe",
            @"C:\Program Files\Sublime Text\sublime_text.exe",
            @"C:\Program Files\JetBrains\JetBrains Rider 2025.3\bin\rider64.exe",
            @"D:\bin\Cursor.exe"
        ], environment: new() { ["PATH"] = @"D:\bin" });
        var editors = new ToolDiscovery(probe).Editors();
        Assert.Equal(["Cursor", "Visual Studio Code", "Sublime Text", "Rider"], editors.Select(editor => editor.Name));
        Assert.Equal(@"C:\Program Files\JetBrains\JetBrains Rider 2025.3\bin\rider64.exe", editors[^1].Path);
    }

    [Fact]
    public void Mac_editors_are_app_bundles_and_linux_editors_are_commands()
    {
        var mac = new FakeProbe(OsFamily.MacOS, directories: ["/Applications/Visual Studio Code.app", "/Users/alex/Applications/Zed.app"]);
        Assert.Equal(["/Applications/Visual Studio Code.app", "/Users/alex/Applications/Zed.app"],
            new ToolDiscovery(mac).Editors().Select(editor => editor.Path));

        var linux = new FakeProbe(OsFamily.Linux, ["/usr/bin/code", "/snap/bin/subl", "/home/alex/.local/bin/zed", "/usr/bin/gedit"],
            environment: new() { ["PATH"] = "/usr/bin" });
        Assert.Equal(["Visual Studio Code", "Zed", "Sublime Text", "gedit"], new ToolDiscovery(linux).Editors().Select(editor => editor.Name));
        Assert.Equal("Visual Studio Code", ToolDiscovery.EditorName(OsFamily.Linux, "/usr/bin/code"));
        Assert.Equal("Rider", ToolDiscovery.EditorName(OsFamily.Windows, @"C:\x\rider64.exe"));
        Assert.Equal("mytool", ToolDiscovery.EditorName(OsFamily.Windows, @"C:\x\mytool.exe"));
    }

    // ------------------------------------------------------------------ SSH clients (inconsistency 18)

    [Fact]
    public void Windows_openssh_prefers_system32_then_the_selected_git_bundle_then_path()
    {
        var probe = new FakeProbe(OsFamily.Windows,
        [
            @"C:\Windows\System32\OpenSSH\ssh.exe", @"C:\Program Files\Git\git-bash.exe", @"C:\Program Files\Git\usr\bin\ssh.exe",
            @"D:\bin\ssh.exe"
        ], environment: new() { ["PATH"] = @"D:\bin" });
        var discovery = new ToolDiscovery(probe);
        Assert.Equal([@"C:\Windows\System32\OpenSSH\ssh.exe", @"C:\Program Files\Git\usr\bin\ssh.exe", @"D:\bin\ssh.exe"],
            discovery.SshClients(SshClientKind.OpenSsh, @"C:\Program Files\Git\cmd\git.exe"));
    }

    [Fact]
    public void Windows_openssh_without_a_git_path_never_guesses_program_files_usr_bin()
    {
        // R32 fell back to "%ProgramFiles%\usr\bin\ssh.exe" when no Git path was known.
        var probe = new FakeProbe(OsFamily.Windows, [@"C:\Program Files\usr\bin\ssh.exe", @"C:\Program Files\Git\usr\bin\ssh.exe"]);
        var discovery = new ToolDiscovery(probe);
        Assert.Empty(discovery.SshClients(SshClientKind.OpenSsh, null));
        Assert.Empty(discovery.SshClients(SshClientKind.OpenSsh, @"D:\portable\git.exe"));
    }

    [Fact]
    public void Plink_prefers_putty_cac_and_is_windows_only()
    {
        var probe = new FakeProbe(OsFamily.Windows,
            [@"C:\Program Files\PuTTY\plink.exe", @"C:\Program Files (x86)\PuTTY-CAC\plink.exe", @"D:\bin\plink.exe"],
            environment: new() { ["PATH"] = @"D:\bin" });
        Assert.Equal([@"C:\Program Files (x86)\PuTTY-CAC\plink.exe", @"C:\Program Files\PuTTY\plink.exe", @"D:\bin\plink.exe"],
            new ToolDiscovery(probe).SshClients(SshClientKind.Plink, null));
        Assert.Empty(new ToolDiscovery(new FakeProbe(OsFamily.Linux, ["/usr/bin/plink"])).SshClients(SshClientKind.Plink, null));
    }

    [Fact]
    public void Unix_openssh_clients()
    {
        var mac = new FakeProbe(OsFamily.MacOS, ["/usr/bin/ssh", "/opt/homebrew/bin/ssh"]);
        Assert.Equal(["/usr/bin/ssh", "/opt/homebrew/bin/ssh"], new ToolDiscovery(mac).SshClients(SshClientKind.OpenSsh, null));
        var linux = new FakeProbe(OsFamily.Linux, ["/usr/local/bin/ssh", "/opt/ssh/bin/ssh"], environment: new() { ["PATH"] = "/opt/ssh/bin" });
        Assert.Equal(["/usr/local/bin/ssh", "/opt/ssh/bin/ssh"], new ToolDiscovery(linux).SshClients(SshClientKind.OpenSsh, null));
    }

    // ------------------------------------------------------------------ GCM and agents

    [Fact]
    public void Credential_manager_is_detected_per_os_and_reported_when_missing()
    {
        var windows = new FakeProbe(OsFamily.Windows,
            [@"C:\Program Files\Git\git-bash.exe", @"C:\Program Files\Git\mingw64\bin\git-credential-manager.exe"]);
        var found = new ToolDiscovery(windows).CredentialManager(@"C:\Program Files\Git\cmd\git.exe");
        Assert.True(found.Available);
        Assert.Equal(@"C:\Program Files\Git\mingw64\bin\git-credential-manager.exe", found.Path);
        var missing = new ToolDiscovery(new FakeProbe(OsFamily.Windows)).CredentialManager(null);
        Assert.False(missing.Available);
        Assert.Contains("included with Git for Windows", missing.Description);

        var mac = new FakeProbe(OsFamily.MacOS, ["/usr/local/share/gcm-core/git-credential-manager"]);
        Assert.Equal("/usr/local/share/gcm-core/git-credential-manager", new ToolDiscovery(mac).CredentialManager(null).Path);
        Assert.Contains("brew install", new ToolDiscovery(new FakeProbe(OsFamily.MacOS)).CredentialManager(null).Description);

        var linux = new FakeProbe(OsFamily.Linux, ["/home/alex/.dotnet/tools/git-credential-manager"]);
        Assert.Equal("/home/alex/.dotnet/tools/git-credential-manager", new ToolDiscovery(linux).CredentialManager(null).Path);
    }

    [Fact]
    public void Agents_windows_service_pageant_and_ssh_auth_sock()
    {
        var windows = new FakeProbe(OsFamily.Windows, pipes: ["openssh-ssh-agent", "pageant.alex.abc123"]);
        Assert.True(new ToolDiscovery(windows).OpenSshAgent().Available);
        Assert.True(new ToolDiscovery(windows).Pageant().Available);
        var stopped = new ToolDiscovery(new FakeProbe(OsFamily.Windows, pipes: ["other"]));
        Assert.False(stopped.OpenSshAgent().Available);
        Assert.Contains("not running", stopped.OpenSshAgent().Description);
        Assert.False(stopped.Pageant().Available);

        var linux = new FakeProbe(OsFamily.Linux, ["/run/user/1000/keyring/ssh"], environment: new() { ["SSH_AUTH_SOCK"] = "/run/user/1000/keyring/ssh" });
        Assert.True(new ToolDiscovery(linux).OpenSshAgent().Available);
        Assert.Contains("/run/user/1000/keyring/ssh", new ToolDiscovery(linux).OpenSshAgent().Description);
        Assert.False(new ToolDiscovery(new FakeProbe(OsFamily.MacOS)).OpenSshAgent().Available);
        var stale = new FakeProbe(OsFamily.Linux, environment: new() { ["SSH_AUTH_SOCK"] = "/tmp/gone" });
        Assert.Contains("does not exist", new ToolDiscovery(stale).OpenSshAgent().Description);
        Assert.False(new ToolDiscovery(linux).Pageant().Available);
    }
}

public sealed class LaunchPlannerTests
{
    private static LaunchPlanner Planner(FakeProbe probe) => new(probe);

    [Fact]
    public void Windows_launchers()
    {
        var probe = new FakeProbe(OsFamily.Windows,
        [
            @"C:\Users\alex\AppData\Local\Microsoft\WindowsApps\wt.exe", @"C:\Program Files\PowerShell\7\pwsh.exe",
            @"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe", @"C:\Windows\System32\cmd.exe"
        ], environment: new() { ["PATH"] = @"C:\Program Files\PowerShell\7", ["ComSpec"] = @"C:\Windows\System32\cmd.exe" });
        var planner = Planner(probe);

        Assert.Equal(@"C:\Windows\explorer.exe C:\", planner.OpenFolder("C:").Steps.Single().ToString());
        var reveal = planner.RevealFile(@"C:\dev\orchard\src\app.cs").Steps.Single();
        Assert.Equal(@"/select,""C:\dev\orchard\src\app.cs""", reveal.RawArguments);

        // Windows Terminal → PowerShell 7 → Windows PowerShell → cmd; ';' is escaped for wt.
        var terminal = planner.OpenTerminal(@"C:\dev\a;b").Steps;
        Assert.Equal([@"C:\Users\alex\AppData\Local\Microsoft\WindowsApps\wt.exe", @"C:\Program Files\PowerShell\7\pwsh.exe",
            @"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe", @"C:\Windows\System32\cmd.exe"], terminal.Select(step => step.FileName));
        Assert.Equal(["-d", @"C:\dev\a\;b"], terminal[0].Arguments);
        Assert.All(terminal.Skip(1), step => Assert.Equal(LaunchMode.ShellOpen, step.Mode));
        Assert.All(terminal, step => Assert.Equal(@"C:\dev\a;b", step.WorkingDirectory));

        Assert.Equal(LaunchMode.ShellOpen, planner.OpenFile(@"C:\x\a.txt").Steps.Single().Mode);
        Assert.Equal("https://example.com/", planner.OpenUri(new Uri("https://example.com")).Steps.Single().FileName);

        Assert.Equal([@"C:\Windows\System32\notepad.exe", @"C:\x\a.patch"],
            new[] { planner.OpenInEditor(null, @"C:\x\a.patch").Steps.Single() }.SelectMany(step => step.Arguments.Prepend(step.FileName)));
        var code = planner.OpenInEditor(@"C:\Code\Code.exe", @"C:\x\a.patch").Steps.Single();
        Assert.Equal(@"C:\Code\Code.exe", code.FileName);
        Assert.Equal([@"C:\x\a.patch"], code.Arguments);
    }

    [Fact]
    public void Windows_terminal_falls_back_to_cmd_only()
    {
        var probe = new FakeProbe(OsFamily.Windows, [@"C:\Windows\System32\cmd.exe"], environment: new() { ["ComSpec"] = @"C:\Windows\System32\cmd.exe" });
        Assert.Equal(@"C:\Windows\System32\cmd.exe", Planner(probe).OpenTerminal(@"C:\dev").Steps.Single().FileName);
        Assert.Empty(Planner(new FakeProbe(OsFamily.Windows)).OpenTerminal(@"C:\dev").Steps);
    }

    [Fact]
    public void Mac_launchers()
    {
        var planner = Planner(new FakeProbe(OsFamily.MacOS));
        Assert.Equal("/usr/bin/open /Users/alex/dev", planner.OpenFolder("/Users/alex/dev").Steps.Single().ToString());
        Assert.Equal("/usr/bin/open -R /Users/alex/dev/a.cs", planner.RevealFile("/Users/alex/dev/a.cs").Steps.Single().ToString());
        Assert.Equal("/usr/bin/open -a Terminal /Users/alex/dev", planner.OpenTerminal("/Users/alex/dev").Steps.Single().ToString());
        Assert.Equal("/usr/bin/open -t /tmp/a.patch", planner.OpenInEditor(null, "/tmp/a.patch").Steps.Single().ToString());
        Assert.Equal(["-a", "/Applications/Zed.app", "/tmp/a.patch"], planner.OpenInEditor("/Applications/Zed.app", "/tmp/a.patch").Steps.Single().Arguments);
        Assert.Equal("/usr/local/bin/code /tmp/a.patch", planner.OpenInEditor("/usr/local/bin/code", "/tmp/a.patch").Steps.Single().ToString());

        var iterm = Planner(new FakeProbe(OsFamily.MacOS, directories: ["/Applications/iTerm.app"]));
        Assert.Equal(["-a", "iTerm", "/Users/alex/dev"], iterm.OpenTerminal("/Users/alex/dev").Steps.Single().Arguments);
    }

    [Fact]
    public void Linux_launchers()
    {
        var probe = new FakeProbe(OsFamily.Linux,
            ["/usr/bin/xdg-open", "/usr/bin/dbus-send", "/usr/bin/konsole", "/usr/bin/xterm", "/usr/bin/foot"],
            environment: new() { ["PATH"] = "/usr/bin", ["TERMINAL"] = "foot" });
        var planner = Planner(probe);
        Assert.Equal("/usr/bin/xdg-open /home/alex/dev", planner.OpenFolder("/home/alex/dev").Steps.Single().ToString());

        var reveal = planner.RevealFile("/home/alex/my dev/a#b.cs").Steps;
        Assert.Equal(LaunchMode.StartAndCheck, reveal[0].Mode);
        Assert.Equal("/usr/bin/dbus-send", reveal[0].FileName);
        Assert.Contains("array:string:file:///home/alex/my%20dev/a%23b.cs", reveal[0].Arguments);
        Assert.Contains("org.freedesktop.FileManager1.ShowItems", reveal[0].Arguments);
        Assert.Equal("/usr/bin/xdg-open /home/alex/my dev", reveal[1].ToString());
        // The DBus call waits for the reply, so a missing file manager fails the step instead of passing silently.
        Assert.Contains("--print-reply", reveal[0].Arguments);

        // No file manager service and no xdg-open: reveal says what "Open the checkout folder" says (QA Linux D9).
        var noXdg = Planner(new FakeProbe(OsFamily.Linux, ["/usr/bin/dbus-send"], environment: new() { ["PATH"] = "/usr/bin" }));
        Assert.Equal(noXdg.OpenFolder("/home/alex/dev").FailureMessage, noXdg.RevealFile("/home/alex/dev/a.cs").FailureMessage);
        Assert.Equal(["/usr/bin/dbus-send"], noXdg.RevealFile("/home/alex/dev/a.cs").Steps.Select(step => step.FileName));

        // $TERMINAL first (working directory only), then the known terminals in order, no duplicates.
        var terminal = planner.OpenTerminal("/home/alex/dev").Steps;
        Assert.Equal(["/usr/bin/foot", "/usr/bin/konsole", "/usr/bin/xterm"], terminal.Select(step => step.FileName));
        Assert.Empty(terminal[0].Arguments);
        Assert.Equal(["--workdir", "/home/alex/dev"], terminal[1].Arguments);
        Assert.All(terminal, step => Assert.Equal("/home/alex/dev", step.WorkingDirectory));

        Assert.Equal("/usr/bin/xdg-open /tmp/a.patch", planner.OpenInEditor(null, "/tmp/a.patch").Steps.Single().ToString());

        var bare = Planner(new FakeProbe(OsFamily.Linux, ["/usr/bin/gnome-terminal"], environment: new() { ["PATH"] = "/usr/bin" }));
        Assert.Empty(bare.OpenFolder("/x").Steps);
        Assert.Contains("xdg-utils", bare.OpenFolder("/x").FailureMessage);
        Assert.Equal(["--working-directory=/x"], bare.OpenTerminal("/x").Steps.Single().Arguments);
        Assert.Contains("$TERMINAL", Planner(new FakeProbe(OsFamily.Linux)).OpenTerminal("/x").FailureMessage);
    }
}
