using System.Diagnostics;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.Primitives;
using Avalonia.Headless;
using Avalonia.Input;
using Avalonia.VisualTree;
using GitWorktreeClient.Core;
using GitWorktreeClient.Desktop.Controls;
using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Settings;

namespace GitWorktreeClient.Desktop.Shots;

/// <summary>
/// Part of <c>--selfcheck --area changes</c>: the identity on its own row and a full-width Commit button that names the
/// branch. On linked worktrees it adds to the disposable Changes fixture (removed again afterwards): "Commit to
/// feature/heat-wave" with the accessible name and tooltip counting the staged files and Alt+M still committing; "Alex
/// Morgan" and "Commit to feature/heat-wave" whole at the narrowest sidebar (258 px) and at the minimum window; a long
/// branch name that trims in the middle only because it is longer than the row, at sidebar widths 258, 382 and 540 and at
/// the minimum window; and "Commit (detached HEAD)". Returns the number of failed checks.
/// </summary>
internal static class CommitLabelCheck
{
    private const string LongBranch = "feature/redirect-table-cleanup-for-the-legacy-documentation-site-and-old-blog-urls";
    private static int _failures;

    public static int Run(MainWindow window)
    {
        _failures = 0;
        var main = window.Controller.Session!.CheckoutPath;
        var parent = Path.GetDirectoryName(main)!;
        var normal = Path.Combine(parent, "label-heat-wave");
        var longName = Path.Combine(parent, "label-long");
        var detached = Path.Combine(parent, "label-detached");
        var composer = window.Shell.Composer;
        var view = window.Sidebar.Composer;
        var button = view.FindControl<Button>("CommitButton")!;
        // The identity the chip shows: Alex Morgan, as the app default (restored afterwards).
        var settings = window.Shell.Settings;
        var (defaultName, defaultEmail) = (settings.Current.DefaultAuthorName, settings.Current.DefaultAuthorEmail);
        settings.Update(s =>
        {
            s.DefaultAuthorName = "Alex Morgan";
            s.DefaultAuthorEmail = "alex@example.invalid";
        });
        try
        {
            Git(main, "worktree", "add", "--quiet", "-b", "feature/heat-wave", normal, "HEAD");
            Stage(normal, "label/one.txt");
            Stage(normal, "label/two.txt");
            Git(main, "worktree", "add", "--quiet", "-b", LongBranch, longName, "HEAD");
            Stage(longName, "label/long.txt");
            Git(main, "worktree", "add", "--quiet", "--detach", detached, "HEAD");
            Stage(detached, "label/detached.txt");

            // ---- a branch: the text, the accessible name, the tooltip, the access key
            Open(window, normal, staged: 2);
            composer.Message = "Check the Commit label";
            Pump(() => composer.CanCommit, 10_000);
            Pump(() => false, 150);
            var prefix = view.FindControl<AccessText>("CommitPrefix");
            var branch = view.FindControl<MiddleTrimmedText>("CommitBranch");
            Check("the button reads “Commit to feature/heat-wave”", prefix?.Text == "Co_mmit to" && branch is { Text: "feature/heat-wave", IsEffectivelyVisible: true, IsTrimmed: false });
            Check("its accessible name counts the files: “Commit 2 files to feature/heat-wave”",
                AccessibilityProbe.NameOf(button) == "Commit 2 files to feature/heat-wave");
            var gesture = window.Shell.Commands[ChangesCommands.Commit].GestureText;
            Check($"its tooltip: “Commit 2 staged files to feature/heat-wave ({gesture})”",
                ToolTip.GetTip(button) as string == $"Commit 2 staged files to feature/heat-wave ({gesture})" &&
                (OperatingSystem.IsMacOS() || gesture == "Ctrl+Enter"));
            Check("the access key is Alt+M", AccessibilityProbe.AccessKeyOf(button) == "Alt+M");
            Fits(window, view, "on a branch");
            // The narrowest sidebar and the minimum window: the name and the branch are whole.
            foreach (var (width, height, sidebar) in new[] { (1270, 810, 258), (1040, 608, 258), (1040, 608, 382) })
            {
                Resize(window, width, height, sidebar);
                Check($"at {width}×{height}, sidebar {sidebar}: “Alex Morgan” and “Commit to feature/heat-wave” are whole",
                    composer.IdentityName == "Alex Morgan" && !Trimmed(view.FindControl<TextBlock>("IdentityName")) &&
                    view.FindControl<MiddleTrimmedText>("CommitBranch") is { Text: "feature/heat-wave", IsTrimmed: false, IsEffectivelyVisible: true });
                Fits(window, view, $"at {width}×{height}, sidebar {sidebar}");
            }
            Resize(window, 1270, 810, 382);
            // Alt down, then M with the Alt modifier and its key symbol, as a keyboard sends them.
            window.KeyPress(Key.LeftAlt, RawInputModifiers.Alt, PhysicalKey.AltLeft, null);
            window.KeyPress(Key.M, RawInputModifiers.Alt, PhysicalKey.M, "m");
            window.KeyRelease(Key.M, RawInputModifiers.Alt, PhysicalKey.M, "m");
            window.KeyRelease(Key.LeftAlt, RawInputModifiers.None, PhysicalKey.AltLeft, null);
            Pump(() => false, 40);
            Pump(() => !window.Shell.Operations.IsBusy && composer.PendingCommit?.Subject == "Check the Commit label", 20_000);
            Check("Alt+M commits", composer.PendingCommit?.Subject == "Check the Commit label" && window.Shell.Changes.Staged.Count == 0);
            Check("with nothing staged it reads “Commit to feature/heat-wave” and is disabled", !button.IsEffectivelyEnabled &&
                branch?.Text == "feature/heat-wave" && AccessibilityProbe.NameOf(button) == "Commit to feature/heat-wave");

            // ---- a long branch name at three sidebar widths and the minimum window
            Open(window, longName, staged: 1);
            composer.Message = "Check a long branch name";
            Pump(() => composer.CanCommit, 10_000);
            foreach (var (width, height, sidebar) in new[] { (1270, 810, 258), (1270, 810, 382), (1270, 810, 540), (1040, 608, 382), (1040, 608, 258) })
            {
                Resize(window, width, height, sidebar);
                Fits(window, view, $"with a long branch at {width}×{height}, sidebar {sidebar}");
                Check($"  the branch trims in the middle there, and the name stays whole", view.FindControl<MiddleTrimmedText>("CommitBranch") is
                    { IsTrimmed: true } trimmed && trimmed.Bounds.Width > 0 && !Trimmed(view.FindControl<TextBlock>("IdentityName")));
            }
            Resize(window, 1270, 810, 382);
            Check("its accessible name has the whole branch", AccessibilityProbe.NameOf(button) == $"Commit 1 file to {LongBranch}");

            // ---- a detached HEAD
            Open(window, detached, staged: 1);
            Pump(() => false, 150);
            Check("a detached HEAD reads “Commit (detached HEAD)”", view.FindControl<AccessText>("CommitPrefix")?.Text == "Co_mmit (detached HEAD)" &&
                view.FindControl<MiddleTrimmedText>("CommitBranch")?.IsEffectivelyVisible == false &&
                AccessibilityProbe.NameOf(button) == "Commit 1 file (detached HEAD)");
            Fits(window, view, "on a detached HEAD");
        }
        finally
        {
            settings.Update(s =>
            {
                s.DefaultAuthorName = defaultName;
                s.DefaultAuthorEmail = defaultEmail;
            });
            composer.Message = "";
            window.Controller.Open(main);
            Pump(() => PathKeys.Same(window.Controller.Session?.CheckoutPath, main) && !window.Shell.Operations.IsBusy, 30_000);
            Pump(() => false, 200);
            foreach (var path in new[] { normal, longName, detached })
                TryGit(main, "worktree", "remove", "--force", path);
            TryGit(main, "branch", "-D", "feature/heat-wave");
            TryGit(main, "branch", "-D", LongBranch);
            window.Controller.Refresh();
            Pump(() => !window.Shell.Operations.IsBusy, 20_000);
        }
        Console.WriteLine(_failures == 0 ? "All Commit label checks passed." : $"{_failures} Commit label check(s) failed.");
        return _failures;
    }

