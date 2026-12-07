using System.Diagnostics;
using Avalonia;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Headless;
using Avalonia.Input;
using Avalonia.VisualTree;
using GitWorktreeClient.Workspace.Header;
using GitWorktreeClient.Workspace.Settings;
using GitWorktreeClient.Workspace.Shell;

namespace GitWorktreeClient.Desktop.Shots;

/// <summary>
/// Part of <c>--selfcheck --area header</c>: the sync button's commits card in the real window, driven by pointer and
/// key input on <see cref="SyncFixture"/> (a disposable repository with a bare remote): it opens after resting 350 ms on
/// the primary segment or 600 ms of keyboard focus, stays open over the card, closes 150 ms after the pointer left both,
/// on Escape, on a click elsewhere and on a click on the segment (whose verb still runs), never together with the menu;
/// it does not take focus, sits under the sync group with the right edges aligned, reopens without reading again, and
/// shows the right texts for commits to push, to pull, both, up to date and a branch without an upstream.
/// Returns the number of failed checks.
/// </summary>
internal static class SyncCardCheck
{
    private static int _failures;

    /// <param name="returnTo">The checkout the window opens again afterwards (before the fixture is deleted).</param>
    public static int Run(MainWindow window, string returnTo)
    {
        _failures = 0;
        using var fixture = SyncFixture.Create();
        var shell = window.Shell;
        var card = shell.Title.SyncCard;
        var title = window.TitleBar;
        var button = title.SyncButton;

        // ---- commits to push: timing, placement, focus, texts, summary
        Open(window, fixture.Ahead, SyncVerb.Push);
        Rest(window);
        var clock = Stopwatch.StartNew();
        window.MouseMove(Centre(window, button));
        Pump(() => card.IsOpen, 2_000);
        var opened = clock.ElapsedMilliseconds;
        Check($"resting on the primary segment opens the card after 350 ms (here {opened} ms)", card.IsOpen && opened >= 340 && opened < 1_500);
        Loaded(card);
        var content = title.SyncCardContent!;
        var presenter = content.FindAncestorOfType<FlyoutPresenter>();
        var group = title.FindControl<StackPanel>("SyncGroup")!;
        var groupRight = group.TranslatePoint(new Point(group.Bounds.Width, group.Bounds.Height), window);
        var cardOrigin = presenter?.TranslatePoint(default, window);
        Check("the card is open in its flyout, 440 px wide", title.SyncCardFlyout?.IsOpen == true && presenter != null &&
            Math.Abs(presenter.Bounds.Width - Views.TitleBar.CardWidth) < 0.5);
        if (presenter != null && groupRight is { } right && cardOrigin is { } origin)
        {
            var aligned = Math.Abs(origin.X + presenter.Bounds.Width - right.X) < 1 && origin.Y >= right.Y;
            if (!aligned)
                Console.WriteLine($"      card {origin.X:0.#}..{origin.X + presenter.Bounds.Width:0.#} from y {origin.Y:0.#}; group right {right.X:0.#}, bottom {right.Y:0.#}");
            Check("the card opens under the sync group with the right edges aligned", aligned);
        }
        var focusedNow = window.FocusManager?.GetFocusedElement() as Visual;
        Check("the card is not focusable and did not take focus", !content.Focusable && presenter?.Focusable == false &&
            (focusedNow == null || focusedNow.FindAncestorOfType<Views.SyncCard>() == null && focusedNow.FindAncestorOfType<FlyoutPresenter>() == null));
        var push = card.Content.Sections.SingleOrDefault();
        Check("commits to push: “2 commits to push to origin/feature/redirect-cleanup”",
            push?.Header == "2 commits to push to origin/feature/redirect-cleanup");
        Check("two rows: the subject, then the 7-character ID and the age, no author", push?.Rows is { Count: 2 } rows &&
            // The fixture dates this commit 40 minutes before it was built (a few minutes ago on a busy machine).
            rows[0] is { Kind: SyncCardRowKind.Commit, Text: "Name the redirect rules", Author: null, ShortId.Length: 7 } first &&
            System.Text.RegularExpressions.Regex.Match(first.Age ?? "", @"^(\d+) min$") is { Success: true } age &&
            int.Parse(age.Groups[1].Value, System.Globalization.CultureInfo.InvariantCulture) is >= 40 and <= 59 &&
            rows[1] is { Text: "Trim the redirect table", Age: "3 h" });
        var shown = content.GetVisualDescendants().OfType<TextBlock>().Where(text => text.IsEffectivelyVisible).Select(text => text.Text).ToList();
        var names = content.GetVisualDescendants().OfType<Controls.MiddleTrimmedText>().Where(text => text.IsEffectivelyVisible).ToList();
        // The upstream's name trims in the middle when the line is too short for it, and never runs past the card.
        Check("the rendered card shows the header, the subjects and the captions", shown.Contains(push?.Lead) &&
            names.Any(name => name.Text == "origin/feature/redirect-cleanup" &&
                              name.TranslatePoint(new Point(name.Bounds.Width, 0), content)?.X <= content.Bounds.Width - 11.5) &&
            shown.Contains("Name the redirect rules") && shown.Contains(" · 3 h") && shown.Contains(push?.Rows[0].ShortId));
        Check("the primary segment has no tooltip; its help text summarizes the card", ToolTip.GetTip(button) == null &&
            AutomationProperties.GetHelpText(button) == "2 commits to push to origin/feature/redirect-cleanup");

        // Over the card it stays; leaving both closes it 150 ms later.
        var overCard = false;
        EventHandler<PointerEventArgs> entered = (_, _) => overCard = true;
        content.PointerEntered += entered;
        // A spot with no text under it (the card's left padding): the whole card holds the pointer, not only its text.
        var target = content.TranslatePoint(new Point(4, content.Bounds.Height / 2), window) ?? Centre(window, content);
        window.MouseMove(target);
        Pump(() => false, 500);
        content.PointerEntered -= entered;
        if (!card.IsOpen)
            Console.WriteLine($"      pointer at {target}; the card {(overCard ? "saw" : "did not see")} it; card at " +
                              $"{content.TranslatePoint(default, window)} size {content.Bounds.Size}; window {window.Bounds.Size}");
        Check("the card stays open while the pointer is over it, also where it has no text", card.IsOpen && overCard);
        clock.Restart();
        Rest(window);
        Pump(() => !card.IsOpen, 2_000);
        var closed = clock.ElapsedMilliseconds;
        Check($"leaving the segment and the card closes it 150 ms later (here {closed} ms)", !card.IsOpen && closed >= 140 && closed < 1_000 &&
            title.SyncCardFlyout?.IsOpen == false);

        // Reopening over the unchanged branch reads nothing again.
        var reads = card.Reads.RangeReads;
        window.MouseMove(Centre(window, button));
        Pump(() => card.IsOpen, 2_000);
        Loaded(card);
        Check($"reopening over an unchanged branch reads no commits again ({card.Reads.RangeReads - reads} reads)",
            card.IsOpen && card.Reads.RangeReads == reads);

        // Escape closes it; it stays closed until the pointer leaves and comes back.
        Press(window, Key.Escape);
        Check("Escape closes the card", !card.IsOpen);
        Pump(() => false, 600);
        Check("after Escape it does not reopen while the pointer stays", !card.IsOpen);
        Rest(window);
        window.MouseMove(Centre(window, button));
        Pump(() => card.IsOpen, 2_000);
        Check("it reopens when the pointer comes back", card.IsOpen);

        // A click elsewhere closes it, and the click still lands.
        Click(window, window.HistoryTab);
        Pump(() => window.Controller.View == Workspace.Workflow.WorkspaceView.History, 5_000);
        Check("a click elsewhere closes the card and still does its job (the History tab opens History)", !card.IsOpen &&
            window.Controller.View == Workspace.Workflow.WorkspaceView.History);
        Click(window, window.ChangesTab);
        Pump(() => window.Controller.View == Workspace.Workflow.WorkspaceView.Changes, 5_000);
        var message = window.Sidebar.Composer.MessageBox;

        // Never together with the menu.
        window.MouseMove(Centre(window, button));
        Pump(() => card.IsOpen, 2_000);
        title.ShowSyncMenu();
        Pump(() => title.SyncMenu?.IsOpen == true, 2_000);
        Check("opening the menu closes the card", title.SyncMenu?.IsOpen == true && !card.IsOpen);
        Rest(window);
        window.MouseMove(Centre(window, button));
        Pump(() => false, 700);
        Check("the card does not open while the menu is open", !card.IsOpen);
        title.SyncMenu?.Hide();
        Pump(() => title.SyncMenu?.IsOpen == false, 2_000);
        Pump(() => false, 800);
        Check("the menu handing focus back to the segment does not open the card", !card.IsOpen);
        Rest(window);

        // Keyboard focus for 600 ms opens it; focus leaving closes it.
        message.Focus(NavigationMethod.Tab);
        Pump(() => false, 50);
        clock.Restart();
        button.Focus(NavigationMethod.Tab);
        Pump(() => card.IsOpen, 2_000);
        var focusOpened = clock.ElapsedMilliseconds;
        Check($"keyboard focus on the segment opens the card after 600 ms (here {focusOpened} ms)", card.IsOpen && focusOpened >= 590 &&
            focusOpened < 2_000 && button.IsFocused);
        Pump(() => false, 400);
        Check("it stays open while focus stays", card.IsOpen);
        message.Focus(NavigationMethod.Tab);
        Pump(() => !card.IsOpen, 2_000);
        Check("focus leaving the segment closes it", !card.IsOpen);

        // ---- each state's texts
        Open(window, fixture.Behind, SyncVerb.Pull);
        var behind = Hover(window, card);
        Check("commits to pull: “3 commits on origin/feature/search-index”, the author named in each row",
            behind.Sections.SingleOrDefault() is { Icon: "IconArrowDown", Header: "3 commits on origin/feature/search-index" } pull &&
            pull.Rows.Count == 3 && pull.Rows.All(row => row.AuthorPart == "Mira Okafor · ") && pull.Rows[0].Text == "Drop the stale search cache");
        Check("its help text: “3 commits to pull from origin/feature/search-index”",
            AutomationProperties.GetHelpText(button) == "3 commits to pull from origin/feature/search-index");

        Open(window, fixture.Diverged, SyncVerb.Resolve);
        var diverged = Hover(window, card);
        Check("diverged: to pull first, then to push, and what to do", diverged.Sections.Select(section => section.Header).SequenceEqual(
                ["3 commits on origin/release/2.4", "2 commits to push to origin/release/2.4"]) &&
            diverged.Footer == SyncCardRules.DivergedAdvice && title.SyncCardContent!.FindControl<TextBlock>("Footer")?.IsEffectivelyVisible == true);
        Check("its help text: “2 commits to push, 3 to pull from origin/release/2.4”",
            AutomationProperties.GetHelpText(button) == "2 commits to push, 3 to pull from origin/release/2.4");

        Open(window, fixture.Many, SyncVerb.Push);
        var many = Hover(window, card);
        Check("more than six: six rows and “and 3 more”", many.Sections.SingleOrDefault() is { } nine && nine.Header == "9 commits to push to origin/feature/bulk-import" &&
            nine.Rows.Count(row => row.IsCommit) == 6 && nine.Rows[^1] is { Kind: SyncCardRowKind.More, Text: "and 3 more" });

        Open(window, fixture.Publish, SyncVerb.Publish);
        var publish = Hover(window, card);
        Check("no upstream: “3 commits not on any remote”, and the verb stays Publish",
            publish.Sections.SingleOrDefault()?.Header == "3 commits not on any remote" && shell.Title.Sync.Label == "Publish");

        // Level with its upstream: the verb is Fetch, not Pull, beside "Up to date".
        Open(window, fixture.Main, SyncVerb.Fetch);
        var upToDate = Hover(window, card);
        // The fixture's last fetch is dated 12 minutes before it was built (a few minutes ago now).
        var minutes = System.Text.RegularExpressions.Regex.Match(upToDate.Detail ?? "", @"^Fetched (\d+) min ago$");
        Check($"up to date: “Up to date with origin/main” and when it last fetched ({upToDate.Detail})",
            upToDate is { Line: "Up to date with origin/main", Sections.Count: 0 } && minutes.Success &&
            int.Parse(minutes.Groups[1].Value, System.Globalization.CultureInfo.InvariantCulture) is >= 12 and <= 30);

        // A click on the segment closes the card and still runs the verb (Fetch: nothing new on the remote).
        var notice = shell.Operations.Notice;
        Click(window, button);
        Check("a click on the segment closes the card", !card.IsOpen);
        Pump(() => !shell.Operations.IsBusy && shell.Operations.Notice != notice, 30_000);
        Check($"and its verb still runs (notice: {shell.Operations.Notice})", shell.Operations.Notice == "Fetch completed");
        Pump(() => false, 800);
        Check("after the click it stays closed while the pointer stays", !card.IsOpen);
        Rest(window);

        // At the minimum window the card keeps its width and stays inside the window, right edges aligned.
        window.Width = 1040;
        window.Height = 608;
        Pump(() => window.Bounds.Width == 1040 && window.Bounds.Height == 608, 2_000);
        Open(window, fixture.Diverged, SyncVerb.Resolve);
        Hover(window, card);
        var small = title.SyncCardContent!.FindAncestorOfType<FlyoutPresenter>();
        var smallOrigin = small?.TranslatePoint(default, window);
        var smallGroup = group.TranslatePoint(new Point(group.Bounds.Width, 0), window);
        var inside = small != null && smallOrigin is { } at && smallGroup is { } edge && at.X >= 0 &&
                     at.X + small.Bounds.Width <= window.Bounds.Width + 0.5 && Math.Abs(at.X + small.Bounds.Width - edge.X) < 1 &&
                     at.Y + small.Bounds.Height <= window.Bounds.Height + 0.5;
        if (!inside)
            Console.WriteLine($"      card at {smallOrigin} size {small?.Bounds.Size}; group right {smallGroup}; window {window.Bounds.Size}");
        Check($"at 1040×608 the card is {small?.Bounds.Width:0} px wide and inside the window, right edges aligned",
            inside && Math.Abs(small!.Bounds.Width - Views.TitleBar.CardWidth) < 0.5);
        Rest(window);
        Pump(() => !card.IsOpen, 2_000);
        window.Width = 1270;
        window.Height = 810;
        Pump(() => window.Bounds.Width == 1270, 2_000);

        // Back to the header fixture's checkout for the remaining header checks, before this fixture is deleted.
        window.Controller.Open(returnTo);
        Pump(() => PathKeys.Same(window.Controller.Session?.CheckoutPath, returnTo) && !shell.Operations.IsBusy, 30_000);
        Pump(() => false, 200);
        Console.WriteLine(_failures == 0 ? "All commits card checks passed." : $"{_failures} commits card check(s) failed.");
        return _failures;
    }

