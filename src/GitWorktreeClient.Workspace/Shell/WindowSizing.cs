namespace GitWorktreeClient.Workspace.Shell;

/// <summary>A window's placement in device-independent pixels.</summary>
public readonly record struct WindowFit(double MinWidth, double MinHeight, double Width, double Height, double X, double Y);

/// <summary>
/// Fits the window to the working area of the screen it opens on (QA Linux D11: at scale 2.0 on a 1920×1080 screen
/// the 1040×608 minimum needed 2080×1216 pixels, so the sync button, Settings and Commit were off-screen). The design
/// minimum applies where the screen has room for it; on a smaller working area the minimum and the size shrink to it
/// and the window moves inside it. All values in device-independent pixels.
/// </summary>
public static class WindowSizing
{
    public const double MinimumWidth = 1040;
    public const double MinimumHeight = 608;

    public static WindowFit Fit(double width, double height, double x, double y,
        double workX, double workY, double workWidth, double workHeight)
    {
        if (workWidth <= 0 || workHeight <= 0)
            return new WindowFit(MinimumWidth, MinimumHeight, Math.Max(width, MinimumWidth), Math.Max(height, MinimumHeight), x, y);
        var minWidth = Math.Min(MinimumWidth, workWidth);
        var minHeight = Math.Min(MinimumHeight, workHeight);
        var fittedWidth = Math.Clamp(width, minWidth, workWidth);
        var fittedHeight = Math.Clamp(height, minHeight, workHeight);
        var fittedX = Math.Clamp(x, workX, workX + workWidth - fittedWidth);
        var fittedY = Math.Clamp(y, workY, workY + workHeight - fittedHeight);
        return new WindowFit(minWidth, minHeight, fittedWidth, fittedHeight, fittedX, fittedY);
    }
}
