using Avalonia;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Controls.Chrome;
using Avalonia.Input;
using Avalonia.LogicalTree;
using Avalonia.Media;
using SimpleGit.Workspace.Platform;

namespace SimpleGit.Desktop.Platform;

/// <summary>The title-row elements the chrome adapter wires up.</summary>
/// <param name="TitleBar">The title background (level 1 surface behind the chips).</param>
/// <param name="DragRegion">The empty area between the branch chip and the sync button; never narrower than 32 px.</param>
/// <param name="CaptionButtons">The panel holding minimize, maximize and close (hidden where the OS draws them).</param>
/// <param name="LeadingElement">The first title element (the repository chip); inset after the macOS traffic lights.</param>
/// <param name="AppIcon">The app icon across the title and status rows; hidden where the traffic lights take its corner.</param>
/// <param name="StatusLeading">The status row's first element (the path); without the app icon it starts under the chip.</param>
public sealed record ChromeParts(Control TitleBar, Control DragRegion, Control? CaptionButtons, Button? Minimize, Button? Maximize,
    Button? Close, Control LeadingElement, Control? AppIcon = null, Control? StatusLeading = null);

/// <summary>
/// Window chrome per OS (docs/DESIGN.md, "Title"):
/// <list type="bullet">
/// <item>Windows: our own 46 × 44 caption buttons. Their decoration roles give OS non-client hit-testing, so snap layouts
/// on maximize, title-bar dragging and double-click maximize all come from Windows itself.</item>
/// <item>macOS: native traffic lights at the left, title content inset after them, no custom buttons.</item>
/// <item>Linux: the system frame, unless SIMPLE_GIT_DESKTOP_LINUX_CSD=1 asks for client decorations (then custom buttons, a manual move
/// drag and double-click maximize).</item>
/// </list>
/// </summary>
public static class WindowChromeAdapter
{
    private const double TitleHeight = 44;
    private static readonly Geometry MaximizeGlyph = Geometry.Parse("M0.5,0.5 H9.5 V9.5 H0.5 Z");
    // Restore: a front square at the lower left and the outline of the one behind it at the upper right.
    private static readonly Geometry RestoreGlyph = Geometry.Parse("M0.5,2.5 H7.5 V9.5 H0.5 Z M2.5,2.5 V0.5 H9.5 V7.5 H7.5");

    public static void Apply(Window window, ChromeParts parts) => Apply(window, parts, WindowChrome.Current);

    public static void Apply(Window window, ChromeParts parts, IWindowChrome chrome)
    {
        if (chrome.Kind == ChromeKind.SystemFrame)
        {
            if (parts.CaptionButtons != null)
                parts.CaptionButtons.IsVisible = false;
            return;
        }

        window.ExtendClientAreaToDecorationsHint = true;
        window.ExtendClientAreaTitleBarHeightHint = double.IsNaN(parts.TitleBar.Height) ? TitleHeight : parts.TitleBar.Height;

        if (chrome.Kind == ChromeKind.NativeLeft)
        {
            // macOS: the OS draws the traffic lights; the repository chip starts after them.
            window.WindowDecorations = WindowDecorations.Full;
            if (parts.CaptionButtons != null)
                parts.CaptionButtons.IsVisible = false;
            var margin = parts.LeadingElement.Margin;
            parts.LeadingElement.Margin = new Thickness(chrome.LeadingInset, margin.Top, margin.Right, margin.Bottom);
            // The traffic lights sit where the app icon would (a Mac window shows no app icon; the Dock does), so the
            // icon goes and the path keeps its place under the repository chip.
            if (parts.AppIcon != null)
                parts.AppIcon.IsVisible = false;
            if (parts.StatusLeading is { } status)
                status.Margin = new Thickness(chrome.LeadingInset + status.Margin.Left - margin.Left, status.Margin.Top,
                    status.Margin.Right, status.Margin.Bottom);
            MarkTitleBar(parts);
            // Unverified (no Mac available): whether the title-bar role already gives the system double-click (zoom or
            // minimize per the user's Dock setting). This handler covers the common "zoom" setting if it does not.
            parts.DragRegion.DoubleTapped += (_, _) => ToggleMaximize(window);
            return;
        }

        // Custom caption buttons at the right (Windows; Linux with client decorations).
        window.WindowDecorations = WindowDecorations.BorderOnly;
        WireCaptionButtons(window, parts);
        if (OperatingSystem.IsWindows())
        {
            if (parts.Minimize != null)
                WindowDecorationProperties.SetElementRole(parts.Minimize, WindowDecorationsElementRole.MinimizeButton);
            if (parts.Maximize != null)
                WindowDecorationProperties.SetElementRole(parts.Maximize, WindowDecorationsElementRole.MaximizeButton);
            if (parts.Close != null)
                WindowDecorationProperties.SetElementRole(parts.Close, WindowDecorationsElementRole.CloseButton);
            MarkTitleBar(parts);
        }
        else
        {
            // Linux client decorations (unverified across window managers): move and maximize by hand.
            parts.DragRegion.PointerPressed += (_, e) =>
            {
                if (!e.GetCurrentPoint(parts.DragRegion).Properties.IsLeftButtonPressed)
                    return;
                if (e.ClickCount == 2)
                    ToggleMaximize(window);
                else
                    window.BeginMoveDrag(e);
                e.Handled = true;
            };
        }
    }

    private static void MarkTitleBar(ChromeParts parts)
    {
        WindowDecorationProperties.SetElementRole(parts.DragRegion, WindowDecorationsElementRole.TitleBar);
        WindowDecorationProperties.SetElementRole(parts.TitleBar, WindowDecorationsElementRole.TitleBar);
    }

    private static void WireCaptionButtons(Window window, ChromeParts parts)
    {
        if (parts.CaptionButtons != null)
            parts.CaptionButtons.IsVisible = true;
        if (parts.Minimize != null)
            parts.Minimize.Click += (_, _) => window.WindowState = WindowState.Minimized;
        if (parts.Close != null)
            parts.Close.Click += (_, _) => window.Close();
        if (parts.Maximize is not { } maximize)
            return;
        maximize.Click += (_, _) => ToggleMaximize(window);
        var glyph = maximize.Content as Avalonia.Controls.Shapes.Path ?? maximize.GetLogicalDescendants().OfType<Avalonia.Controls.Shapes.Path>().FirstOrDefault();
        void Sync()
        {
            var maximized = window.WindowState == WindowState.Maximized;
            var name = maximized ? "Restore" : "Maximize";
            ToolTip.SetTip(maximize, name);
            AutomationProperties.SetName(maximize, name);
            if (glyph != null)
                glyph.Data = maximized ? RestoreGlyph : MaximizeGlyph;
        }
        window.PropertyChanged += (_, e) =>
        {
            if (e.Property == Window.WindowStateProperty)
                Sync();
        };
        Sync();
    }

    private static void ToggleMaximize(Window window)
    {
        if (window.CanMaximize)
            window.WindowState = window.WindowState == WindowState.Maximized ? WindowState.Normal : WindowState.Maximized;
    }
}
