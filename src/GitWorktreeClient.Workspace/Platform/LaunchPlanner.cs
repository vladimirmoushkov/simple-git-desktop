namespace GitWorktreeClient.Workspace.Platform;

/// <summary>How a launch step runs.</summary>
public enum LaunchMode
{
    /// <summary>Start the program with the arguments passed one by one, and do not wait.</summary>
    Start,
    /// <summary>Open through the OS shell (Windows ShellExecute): documents, links, console programs in their own window.</summary>
    ShellOpen,
    /// <summary>Start and wait briefly; the step counts as done only when the program exits with 0 (DBus calls).</summary>
    StartAndCheck
}

/// <summary>
/// One way to perform a launch. <see cref="RawArguments"/> is used instead of <see cref="Arguments"/> only for programs
/// that parse their own command line (Explorer's <c>/select,</c>).
/// </summary>
public sealed record LaunchStep(string FileName, IReadOnlyList<string> Arguments, string? WorkingDirectory = null,
    LaunchMode Mode = LaunchMode.Start, string? RawArguments = null)
{
    public override string ToString() =>
        RawArguments != null ? $"{FileName} {RawArguments}" : string.Join(' ', new[] { FileName }.Concat(Arguments));
}

/// <summary>
/// A launch: the steps to try in order (the first that starts wins), or the message to show when none applies.
/// </summary>
public sealed record LaunchPlan(IReadOnlyList<LaunchStep> Steps, string FailureMessage)
{
    public static LaunchPlan Single(LaunchStep step, string failure) => new([step], failure);
}

/// <summary>
/// Builds the command lines that open folders, reveal files, open terminals and editors on each OS. Pure: programs are
/// looked up through the <see cref="ISystemProbe"/> and nothing is started here, so every OS's construction is unit
/// tested on any machine. The desktop launchers run the plans.
/// <list type="bullet">
/// <item>Windows: Explorer (<c>/select,"file"</c> to reveal); Windows Terminal, then PowerShell 7, Windows PowerShell,
/// cmd; Notepad when no editor is chosen.</item>
/// <item>macOS: <c>open</c>, <c>open -R</c> to reveal, <c>open -a iTerm|Terminal</c>, <c>open -a App.app</c> for an
/// editor bundle and <c>open -t</c> for the default text editor.</item>
/// <item>Linux: <c>xdg-open</c>; reveal through DBus <c>org.freedesktop.FileManager1.ShowItems</c>, falling back to
/// opening the folder; <c>$TERMINAL</c>, <c>x-terminal-emulator</c> and the common terminals.</item>
/// </list>
/// </summary>
public sealed class LaunchPlanner(ISystemProbe probe)
{
    public static LaunchPlanner Current { get; } = new(SystemProbe.Instance);

    private OsFamily Os => probe.Os;

    /// <summary>Linux terminals in order, with the arguments that set the working directory (none: inherit it).</summary>
    private static readonly (string Name, Func<string, string[]> Arguments)[] LinuxTerminals =
    [
        ("x-terminal-emulator", _ => []),
        ("gnome-terminal", folder => [$"--working-directory={folder}"]),
        ("kgx", folder => [$"--working-directory={folder}"]),
        ("konsole", folder => ["--workdir", folder]),
        ("xfce4-terminal", folder => [$"--working-directory={folder}"]),
        ("mate-terminal", folder => [$"--working-directory={folder}"]),
        ("tilix", folder => [$"--working-directory={folder}"]),
        ("kitty", folder => ["--directory", folder]),
        ("alacritty", folder => ["--working-directory", folder]),
        ("wezterm", folder => ["start", "--cwd", folder]),
        ("foot", folder => [$"--working-directory={folder}"]),
        ("xterm", _ => [])
    ];

    public LaunchPlan OpenFolder(string folder) => Os switch
    {
        OsFamily.Windows => LaunchPlan.Single(new LaunchStep(Explorer, [WithRootSeparator(folder)]), "Explorer could not be started."),
        OsFamily.MacOS => LaunchPlan.Single(new LaunchStep("/usr/bin/open", [folder]), "Finder could not be started."),
        _ => XdgOpen(folder)
    };

