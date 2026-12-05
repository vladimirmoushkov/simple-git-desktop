using Avalonia;
using GitWorktreeClient.Workspace.Diagnostics;

namespace GitWorktreeClient.Desktop.Platform;

/// <summary>The OS-specific <see cref="AppBuilder"/> options, so Program.cs stays platform-neutral.</summary>
public static class PlatformBootstrap
{
    /// <summary>
    /// Diagnostics only: GWC_RENDER=software (Linux X11 software rendering) and on Windows
    /// GWC_RENDER=software|angle|wgl|vulkan, GWC_COMPOSITION=winui|dcomp|lowlatency|redirection. When tracing on Windows
    /// without overrides, the graphics adapters ANGLE/D3D11 is offered are recorded.
    /// </summary>
    public static AppBuilder Configure(AppBuilder builder)
    {
        if (OperatingSystem.IsLinux() && Environment.GetEnvironmentVariable("GWC_RENDER") == "software")
            builder = builder.With(new X11PlatformOptions { RenderingMode = [X11RenderingMode.Software] });
        if (!OperatingSystem.IsWindows())
            return builder;

        if (Environment.GetEnvironmentVariable("GWC_RENDER") is { Length: > 0 } ||
            Environment.GetEnvironmentVariable("GWC_COMPOSITION") is { Length: > 0 })
        {
            var options = new Win32PlatformOptions();
            switch (Environment.GetEnvironmentVariable("GWC_RENDER"))
            {
                case "software": options.RenderingMode = [Win32RenderingMode.Software]; break;
                case "angle": options.RenderingMode = [Win32RenderingMode.AngleEgl]; break;
                case "wgl": options.RenderingMode = [Win32RenderingMode.Wgl]; break;
                case "vulkan": options.RenderingMode = [Win32RenderingMode.Vulkan]; break;
            }
            switch (Environment.GetEnvironmentVariable("GWC_COMPOSITION"))
            {
                case "winui": options.CompositionMode = [Win32CompositionMode.WinUIComposition]; break;
                case "dcomp": options.CompositionMode = [Win32CompositionMode.DirectComposition]; break;
                case "lowlatency": options.CompositionMode = [Win32CompositionMode.LowLatencyDxgiSwapChain]; break;
                case "redirection": options.CompositionMode = [Win32CompositionMode.RedirectionSurface]; break;
            }
            return builder.With(options);
        }

        if (PerfTrace.Enabled)
        {
            return builder.With(new Win32PlatformOptions
            {
                GraphicsAdapterSelectionCallback = adapters =>
                {
                    PerfTrace.Write("adapters", w =>
                    {
                        w.WriteStartArray("names");
                        foreach (var adapter in adapters)
                            w.WriteStringValue(adapter.Description);
                        w.WriteEndArray();
                    });
                    return 0;
                }
            });
        }
        return builder;
    }
}