    /// <summary>
    /// The rows' geometry: the identity chip at the left of its own row, at least its minimum, with its avatar and chevron
    /// whole and inside the row; Commit 8 px below it across the whole row, 32 px high, inside the window.
    /// </summary>
    private static void Fits(MainWindow window, Views.ComposerView view, string where)
    {
        var button = view.FindControl<Button>("CommitButton")!;
        var chip = view.FindControl<Button>("IdentityChip")!;
        var row = (Control)button.Parent!;
        var avatar = chip.GetVisualDescendants().OfType<Border>().FirstOrDefault(border => border.Width == 20);
        var chevron = chip.GetVisualDescendants().OfType<Icon>().FirstOrDefault();
        Point At(Visual visual) => visual.TranslatePoint(default, row) ?? new Point(double.NaN, double.NaN);
        var chipAt = At(chip);
        var buttonAt = At(button);
        var whole = avatar != null && chevron != null && At(avatar).X >= chipAt.X - 0.5 && chevron.Bounds.Width > 0 &&
                    At(chevron).X + chevron.Bounds.Width <= chipAt.X + chip.Bounds.Width + 0.5;
        var buttonRight = button.TranslatePoint(new Point(button.Bounds.Width, button.Bounds.Height), window);
        var ok = Math.Abs(chipAt.X) < 0.5 && chip.Bounds.Width >= chip.MinWidth - 0.5 && chipAt.X + chip.Bounds.Width <= row.Bounds.Width + 0.5 &&
                 whole && Math.Abs(buttonAt.X) < 0.5 && Math.Abs(button.Bounds.Width - row.Bounds.Width) < 0.5 &&
                 Math.Abs(button.Bounds.Height - 32) < 0.5 && Math.Abs(buttonAt.Y - (chipAt.Y + chip.Bounds.Height + 8)) < 0.5 &&
                 buttonRight is { } corner && corner.X <= window.Bounds.Width + 0.5 && corner.Y <= window.Bounds.Height + 0.5;
        if (!ok)
            Console.WriteLine($"      row {row.Bounds.Width:0.#}; chip at {chipAt} {chip.Bounds.Size} (min {chip.MinWidth}); avatar/chevron whole {whole}; " +
                              $"button at {buttonAt} {button.Bounds.Size}, corner {buttonRight} in {window.Bounds.Size}");
        Check($"the identity row and the full-width Commit fit {where}", ok);
    }

