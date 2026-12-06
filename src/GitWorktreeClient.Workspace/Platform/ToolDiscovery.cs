namespace GitWorktreeClient.Workspace.Platform;

/// <summary>A detected program: what to show ("Visual Studio Code") and its path.</summary>
public sealed record DetectedTool(string Name, string Path)
{
    public override string ToString() => Path;
}

/// <summary>What the Settings dialog offers: the Git installations and editors found on this machine.</summary>
public sealed record ToolCatalog(IReadOnlyList<string> Git, IReadOnlyList<DetectedTool> Editors)
{
    public static ToolCatalog Empty { get; } = new([], []);
}

public enum SshClientKind { OpenSsh, Plink }

/// <summary>Where an SSH agent was found: the Windows OpenSSH service, PuTTY's Pageant, or <c>SSH_AUTH_SOCK</c>.</summary>
public sealed record AgentStatus(bool Available, string Description);

/// <summary>Git Credential Manager: found (with its path) or not, and how to describe that per OS.</summary>
public sealed record CredentialManagerStatus(string? Path, string Description)
{
    public bool Available => Path != null;
}

/// <summary>
/// Finds Git, editors, SSH clients, Git Credential Manager and SSH agents per OS through an <see cref="ISystemProbe"/>.
/// Only fixed, known locations and PATH are checked; nothing is started (macOS's <c>/usr/bin/git</c> is offered only
/// when the developer tools behind it exist, so discovery never triggers the command-line tools install prompt).
/// Blocking file checks: call off the UI thread.
/// </summary>
public sealed class ToolDiscovery(ISystemProbe probe)
{
    private OsFamily Os => probe.Os;

    public static ToolDiscovery Current { get; } = new(SystemProbe.Instance);

    public ISystemProbe Probe => probe;

    public ToolCatalog Discover() => new(GitCandidates(), Editors());

    // ------------------------------------------------------------------ Git

    /// <summary>Existing Git executables, most likely first, without duplicates.</summary>
    public IReadOnlyList<string> GitCandidates() => Existing(GitLocations());

    private IEnumerable<string> GitLocations()
    {
        switch (Os)
        {
            case OsFamily.Windows:
                foreach (var directory in OsPaths.PathDirectories(probe))
                    yield return Join(directory, "git.exe");
                foreach (var root in new[] { probe.Folder(KnownFolder.ProgramFiles), probe.Folder(KnownFolder.ProgramFilesX86) })
                    if (root.Length > 0)
                        yield return Join(root, "Git", "cmd", "git.exe");
                if (probe.Folder(KnownFolder.LocalAppData) is { Length: > 0 } local)
                    yield return Join(local, "Programs", "Git", "cmd", "git.exe");
                if (probe.Folder(KnownFolder.Home) is { Length: > 0 } home)
                    yield return Join(home, "scoop", "apps", "git", "current", "cmd", "git.exe");
                break;
            case OsFamily.MacOS:
                // /usr/bin/git is a shim that opens the "install command line developer tools" prompt when they are
                // missing; it counts only when the tools behind it exist.
                var developerTools = MacDeveloperGit();
                foreach (var directory in OsPaths.PathDirectories(probe))
                {
                    if (directory == "/usr/bin" && developerTools == null)
                        continue;
                    yield return Join(directory, "git");
                }
                yield return "/opt/homebrew/bin/git";
                yield return "/usr/local/bin/git";
                if (developerTools != null)
                {
                    yield return "/usr/bin/git";
                    yield return developerTools;
                }
                break;
            default:
                foreach (var directory in OsPaths.PathDirectories(probe))
                    yield return Join(directory, "git");
                yield return "/usr/bin/git";
                yield return "/usr/local/bin/git";
                yield return "/bin/git";
                yield return "/home/linuxbrew/.linuxbrew/bin/git";
                yield return "/snap/bin/git";
                break;
        }
    }

    /// <summary>The Git of the Xcode command-line tools or of Xcode itself, when installed (macOS).</summary>
    public string? MacDeveloperGit() => new[]
    {
        "/Library/Developer/CommandLineTools/usr/bin/git",
        "/Applications/Xcode.app/Contents/Developer/usr/bin/git"
    }.FirstOrDefault(probe.FileExists);

    /// <summary>
    /// The Git for Windows installation folder for <c>…\Git\cmd\git.exe</c>, <c>…\Git\bin\git.exe</c> or
    /// <c>…\Git\mingw64\bin\git.exe</c>; null when the path is not inside one.
    /// </summary>
    public string? GitForWindowsRoot(string? gitPath)
    {
        if (Os != OsFamily.Windows || string.IsNullOrWhiteSpace(gitPath) || !OsPaths.IsAbsolute(Os, gitPath))
            return null;
        var directory = OsPaths.Parent(Os, gitPath);
        for (var depth = 0; directory != null && depth < 3; depth++)
        {
            if (probe.FileExists(Join(directory, "git-bash.exe")) || probe.FileExists(Join(directory, "usr", "bin", "ssh.exe")) &&
                probe.DirectoryExists(Join(directory, "cmd")))
                return directory;
            directory = OsPaths.Parent(Os, directory);
        }
        return null;
    }

