using System.Runtime.InteropServices;
using Avalonia;
using Avalonia.Controls;

namespace GitWorktreeClient.Desktop.Bench;

/// <summary>
/// Injects input through the platform's own input path so the app handles it exactly like user input:
/// Win32 window messages on Windows (posted to the window, so it works on a non-interactive desktop and
/// never moves the user's cursor), XTest on X11. Coordinates come from the target control's position.
/// </summary>
internal abstract class InputInjector
{
    public abstract string Kind { get; }

    public static InputInjector Create(Window window)
    {
        if (OperatingSystem.IsWindows() && window.TryGetPlatformHandle()?.Handle is { } hwnd && hwnd != 0)
            return new Win32Injector(window, hwnd);
        if (OperatingSystem.IsLinux() && X11Injector.TryCreate(window) is { } x11)
            return x11;
        throw new PlatformNotSupportedException("No input injection path for this platform.");
    }

    /// <summary>Clicks the center (or a relative point) of a control.</summary>
    public void Click(Control target, Point? relative = null)
    {
        var point = relative ?? new Point(target.Bounds.Width / 2, target.Bounds.Height / 2);
        Click(target, point.X, point.Y);
    }

    public abstract void Click(Control target, double x, double y);
    public abstract void Wheel(Control target, double notches, bool horizontal);

    /// <summary>Presses and releases a function key (F5 = 5) on the window.</summary>
    public abstract void FunctionKey(int number);

    private sealed class Win32Injector(Window window, nint hwnd) : InputInjector
    {
        private const uint WM_MOUSEMOVE = 0x0200, WM_LBUTTONDOWN = 0x0201, WM_LBUTTONUP = 0x0202;
        private const uint WM_MOUSEWHEEL = 0x020A, WM_MOUSEHWHEEL = 0x020E;
        private const int MK_LBUTTON = 0x0001;
        private const uint WM_KEYDOWN = 0x0100, WM_KEYUP = 0x0101;

        public override string Kind => "win32-postmessage";

        [DllImport("user32.dll")]
        private static extern bool PostMessageW(nint hwnd, uint message, nint wParam, nint lParam);

        private static nint MakeLParam(int x, int y) => (nint)((y << 16) | (x & 0xFFFF));

        private PixelPoint Client(Control target, double x, double y)
        {
            var point = target.TranslatePoint(new Point(x, y), window) ?? new Point(x, y);
            var scale = window.RenderScaling;
            return new PixelPoint((int)Math.Round(point.X * scale), (int)Math.Round(point.Y * scale));
        }

        public override void Click(Control target, double x, double y)
        {
            var client = Client(target, x, y);
            var lParam = MakeLParam(client.X, client.Y);
            PostMessageW(hwnd, WM_MOUSEMOVE, 0, lParam);
            PostMessageW(hwnd, WM_LBUTTONDOWN, MK_LBUTTON, lParam);
            PostMessageW(hwnd, WM_LBUTTONUP, 0, lParam);
        }

        public override void FunctionKey(int number)
        {
            // VK_F1 = 0x70; scan codes F1-F10 = 0x3B-0x44. lParam: repeat 1, scan code; key up adds previous-state and transition bits.
            var vk = (nint)(0x70 + number - 1);
            var scan = (0x3B + number - 1) << 16;
            PostMessageW(hwnd, WM_KEYDOWN, vk, 1 | scan);
            PostMessageW(hwnd, WM_KEYUP, vk, unchecked((nint)(0xC0000001u | (uint)scan)));
        }

        public override void Wheel(Control target, double notches, bool horizontal)
        {
            var screen = target.PointToScreen(new Point(target.Bounds.Width / 2, target.Bounds.Height / 2));
            var client = Client(target, target.Bounds.Width / 2, target.Bounds.Height / 2);
            PostMessageW(hwnd, WM_MOUSEMOVE, 0, MakeLParam(client.X, client.Y));
            var delta = (int)Math.Round(notches * 120);
            // Wheel messages carry screen coordinates.
            PostMessageW(hwnd, horizontal ? WM_MOUSEHWHEEL : WM_MOUSEWHEEL, (nint)((delta & 0xFFFF) << 16), MakeLParam(screen.X, screen.Y));
        }
    }

    private sealed class X11Injector(nint display) : InputInjector
    {
        public override string Kind => "x11-xtest";

        [DllImport("libX11.so.6")] private static extern nint XOpenDisplay(nint name);
        [DllImport("libX11.so.6")] private static extern int XFlush(nint display);
        [DllImport("libXtst.so.6")] private static extern int XTestFakeMotionEvent(nint display, int screen, int x, int y, ulong delay);
        [DllImport("libXtst.so.6")] private static extern int XTestFakeButtonEvent(nint display, uint button, bool press, ulong delay);
        [DllImport("libXtst.so.6")] private static extern int XTestFakeKeyEvent(nint display, uint keycode, bool press, ulong delay);
        [DllImport("libX11.so.6")] private static extern byte XKeysymToKeycode(nint display, ulong keysym);

        public static X11Injector? TryCreate(Window window)
        {
            try
            {
                var display = XOpenDisplay(0);
                return display == 0 ? null : new X11Injector(display);
            }
            catch (DllNotFoundException) { return null; }
            catch (EntryPointNotFoundException) { return null; }
        }

        private void Move(Control target, double x, double y)
        {
            var screen = target.PointToScreen(new Point(x, y));
            XTestFakeMotionEvent(display, -1, screen.X, screen.Y, 0);
        }

        public override void Click(Control target, double x, double y)
        {
            Move(target, x, y);
            XTestFakeButtonEvent(display, 1, true, 0);
            XTestFakeButtonEvent(display, 1, false, 0);
            XFlush(display);
        }

        public override void FunctionKey(int number)
        {
            var keycode = XKeysymToKeycode(display, 0xFFBEu + (ulong)(number - 1)); // XK_F1 = 0xFFBE
            XTestFakeKeyEvent(display, keycode, true, 0);
            XTestFakeKeyEvent(display, keycode, false, 0);
            XFlush(display);
        }

        public override void Wheel(Control target, double notches, bool horizontal)
        {
            Move(target, target.Bounds.Width / 2, target.Bounds.Height / 2);
            // X11 wheel: 4 up, 5 down, 6 left, 7 right; one click per notch.
            var button = horizontal ? (notches > 0 ? 6u : 7u) : (notches > 0 ? 4u : 5u);
            for (var count = 0; count < Math.Max(1, (int)Math.Round(Math.Abs(notches))); count++)
            {
                XTestFakeButtonEvent(display, button, true, 0);
                XTestFakeButtonEvent(display, button, false, 0);
            }
            XFlush(display);
        }
    }
}
