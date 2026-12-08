using System.Diagnostics;
using SimpleGit.Core;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// The refresh with submodules and the file watcher (<c>--selfcheck --area changes</c>), on its own fixture: a superproject
/// whose submodule <c>libs/vendor</c> has an edited file and an untracked folder inside. The status is applied without the
/// submodule's content and the "changed inside" caption arrives afterwards; an activation with nothing changed starts no
/// Git process; an edit inside the submodule is read again by the next activation.
/// </summary>
internal static class SubmoduleCheck
{
    public static void Run(MainWindow window, Action<string, bool> check)
    {
        using var fixture = SubmoduleFixture.Create();
        var shell = window.Shell;
        var controller = window.Controller;
        var changes = shell.Changes;
        bool? captionWhenApplied = null;
        bool? busyWhenApplied = null;
        void OnOpened()
        {
            captionWhenApplied = changes.Unstaged.Any(item => item.Path == "libs/vendor");
            busyWhenApplied = controller.Submodules.IsBusy;
        }
        controller.Opened += OnOpened;
        controller.Open(fixture.Super);
        Pump(() => controller.Session is { } session && PathKeys.Same(session.CheckoutPath, fixture.Super) && captionWhenApplied != null, 30_000);
        controller.Opened -= OnOpened;
        check("the status is applied without the submodule's content", controller.Session is { Status.SubmoduleContent: false } &&
            captionWhenApplied == false && busyWhenApplied == true &&
            changes.Unstaged.Any(item => item.Path == "README.md"));
        Pump(() => changes.Unstaged.Any(item => item is { Path: "libs/vendor", ChangedInside: true }), 60_000);
        var row = changes.Unstaged.FirstOrDefault(item => item.Path == "libs/vendor");
        check("the “changed inside” caption arrives afterwards", row is { ChangedInside: true, Letter: "M" } &&
            row.AccessibleName.Contains(FileItem.ChangedInsideCaption, StringComparison.Ordinal));
        Pump(() => !controller.Submodules.IsBusy && !shell.Operations.IsBusy, 60_000);
        Pump(() => controller.Watch.IsWatching(controller.Session!.Location), 10_000);
        check("the checkout is watched", controller.Watch.IsWatching(controller.Session!.Location));

        // The first activation after opening reads (the open's read began before the watcher ran); the next one must not.
        Activate(window);
        AppIdle.Wait(window, fixture.Super);
        Pump(() => !controller.Submodules.IsBusy, 60_000);
        Pump(() => false, 1_500); // late watcher events of that read's own work, if any
        var started = new List<string>();
        GitProcessObserver.Started = args => { lock (started) started.Add(string.Join(' ', args)); };
        try
        {
            var skipped = controller.RefreshesSkipped;
            var generation = controller.Generation;
            Activate(window);
            Pump(() => controller.RefreshesSkipped != skipped || controller.Generation != generation, 10_000);
            Pump(() => false, 1_000);
            string[] seen;
            lock (started)
                seen = started.ToArray();
            check($"an unchanged activation starts no Git process ({seen.Length}: {string.Join(", ", seen)})",
                controller.RefreshesSkipped == skipped + 1 && controller.Generation == generation && seen.Length == 0);
        }
        finally
        {
            GitProcessObserver.Started = null;
        }

        // An edit inside the submodule: the next activation reads the status and that submodule again.
        var reads = controller.Submodules.ReadsStarted;
        fixture.CleanVendor();
        Pump(() => false, 500);
        Activate(window);
        Pump(() => !changes.Unstaged.Any(item => item.Path == "libs/vendor"), 60_000);
        Pump(() => !controller.Submodules.IsBusy, 60_000);
        check("an edit inside the submodule is read by the next activation",
            !changes.Unstaged.Any(item => item.Path == "libs/vendor") && controller.Submodules.ReadsStarted == reads + 1);

        controller.Close();
        Pump(() => controller.Session == null, 5_000);
    }