    // ------------------------------------------------------------------ editors

    private static readonly (string Name, string Windows, string? Folder)[] WindowsEditors =
    [
        ("Visual Studio Code", "Code.exe", "Microsoft VS Code"),
        ("Visual Studio Code Insiders", "Code - Insiders.exe", "Microsoft VS Code Insiders"),
        ("VSCodium", "VSCodium.exe", "VSCodium"),
        ("Cursor", "Cursor.exe", "cursor"),
        ("Zed", "Zed.exe", "Zed"),
        ("Sublime Text", "sublime_text.exe", "Sublime Text"),
        ("Notepad++", "notepad++.exe", "Notepad++"),
        ("Rider", "rider64.exe", null)
    ];

    private static readonly (string Name, string App)[] MacEditors =
    [
        ("Visual Studio Code", "Visual Studio Code.app"), ("Visual Studio Code Insiders", "Visual Studio Code - Insiders.app"),
        ("VSCodium", "VSCodium.app"), ("Cursor", "Cursor.app"), ("Zed", "Zed.app"), ("Sublime Text", "Sublime Text.app"),
        ("Rider", "Rider.app"), ("BBEdit", "BBEdit.app"), ("Nova", "Nova.app"), ("TextMate", "TextMate.app")
    ];

    private static readonly (string Name, string Command)[] UnixEditors =
    [
        ("Visual Studio Code", "code"), ("Visual Studio Code Insiders", "code-insiders"), ("VSCodium", "codium"),
        ("Cursor", "cursor"), ("Zed", "zed"), ("Sublime Text", "subl"), ("Rider", "rider"), ("Kate", "kate"),
        ("GNOME Text Editor", "gnome-text-editor"), ("gedit", "gedit"), ("Mousepad", "mousepad"), ("Geany", "geany")
    ];

    /// <summary>Installed graphical editors, without duplicates (by path).</summary>
    public IReadOnlyList<DetectedTool> Editors()
    {
        var found = new List<DetectedTool>();
        var seen = new HashSet<string>(OsPaths.Comparer(Os));
        void Add(string name, string path)
        {
            if (seen.Add(path) && (path.EndsWith(".app", StringComparison.Ordinal) ? probe.DirectoryExists(path) : probe.FileExists(path)))
                found.Add(new DetectedTool(name, path));
        }

        switch (Os)
        {
            case OsFamily.Windows:
                var path = OsPaths.PathDirectories(probe);
                foreach (var (name, file, _) in WindowsEditors)
                    foreach (var directory in path)
                        Add(name, Join(directory, file));
                var local = probe.Folder(KnownFolder.LocalAppData);
                var roots = new[] { local.Length > 0 ? Join(local, "Programs") : "", probe.Folder(KnownFolder.ProgramFiles),
                    probe.Folder(KnownFolder.ProgramFilesX86) }.Where(root => root.Length > 0).ToArray();
                foreach (var (name, file, folder) in WindowsEditors)
                    if (folder != null)
                        foreach (var root in roots)
                            Add(name, Join(root, folder, file));
                if (local.Length > 0)
                    Add("Rider", Join(local, "JetBrains", "Toolbox", "apps", "rider", "bin", "rider64.exe"));
                if (probe.Folder(KnownFolder.ProgramFiles) is { Length: > 0 } programFiles)
                    foreach (var rider in probe.Directories(Join(programFiles, "JetBrains"), "JetBrains Rider*"))
                        Add("Rider", Join(rider, "bin", "rider64.exe"));
                break;
            case OsFamily.MacOS:
                var home = probe.Folder(KnownFolder.Home);
                foreach (var (name, app) in MacEditors)
                {
                    Add(name, Join("/Applications", app));
                    if (home.Length > 0)
                        Add(name, Join(home, "Applications", app));
                }
                break;
            default:
                var directories = OsPaths.PathDirectories(probe).Concat(["/usr/bin", "/usr/local/bin", "/snap/bin"])
                    .Concat(probe.Folder(KnownFolder.Home) is { Length: > 0 } user ? [Join(user, ".local", "bin")] : [])
                    .Distinct(StringComparer.Ordinal).ToArray();
                foreach (var (name, command) in UnixEditors)
                    foreach (var directory in directories)
                        Add(name, Join(directory, command));
                break;
        }
        return found;
    }

