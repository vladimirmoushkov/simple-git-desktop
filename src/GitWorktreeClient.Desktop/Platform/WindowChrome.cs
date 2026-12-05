using GitWorktreeClient.Workspace.Platform;

namespace GitWorktreeClient.Desktop.Platform;

/// <summary>Title-row chrome placement per OS (docs/DESIGN.md, "Title").</summary>
internal sealed class WindowChrome : IWindowChrome
{
    public static WindowChrome Current { get; } = new();

    private WindowChrome()
    {
        if (OperatingSystem.IsMacOS())
        {
            Kind = ChromeKind.NativeLeft;
            LeadingInset = 78;
        }
        else if (OperatingSystem.IsWindows())
            Kind = ChromeKind.CustomRight;
        else
            // Linux: client-side decorations depend on the window manager; the system frame is the default.
            Kind = Environment.GetEnvironmentVariable("GWC_LINUX_CSD") == "1" ? ChromeKind.CustomRight : ChromeKind.SystemFrame;
    }

    public ChromeKind Kind { get; }
    public double LeadingInset { get; }
}