    public LaunchPlan RevealFile(string item)
    {
        switch (Os)
        {
            case OsFamily.Windows:
                // Explorer parses "/select,<path>" itself; a Windows path cannot contain '"', so quoting cannot be broken.
                return LaunchPlan.Single(new LaunchStep(Explorer, [], RawArguments: $"/select,\"{item}\""), "Explorer could not be started.");
            case OsFamily.MacOS:
                return LaunchPlan.Single(new LaunchStep("/usr/bin/open", ["-R", item]), "Finder could not be started.");
            default:
                var steps = new List<LaunchStep>();
                // --print-reply waits for the answer, so the exit code says whether a file manager showed the item; without
                // it dbus-send exits 0 as soon as the call is sent, even when no file manager is running (QA Linux D9),
                // and the fallbacks and the failure message were never reached.
                if (OsPaths.FindOnPath(probe, "dbus-send") is { } dbus)
                    steps.Add(new LaunchStep(dbus,
                    [
                        "--session", "--print-reply", "--reply-timeout=2000", "--dest=org.freedesktop.FileManager1", "--type=method_call",
                        "/org/freedesktop/FileManager1", "org.freedesktop.FileManager1.ShowItems",
                        $"array:string:{FileUri(item)}", "string:"
                    ], Mode: LaunchMode.StartAndCheck));
                var parent = OsPaths.Parent(Os, item) ?? item;
                steps.AddRange(XdgOpen(parent).Steps);
                return new LaunchPlan(steps, XdgMissing);
        }
    }

    public LaunchPlan OpenTerminal(string folder)
    {
        switch (Os)
        {
            case OsFamily.Windows:
            {
                var directory = WithRootSeparator(folder);
                var steps = new List<LaunchStep>();
                var terminal = OsPaths.FindOnPath(probe, "wt.exe") ??
                               (probe.Folder(KnownFolder.LocalAppData) is { Length: > 0 } local &&
                                probe.FileExists(OsPaths.Join(Os, local, "Microsoft", "WindowsApps", "wt.exe"))
                                   ? OsPaths.Join(Os, local, "Microsoft", "WindowsApps", "wt.exe") : null);
                // Windows Terminal treats ';' as a command separator; "\;" is a literal semicolon.
                if (terminal != null)
                    steps.Add(new LaunchStep(terminal, ["-d", directory.Replace(";", "\\;", StringComparison.Ordinal)], directory));
                var powershell = probe.Folder(KnownFolder.System) is { Length: > 0 } system
                    ? OsPaths.Join(Os, system, "WindowsPowerShell", "v1.0", "powershell.exe") : null;
                foreach (var shell in new[]
                         {
                             OsPaths.FindOnPath(probe, "pwsh.exe"),
                             powershell != null && probe.FileExists(powershell) ? powershell : OsPaths.FindOnPath(probe, "powershell.exe"),
                             probe.Environment("ComSpec") is { Length: > 0 } comspec && probe.FileExists(comspec) ? comspec : OsPaths.FindOnPath(probe, "cmd.exe")
                         })
                    if (shell != null)
                        // ShellExecute gives a console program its own window when started from a GUI process.
                        steps.Add(new LaunchStep(shell, [], directory, LaunchMode.ShellOpen));
                return new LaunchPlan(steps, "No terminal was found. Install Windows Terminal or PowerShell.");
            }
            case OsFamily.MacOS:
            {
                var app = probe.DirectoryExists("/Applications/iTerm.app") ? "iTerm" : "Terminal";
                return LaunchPlan.Single(new LaunchStep("/usr/bin/open", ["-a", app, folder], folder), $"{app} could not be started.");
            }
            default:
            {
                var steps = new List<LaunchStep>();
                // $TERMINAL is the user's explicit choice; it gets only the working directory (its flags are unknown).
                if (probe.Environment("TERMINAL") is { Length: > 0 } chosen && OsPaths.FindOnPath(probe, chosen.Trim()) is { } preferred)
                    steps.Add(new LaunchStep(preferred, [], folder));
                foreach (var (name, arguments) in LinuxTerminals)
                    if (OsPaths.FindOnPath(probe, name) is { } executable && !steps.Any(step => step.FileName == executable))
                        steps.Add(new LaunchStep(executable, arguments(folder), folder));
                return new LaunchPlan(steps, "No terminal was found. Set $TERMINAL or install a terminal such as GNOME Terminal, Konsole or xterm.");
            }
        }
    }