    /// <summary>A text block whose text did not fit and shows an ellipsis.</summary>
    private static bool Trimmed(TextBlock? text) => text == null || text.TextLayout.TextLines.Any(line => line.HasCollapsed);

    private static void Resize(MainWindow window, int width, int height, double sidebar)
    {
        window.Width = width;
        window.Height = height;
        window.Root.ColumnDefinitions[0].Width = new GridLength(sidebar);
        Pump(() => window.Bounds.Width == width && window.Bounds.Height == height, 2_000);
        Pump(() => false, 150);
    }

    private static void Open(MainWindow window, string path, int staged)
    {
        window.Controller.Open(path);
        Pump(() => PathKeys.Same(window.Controller.Session?.CheckoutPath, path) && !window.Shell.Operations.IsBusy &&
                   window.Shell.Changes.Staged.Count == staged && window.Shell.Composer.HasIdentity, 30_000);
        if (window.Controller.View != Workspace.Workflow.WorkspaceView.Changes)
            window.SelectView(Workspace.Workflow.WorkspaceView.Changes);
        Pump(() => window.Sidebar.Composer.IsEffectivelyVisible, 5_000);
        Pump(() => false, 150);
    }

    private static void Stage(string checkout, string file)
    {
        var path = Path.Combine(checkout, file);
        Directory.CreateDirectory(Path.GetDirectoryName(path)!);
        File.WriteAllText(path, $"{file}\n");
        Git(checkout, "add", "--", file);
    }

    private static void Git(string directory, params string[] args)
    {
        var (code, error) = Run(directory, args);
        if (code != 0)
            throw new InvalidOperationException($"git {string.Join(' ', args)} failed: {error}");
    }

    private static void TryGit(string directory, params string[] args) => Run(directory, args);

    /// <summary>Git with this process's environment (the Changes fixture's private configuration).</summary>
    private static (int Code, string Error) Run(string directory, string[] args)
    {
        var info = new ProcessStartInfo(GitRepository.FindGit() ?? "git")
        {
            WorkingDirectory = directory, UseShellExecute = false, CreateNoWindow = true,
            RedirectStandardOutput = true, RedirectStandardError = true
        };
        foreach (var argument in args)
            info.ArgumentList.Add(argument);
        using var process = Process.Start(info)!;
        var output = process.StandardOutput.ReadToEndAsync();
        var error = process.StandardError.ReadToEnd();
        process.WaitForExit();
        _ = output.Result;
        return (process.ExitCode, error);
    }

    private static void Check(string name, bool passed)
    {
        Console.WriteLine($"{(passed ? "PASS" : "FAIL")}  {name}");
        if (!passed)
            _failures++;
    }

    private static void Pump(Func<bool> done, int timeoutMs) => ChangesShots.Pump(done, timeoutMs);
}