    /// <summary>A display name for an editor path the user browsed to.</summary>
    public static string EditorName(OsFamily os, string path)
    {
        var file = OsPaths.FileName(os, path);
        foreach (var (name, windows, _) in WindowsEditors)
            if (string.Equals(file, windows, StringComparison.OrdinalIgnoreCase))
                return name;
        foreach (var (name, app) in MacEditors)
            if (string.Equals(file, app, StringComparison.OrdinalIgnoreCase))
                return name;
        foreach (var (name, command) in UnixEditors)
            if (file == command)
                return name;
        return Path.GetFileNameWithoutExtension(file);
    }

    // ------------------------------------------------------------------ SSH clients

    /// <summary>
    /// SSH clients for an authentication mode, preferred first (inconsistency 18 fixed: no made-up fallback folder).
    /// <list type="bullet">
    /// <item>Windows OpenSSH: <c>System32\OpenSSH\ssh.exe</c> (it talks to the Windows agent service), then the
    /// <c>usr\bin\ssh.exe</c> bundled with the selected Git for Windows (only when <paramref name="gitPath"/> is inside a
    /// Git for Windows installation), then PATH.</item>
    /// <item>Windows Plink: PuTTY-CAC, then PuTTY, under Program Files and Program Files (x86), then PATH.</item>
    /// <item>macOS: <c>/usr/bin/ssh</c>, Homebrew, then PATH. Linux: <c>/usr/bin/ssh</c>, <c>/usr/local/bin/ssh</c>, then PATH.</item>
    /// </list>
    /// Plink is Windows-only: elsewhere the list is empty.
    /// </summary>
    public IReadOnlyList<string> SshClients(SshClientKind kind, string? gitPath)
    {
        IEnumerable<string> locations;
        switch (Os)
        {
            case OsFamily.Windows when kind == SshClientKind.Plink:
                locations = new[] { probe.Folder(KnownFolder.ProgramFiles), probe.Folder(KnownFolder.ProgramFilesX86) }
                    .Where(root => root.Length > 0)
                    .SelectMany(root => new[] { Join(root, "PuTTY-CAC", "plink.exe"), Join(root, "PuTTY", "plink.exe") })
                    .OrderBy(path => path.Contains("PuTTY-CAC", StringComparison.OrdinalIgnoreCase) ? 0 : 1)
                    .Concat(OsPaths.PathDirectories(probe).Select(directory => Join(directory, "plink.exe")));
                break;
            case OsFamily.Windows:
                var system = probe.Folder(KnownFolder.System);
                var bundled = GitForWindowsRoot(gitPath) is { } root ? Join(root, "usr", "bin", "ssh.exe") : null;
                locations = new[] { system.Length > 0 ? Join(system, "OpenSSH", "ssh.exe") : null, bundled }.OfType<string>()
                    .Concat(OsPaths.PathDirectories(probe).Select(directory => Join(directory, "ssh.exe")));
                break;
            case OsFamily.MacOS when kind == SshClientKind.OpenSsh:
                locations = new[] { "/usr/bin/ssh", "/opt/homebrew/bin/ssh", "/usr/local/bin/ssh" }
                    .Concat(OsPaths.PathDirectories(probe).Select(directory => Join(directory, "ssh")));
                break;
            case OsFamily.Linux when kind == SshClientKind.OpenSsh:
                locations = new[] { "/usr/bin/ssh", "/usr/local/bin/ssh" }
                    .Concat(OsPaths.PathDirectories(probe).Select(directory => Join(directory, "ssh")));
                break;
            default:
                return [];
        }
        return Existing(locations);
    }

    // ------------------------------------------------------------------ Git Credential Manager

    /// <summary>
    /// Git Credential Manager: on Windows the copy bundled with Git for Windows (<c>mingw64\bin</c>, or
    /// <c>mingw64\libexec\git-core</c> in older releases) or a standalone install; on macOS the installer's
    /// <c>/usr/local/share/gcm-core</c> or Homebrew; on Linux PATH, <c>/usr/local/bin</c> or the .NET tool.
    /// </summary>
    public CredentialManagerStatus CredentialManager(string? gitPath)
    {
        var path = Existing(CredentialManagerLocations(gitPath)).FirstOrDefault();
        if (path != null)
            return new CredentialManagerStatus(path, $"Git Credential Manager · {path}");
        return new CredentialManagerStatus(null, Os switch
        {
            OsFamily.Windows => "Git Credential Manager was not found. It is included with Git for Windows; reinstall Git with it selected.",
            OsFamily.MacOS => "Git Credential Manager was not found. Install it with \"brew install --cask git-credential-manager\".",
            _ => "Git Credential Manager was not found. Install git-credential-manager from your distribution or from its GitHub releases."
        });
    }