    public LaunchPlan OpenFile(string file) => Os switch
    {
        OsFamily.Windows => LaunchPlan.Single(new LaunchStep(file, [], OsPaths.Parent(Os, file), LaunchMode.ShellOpen),
            "No application is associated with this file."),
        OsFamily.MacOS => LaunchPlan.Single(new LaunchStep("/usr/bin/open", [file]), "The file could not be opened."),
        _ => XdgOpen(file)
    };

    public LaunchPlan OpenUri(Uri uri) => Os switch
    {
        OsFamily.Windows => LaunchPlan.Single(new LaunchStep(uri.AbsoluteUri, [], Mode: LaunchMode.ShellOpen), "The browser could not be started."),
        OsFamily.MacOS => LaunchPlan.Single(new LaunchStep("/usr/bin/open", [uri.AbsoluteUri]), "The browser could not be started."),
        _ => XdgOpen(uri.AbsoluteUri)
    };

    /// <summary>
    /// Opens a file in the editor chosen in Settings (inconsistency 3: R32 stored the editor but always used Notepad).
    /// Without one: Notepad on Windows, the default text editor on macOS (<c>open -t</c>), <c>xdg-open</c> on Linux.
    /// A macOS <c>.app</c> bundle opens through <c>open -a</c>.
    /// </summary>
    public LaunchPlan OpenInEditor(string? editor, string file)
    {
        if (!string.IsNullOrWhiteSpace(editor))
        {
            if (Os == OsFamily.MacOS && editor.TrimEnd('/').EndsWith(".app", StringComparison.OrdinalIgnoreCase))
                return LaunchPlan.Single(new LaunchStep("/usr/bin/open", ["-a", editor, file]), $"{editor} could not be started.");
            return LaunchPlan.Single(new LaunchStep(editor, [file], OsPaths.Parent(Os, file)),
                $"{OsPaths.FileName(Os, editor)} could not be started. Choose another editor in Settings.");
        }
        return Os switch
        {
            OsFamily.Windows => LaunchPlan.Single(new LaunchStep(probe.Folder(KnownFolder.System) is { Length: > 0 } system
                ? OsPaths.Join(Os, system, "notepad.exe") : "notepad.exe", [file]), "Notepad could not be started."),
            OsFamily.MacOS => LaunchPlan.Single(new LaunchStep("/usr/bin/open", ["-t", file]), "The default text editor could not be started."),
            _ => XdgOpen(file)
        };
    }

    private string Explorer => probe.Folder(KnownFolder.Windows) is { Length: > 0 } windows
        ? OsPaths.Join(Os, windows, "explorer.exe") : "explorer.exe";

    private const string XdgMissing = "xdg-open was not found. Install xdg-utils to open files and folders.";

    private LaunchPlan XdgOpen(string target) => OsPaths.FindOnPath(probe, "xdg-open") is { } xdg
        ? LaunchPlan.Single(new LaunchStep(xdg, [target]), XdgMissing)
        : new LaunchPlan([], XdgMissing);

    /// <summary>"C:" means "the current directory on C:"; keep the separator for drive roots.</summary>
    private static string WithRootSeparator(string folder) =>
        folder.Length == 2 && folder[1] == ':' ? folder + '\\' : folder;

    /// <summary>A file:// URI with every reserved character escaped (DBus file manager calls take URIs).</summary>
    public static string FileUri(string path) =>
        "file://" + string.Join('/', path.Split('/').Select(Uri.EscapeDataString));
}