    private static void Open(MainWindow window, string path, SyncVerb verb)
    {
        Rest(window);
        window.Controller.Open(path);
        Pump(() => window.Controller.Session is { } session && PathKeys.Same(session.CheckoutPath, path) &&
                   window.Shell.Title.Remotes != null && !window.Shell.Operations.IsBusy && window.Shell.Title.Sync.Verb == verb, 30_000);
        Pump(() => false, 150);
        Check($"{Path.GetFileName(path)} opens with {verb}", window.Shell.Title.Sync.Verb == verb);
    }

    /// <summary>Rests on the segment until the card is open with its commits, and returns what it shows.</summary>
    private static SyncCardContent Hover(MainWindow window, SyncCardViewModel card)
    {
        Rest(window);
        window.MouseMove(Centre(window, window.TitleBar.SyncButton));
        Pump(() => card.IsOpen, 2_000);
        Loaded(card);
        return card.Content;
    }

    private static void Loaded(SyncCardViewModel card) =>
        Pump(() => card.IsOpen && !card.IsReading && card.Content.Sections.All(section => section.Rows.All(row => row.Kind != SyncCardRowKind.Blank)) &&
                   card.Content.Detail != "", 30_000);

    /// <summary>The pointer rests on the title's drag region, away from the sync button.</summary>
    private static void Rest(MainWindow window)
    {
        var chips = window.TitleBar.FindControl<Controls.ShrinkPanel>("Chips")!;
        var point = chips.TranslatePoint(new Point(chips.Bounds.Width + 16, 22), window) ?? new Point(700, 22);
        window.MouseMove(point);
        Pump(() => false, 30);
    }

    private static Point Centre(Window window, Control control) =>
        control.TranslatePoint(new Point(control.Bounds.Width / 2, control.Bounds.Height / 2), window) ?? default;

    private static void Click(Window window, Control control)
    {
        var point = Centre(window, control);
        window.MouseMove(point);
        window.MouseDown(point, MouseButton.Left);
        window.MouseUp(point, MouseButton.Left);
        Pump(() => false, 60);
    }

    private static void Press(Window window, Key key)
    {
        window.KeyPress(key, RawInputModifiers.None, PhysicalKey.None, null);
        window.KeyRelease(key, RawInputModifiers.None, PhysicalKey.None, null);
        Pump(() => false, 40);
    }

    private static void Check(string name, bool passed)
    {
        Console.WriteLine($"{(passed ? "PASS" : "FAIL")}  {name}");
        if (!passed)
            _failures++;
    }

    private static void Pump(Func<bool> done, int timeoutMs) => HeaderShots.Pump(done, timeoutMs);
}