    private IEnumerable<string> CredentialManagerLocations(string? gitPath)
    {
        switch (Os)
        {
            case OsFamily.Windows:
                if (GitForWindowsRoot(gitPath) is { } root)
                    foreach (var mingw in new[] { "mingw64", "clangarm64", "ucrt64", "mingw32" })
                    {
                        yield return Join(root, mingw, "bin", "git-credential-manager.exe");
                        yield return Join(root, mingw, "libexec", "git-core", "git-credential-manager.exe");
                    }
                foreach (var programs in new[] { probe.Folder(KnownFolder.ProgramFilesX86), probe.Folder(KnownFolder.ProgramFiles) })
                    if (programs.Length > 0)
                        yield return Join(programs, "Git Credential Manager", "git-credential-manager.exe");
                if (probe.Folder(KnownFolder.LocalAppData) is { Length: > 0 } local)
                    yield return Join(local, "Programs", "Git Credential Manager", "git-credential-manager.exe");
                foreach (var directory in OsPaths.PathDirectories(probe))
                    yield return Join(directory, "git-credential-manager.exe");
                break;
            case OsFamily.MacOS:
                foreach (var directory in OsPaths.PathDirectories(probe))
                    yield return Join(directory, "git-credential-manager");
                yield return "/usr/local/bin/git-credential-manager";
                yield return "/opt/homebrew/bin/git-credential-manager";
                yield return "/usr/local/share/gcm-core/git-credential-manager";
                break;
            default:
                foreach (var directory in OsPaths.PathDirectories(probe))
                    yield return Join(directory, "git-credential-manager");
                yield return "/usr/local/bin/git-credential-manager";
                yield return "/usr/bin/git-credential-manager";
                yield return "/usr/local/share/gcm-core/git-credential-manager";
                if (probe.Folder(KnownFolder.Home) is { Length: > 0 } home)
                    yield return Join(home, ".dotnet", "tools", "git-credential-manager");
                break;
        }
    }

    // ------------------------------------------------------------------ agents

    /// <summary>
    /// The agent an OpenSSH client would use: on Windows the "OpenSSH Authentication Agent" service (its pipe
    /// <c>openssh-ssh-agent</c>); elsewhere <c>SSH_AUTH_SOCK</c>.
    /// </summary>
    public AgentStatus OpenSshAgent()
    {
        if (Os == OsFamily.Windows)
            return probe.NamedPipes().Contains("openssh-ssh-agent", StringComparer.OrdinalIgnoreCase)
                ? new AgentStatus(true, "The Windows OpenSSH Authentication Agent service is running.")
                : new AgentStatus(false, "The Windows OpenSSH Authentication Agent service is not running. Start it in Services, or use a key file.");
        var socket = probe.Environment("SSH_AUTH_SOCK");
        if (string.IsNullOrWhiteSpace(socket))
            return new AgentStatus(false, Os == OsFamily.MacOS
                ? "SSH_AUTH_SOCK is not set, so no SSH agent is available to this app."
                : "SSH_AUTH_SOCK is not set. Start ssh-agent (or your desktop's key agent) before starting this app.");
        return probe.FileExists(socket)
            ? new AgentStatus(true, $"SSH agent at {socket}")
            : new AgentStatus(false, $"SSH_AUTH_SOCK points to {socket}, which does not exist.");
    }

    /// <summary>PuTTY's Pageant (Windows): it listens on a pipe named <c>pageant.&lt;user&gt;.&lt;hash&gt;</c>.</summary>
    public AgentStatus Pageant()
    {
        if (Os != OsFamily.Windows)
            return new AgentStatus(false, "PuTTY Pageant is available on Windows only.");
        return probe.NamedPipes().Any(pipe => pipe.StartsWith("pageant.", StringComparison.OrdinalIgnoreCase))
            ? new AgentStatus(true, "Pageant is running.")
            : new AgentStatus(false, "Pageant is not running. Start Pageant (or PuTTY-CAC's Pageant for a YubiKey) and load your key.");
    }

    // ------------------------------------------------------------------ helpers

    private string Join(params string[] parts) => OsPaths.Join(Os, parts);

    /// <summary>
    /// The candidates that exist, each file once: a path that resolves to a file already listed (merged /usr: /bin/git and
    /// /usr/bin/git) is dropped, so the first path found (PATH order first) is the one shown.
    /// </summary>
    private IReadOnlyList<string> Existing(IEnumerable<string> candidates)
    {
        var seen = new HashSet<string>(OsPaths.Comparer(Os));
        var files = new HashSet<string>(OsPaths.Comparer(Os));
        var result = new List<string>();
        foreach (var candidate in candidates)
            if (seen.Add(candidate) && probe.FileExists(candidate) && files.Add(probe.RealPath(candidate)))
                result.Add(candidate);
        return result;
    }
}
