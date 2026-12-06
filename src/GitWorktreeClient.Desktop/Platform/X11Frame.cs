using System.Runtime.InteropServices;

namespace GitWorktreeClient.Desktop.Platform;

/// <summary>
/// Linux only: the size of the frame the window manager draws around a window (title bar and borders), read from the
/// window's <c>_NET_FRAME_EXTENTS</c> property. The framework reports the frame size only after a resize, which is
/// too late for fitting a window to the screen when it opens, so the property is read directly. Read-only: one
/// short-lived connection to the X server, no events, nothing written.
/// </summary>
internal static class X11Frame
{
    private const string LibX11 = "libX11.so.6";

    /// <summary>The frame's left, right, top and bottom thickness in pixels, or null when it is not known (yet).</summary>
    public static (int Left, int Right, int Top, int Bottom)? Extents(IntPtr window)
    {
        if (!OperatingSystem.IsLinux() || window == IntPtr.Zero)
            return null;
        try
        {
            var display = XOpenDisplay(IntPtr.Zero);
            if (display == IntPtr.Zero)
                return null;
            try
            {
                var property = XInternAtom(display, "_NET_FRAME_EXTENTS", true);
                if (property == IntPtr.Zero)
                    return null;
                // Four CARDINAL values; Xlib hands 32-bit items back as C longs.
                if (XGetWindowProperty(display, window, property, IntPtr.Zero, new IntPtr(4), false, IntPtr.Zero,
                        out _, out var format, out var count, out _, out var data) != 0 || data == IntPtr.Zero)
                    return null;
                try
                {
                    if (format != 32 || count.ToInt64() != 4)
                        return null;
                    var size = IntPtr.Size;
                    return ((int)Marshal.ReadIntPtr(data, 0), (int)Marshal.ReadIntPtr(data, size),
                        (int)Marshal.ReadIntPtr(data, 2 * size), (int)Marshal.ReadIntPtr(data, 3 * size));
                }
                finally
                {
                    XFree(data);
                }
            }
            finally
            {
                XCloseDisplay(display);
            }
        }
        catch (Exception ex) when (ex is DllNotFoundException or EntryPointNotFoundException)
        {
            return null;
        }
    }

    [DllImport(LibX11)]
    private static extern IntPtr XOpenDisplay(IntPtr name);

    [DllImport(LibX11)]
    private static extern int XCloseDisplay(IntPtr display);

    [DllImport(LibX11)]
    private static extern IntPtr XInternAtom(IntPtr display, [MarshalAs(UnmanagedType.LPStr)] string name, [MarshalAs(UnmanagedType.Bool)] bool onlyIfExists);

    [DllImport(LibX11)]
    private static extern int XGetWindowProperty(IntPtr display, IntPtr window, IntPtr property, IntPtr offset, IntPtr length,
        [MarshalAs(UnmanagedType.Bool)] bool delete, IntPtr requestedType, out IntPtr actualType, out int actualFormat,
        out IntPtr itemCount, out IntPtr bytesAfter, out IntPtr data);

    [DllImport(LibX11)]
    private static extern int XFree(IntPtr data);
}