    /// <summary>The window lost activation and got it back; the shell refreshes after its debounce.</summary>
    private static void Activate(MainWindow window)
    {
        window.Shell.WindowDeactivated();
        window.Shell.WindowActivated();
        Pump(() => false, 700);
    }

    private static void Pump(Func<bool> done, int timeoutMs) => ChangesShots.Pump(done, timeoutMs);
}

/// <summary>
/// A disposable superproject under %TEMP% with one initialized submodule, <c>libs/vendor</c>, whose checkout has an edited
/// file and an untracked folder, and an edited <c>README.md</c>. Private global Git configuration; removed on dispose.
/// </summary>
internal sealed class SubmoduleFixture : IDisposable
{
    private readonly string _git;
    private readonly string _globalConfig;

    private SubmoduleFixture(string root, string git)
    {
        Root = root;
        _git = git;
        _globalConfig = root + ".gitconfig";
        File.WriteAllText(_globalConfig, "[user]\n\tname = Alex Morgan\n\temail = alex@example.invalid\n[core]\n\tautocrlf = false\n" +
                                          "[init]\n\tdefaultBranch = main\n[commit]\n\tgpgsign = false\n[protocol \"file\"]\n\tallow = always\n");
    }

    public string Root { get; }
    public string Super => Path.Combine(Root, "super");
    private string Vendor => Path.Combine(Super, "libs", "vendor");

    public static SubmoduleFixture Create()
    {
        var git = GitRepository.FindGit() ?? throw new InvalidOperationException("Git is required.");
        var root = Path.Combine(Path.GetTempPath(), $"simplegit-submodule-fixture-{Environment.ProcessId}-{Guid.NewGuid():N}"[..50]);
        Directory.CreateDirectory(root);
        var fixture = new SubmoduleFixture(root, git);
        fixture.Build();
        return fixture;
    }

    private void Build()
    {
        var upstream = Path.Combine(Root, "vendor-upstream");
        Directory.CreateDirectory(upstream);
        Git(upstream, "init", "--quiet");
        Write(upstream, "src/Parser.cs", "namespace Vendor;\n\npublic static class Parser { }\n");
        Write(upstream, "README.md", "# Vendor\n");
        Git(upstream, "add", "-A");
        Git(upstream, "commit", "--quiet", "-m", "Vendor library");
        Directory.CreateDirectory(Super);
        Git(Super, "init", "--quiet");
        Write(Super, "README.md", "# Orchard\n");
        Git(Super, "add", "-A");
        Git(Super, "commit", "--quiet", "-m", "Orchard");
        Git(Super, "submodule", "add", "--quiet", upstream, "libs/vendor");
        Git(Super, "commit", "--quiet", "-m", "Add the vendor library");
        Write(Super, "README.md", "# Orchard\n\nEdited.\n");
        Write(Vendor, "src/Parser.cs", "namespace Vendor;\n\npublic static class Parser { public const int Version = 2; }\n");
        for (var index = 0; index < 200; index++)
            Write(Vendor, $"build/out/file{index:000}.txt", $"generated {index}\n");
    }

    /// <summary>Discards the changes inside the submodule (with Git, as a terminal would).</summary>
    public void CleanVendor()
    {
        Git(Vendor, "checkout", "--quiet", "--", ".");
        Directory.Delete(Path.Combine(Vendor, "build"), recursive: true);
    }

    private static void Write(string directory, string path, string text)
    {
        var full = Path.Combine(directory, path.Replace('/', Path.DirectorySeparatorChar));
        Directory.CreateDirectory(Path.GetDirectoryName(full)!);
        File.WriteAllText(full, text);
    }

    private void Git(string directory, params string[] args)
    {
        var info = new ProcessStartInfo(_git)
        {
            WorkingDirectory = directory, UseShellExecute = false, RedirectStandardOutput = true, RedirectStandardError = true,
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
        if (process.ExitCode != 0)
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
