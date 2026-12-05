using Avalonia.Controls;
using Avalonia.Input.Platform;
using Avalonia.Threading;
using GitWorktreeClient.Workspace.Platform;

namespace GitWorktreeClient.Desktop.Platform;

/// <summary>Copies text through the window's clipboard (Win32, NSPasteboard or X11/Wayland selection).</summary>
public sealed class AvaloniaClipboardService(Func<TopLevel?> top) : IClipboardService
{
    public async Task SetTextAsync(string text)
    {
        // The clipboard belongs to the UI thread on every platform.
        await Dispatcher.UIThread.InvokeAsync(async () =>
        {
            var clipboard = top()?.Clipboard ?? throw new InvalidOperationException("The clipboard is not available.");
            await clipboard.SetTextAsync(text);
        });
    }
}
