// Starts a program on a private desktop (never on the interactive one), drives it with posted input and saves window
// captures as PNG. For reviewing the GPUI proof of concept without showing a window.
//
//   dotnet run tools/gpui/capture.cs -- --exe <path> [--arg <a>]... [--env K=V]... [--cwd <dir>]
//       [--steps "wait 1500; shot out/a.png; click 300 22; wait 300; shot out/b.png; key F5; type abc; wheel 900 400 -3"]
//
// Coordinates are window client pixels (the PNG's pixels). Steps: wait <ms>, shot <png>, click <x> <y>,
// rclick <x> <y>, move <x> <y>, key <name> (F5, Enter, Escape, Down, Up, Tab, Home, End, PageDown, PageUp, Space,
// A-Z, 0-9, comma, period, backspace, delete; ctrl+/shift+/alt+ prefixes), type <text>, wheel <x> <y> <notches>. Exit code 0 = all shots written.
#:property AllowUnsafeBlocks=true
using System.ComponentModel;
using System.Diagnostics;
using System.IO.Compression;
using System.Runtime.InteropServices;
using System.Text;

// The app is per-monitor DPI aware: without this the client rectangle is virtualised (1270 px for a 1905 px window)
// and the shots are cropped. Shots are in physical pixels; click coordinates are too.
N.SetProcessDPIAware();
var exe = ""; var cwd = Environment.CurrentDirectory; var steps = "wait 2000; shot capture.png";
var args2 = new List<string>(); var env = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
foreach (System.Collections.DictionaryEntry e in Environment.GetEnvironmentVariables()) env[(string)e.Key] = (string)e.Value!;
for (var i = 0; i < args.Length; i++)
{
    switch (args[i])
    {
        case "--exe": exe = Path.GetFullPath(args[++i]); break;
        case "--arg": args2.Add(args[++i]); break;
        case "--cwd": cwd = Path.GetFullPath(args[++i]); break;
        case "--steps": steps = args[++i]; break;
        case "--env": var kv = args[++i]; var eq = kv.IndexOf('='); env[kv[..eq]] = kv[(eq + 1)..]; break;
        default: Console.Error.WriteLine($"unknown argument {args[i]}"); return 2;
    }
}
if (!File.Exists(exe)) { Console.Error.WriteLine($"no such program: {exe}"); return 2; }

var desktopName = $"sgd-capture-{Environment.ProcessId}-{Environment.TickCount64}";
var desktop = N.CreateDesktopW(desktopName, 0, 0, 0, 0x01FF | 0x000F0000, 0);
if (desktop == 0) throw new Win32Exception(Marshal.GetLastWin32Error(), "CreateDesktop");
var job = N.CreateJobObjectW(0, null);
var limits = new N.JOBOBJECT_EXTENDED_LIMIT_INFORMATION { Basic = { LimitFlags = 0x2000 } };
N.SetInformationJobObject(job, 9, ref limits, Marshal.SizeOf<N.JOBOBJECT_EXTENDED_LIMIT_INFORMATION>());
var failures = 0;
try
{
    var cmd = new StringBuilder(Quote(exe));
    foreach (var a in args2) cmd.Append(' ').Append(Quote(a));
    var block = new StringBuilder();
    foreach (var (k, v) in env.OrderBy(p => p.Key, StringComparer.OrdinalIgnoreCase)) block.Append(k).Append('=').Append(v).Append('\0');
    block.Append('\0');
    var deskPtr = Marshal.StringToHGlobalUni(@"WinSta0\" + desktopName);
    var envPtr = Marshal.StringToHGlobalUni(block.ToString());
    var si = new N.STARTUPINFOW { cb = Marshal.SizeOf<N.STARTUPINFOW>(), lpDesktop = deskPtr };
    if (!N.CreateProcessW(exe, cmd, 0, 0, false, 0x4 | 0x400, envPtr, cwd, ref si, out var pi))
        throw new Win32Exception(Marshal.GetLastWin32Error(), "CreateProcess");
    N.AssignProcessToJobObject(job, pi.hProcess);
    N.ResumeThread(pi.hThread);
    var started = Stopwatch.StartNew();
    Console.WriteLine($"started pid {pi.dwProcessId} on desktop {desktopName}");

    nint Window()
    {
        nint found = 0;
        N.EnumDesktopWindows(desktop, (h, _) =>
        {
            N.GetWindowThreadProcessId(h, out var pid);
            if (pid == pi.dwProcessId && N.IsWindowVisible(h) && N.GetWindow(h, 4 /* GW_OWNER */) == 0) { found = h; return false; }
            return true;
        }, 0);
        return found;
    }

    nint hwnd = 0;
    while (started.ElapsedMilliseconds < 20000 && (hwnd = Window()) == 0)
    {
        if (N.WaitForSingleObject(pi.hProcess, 0) == 0) { Console.Error.WriteLine("the program exited before showing a window"); return 1; }
        Thread.Sleep(20);
    }
    if (hwnd == 0) { Console.Error.WriteLine("no window after 20 s"); return 1; }
    Console.WriteLine($"window after {started.ElapsedMilliseconds} ms");

    foreach (var raw in steps.Split(';', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries))
    {
        var parts = raw.Split(' ', 2); var verb = parts[0]; var rest = parts.Length > 1 ? parts[1] : "";
        int[] Ints() => rest.Split(' ', StringSplitOptions.RemoveEmptyEntries).Select(int.Parse).ToArray();
        switch (verb)
        {
            case "wait": Thread.Sleep(int.Parse(rest)); break;
            case "move": { var p = Ints(); N.PostMessageW(hwnd, 0x0200, 0, P(p[0], p[1])); break; }
            case "click":
            case "rclick":
                {
                    var p = Ints(); var (down, up, mk) = verb == "click" ? (0x0201u, 0x0202u, 1) : (0x0204u, 0x0205u, 2);
                    N.PostMessageW(hwnd, 0x0200, 0, P(p[0], p[1]));
                    // The app finds what is under the pointer when it draws after a move: a click posted at once would
                    // hit what was under the old position (as no real pointer does).
                    Thread.Sleep(150);
                    N.PostMessageW(hwnd, down, mk, P(p[0], p[1]));
                    N.PostMessageW(hwnd, up, 0, P(p[0], p[1]));
                    break;
                }
            case "wheel":
                {
                    var p = Ints(); var pt = new N.POINT { X = p[0], Y = p[1] }; N.ClientToScreen(hwnd, ref pt);
                    N.PostMessageW(hwnd, 0x020A, (nint)((p[2] * 120) << 16), P(pt.X, pt.Y));
                    break;
                }
            case "key": Key(hwnd, rest); break;
            case "type": foreach (var ch in rest) N.PostMessageW(hwnd, 0x0102, ch, 1); break;
            case "shot":
                Thread.Sleep(50);
                if (Shot(hwnd, Path.GetFullPath(rest, cwd)) is { } error) { failures++; Console.Error.WriteLine($"shot {rest}: {error}"); }
                else Console.WriteLine($"wrote {rest}");
                break;
            default: Console.Error.WriteLine($"unknown step: {raw}"); failures++; break;
        }
        if (N.WaitForSingleObject(pi.hProcess, 0) == 0) { Console.Error.WriteLine($"the program exited during '{raw}'"); return 1; }
    }
}
finally
{
    N.TerminateJobObject(job, 1);
    Thread.Sleep(200);
    N.CloseHandle(job);
    N.CloseDesktop(desktop);
}
return failures == 0 ? 0 : 1;

static nint P(int x, int y) => (nint)((y << 16) | (x & 0xFFFF));

static void Key(nint hwnd, string spec)
{
    // Modifiers as prefixes in any order: ctrl+, shift+, alt+ (e.g. "ctrl+shift+s", "ctrl+comma").
    var modifiers = new List<int>();
    var name = spec;
    while (true)
    {
        if (name.StartsWith("ctrl+", StringComparison.OrdinalIgnoreCase)) { modifiers.Add(0x11); name = name[5..]; }
        else if (name.StartsWith("shift+", StringComparison.OrdinalIgnoreCase)) { modifiers.Add(0x10); name = name[6..]; }
        else if (name.StartsWith("alt+", StringComparison.OrdinalIgnoreCase)) { modifiers.Add(0x12); name = name[4..]; }
        else break;
    }
    int vk = name.ToUpperInvariant() switch
    {
        "ENTER" => 0x0D, "ESCAPE" => 0x1B, "TAB" => 0x09, "SPACE" => 0x20, "UP" => 0x26, "DOWN" => 0x28,
        "LEFT" => 0x25, "RIGHT" => 0x27, "HOME" => 0x24, "END" => 0x23, "PAGEUP" => 0x21, "PAGEDOWN" => 0x22,
        "COMMA" => 0xBC, "PERIOD" => 0xBE, "BACKSPACE" => 0x08, "DELETE" => 0x2E,
        var f when f.Length >= 2 && f[0] == 'F' && int.TryParse(f[1..], out var n) => 0x6F + n,
        var c when c.Length == 1 => c[0],
        _ => throw new ArgumentException($"unknown key {spec}"),
    };
    foreach (var modifier in modifiers) N.PostMessageW(hwnd, 0x0100, modifier, 1);
    N.PostMessageW(hwnd, 0x0100, vk, 1);
    N.PostMessageW(hwnd, 0x0101, vk, unchecked((nint)0xC0000001));
    for (var m = modifiers.Count - 1; m >= 0; m--) N.PostMessageW(hwnd, 0x0101, modifiers[m], unchecked((nint)0xC0000001));
}

static string? Shot(nint hwnd, string path)
{
    N.GetClientRect(hwnd, out var rc);
    int w = rc.Right - rc.Left, h = rc.Bottom - rc.Top;
    if (w <= 0 || h <= 0) return "empty client area";
    var screen = N.GetDC(hwnd);
    var mem = N.CreateCompatibleDC(screen);
    var bmp = N.CreateCompatibleBitmap(screen, w, h);
    var old = N.SelectObject(mem, bmp);
    // PW_CLIENTONLY | PW_RENDERFULLCONTENT: asks DWM for the composed content, which includes DirectX surfaces.
    var ok = N.PrintWindow(hwnd, mem, 1 | 2);
    var pixels = new byte[w * h * 4];
    var info = new N.BITMAPINFOHEADER { biSize = 40, biWidth = w, biHeight = -h, biPlanes = 1, biBitCount = 32 };
    N.GetDIBits(mem, bmp, 0, (uint)h, pixels, ref info, 0);
    N.SelectObject(mem, old); N.DeleteObject(bmp); N.DeleteDC(mem); N.ReleaseDC(hwnd, screen);
    if (!ok) return "PrintWindow failed";
    var distinct = new HashSet<int>();
    for (var i = 0; i < pixels.Length && distinct.Count < 3; i += 4 * 97) distinct.Add(BitConverter.ToInt32(pixels, i) & 0xFFFFFF);
    Directory.CreateDirectory(Path.GetDirectoryName(path)!);
    WritePng(path, w, h, pixels);
    return distinct.Count < 2 ? $"the capture is one flat colour ({w}x{h}): the content was probably not captured" : null;
}

static void WritePng(string path, int w, int h, byte[] bgra)
{
    var raw = new byte[(w * 3 + 1) * h];
    for (int y = 0, o = 0; y < h; y++)
    {
        raw[o++] = 0;
        for (var x = 0; x < w; x++) { var i = (y * w + x) * 4; raw[o++] = bgra[i + 2]; raw[o++] = bgra[i + 1]; raw[o++] = bgra[i]; }
    }
    using var z = new MemoryStream();
    using (var zs = new ZLibStream(z, CompressionLevel.Fastest, true)) zs.Write(raw);
    using var f = File.Create(path);
    f.Write([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);
    var ihdr = new byte[13];
    BE(ihdr, 0, w); BE(ihdr, 4, h); ihdr[8] = 8; ihdr[9] = 2;
    Chunk(f, "IHDR", ihdr); Chunk(f, "IDAT", z.ToArray()); Chunk(f, "IEND", []);
}

static void BE(byte[] b, int o, int v) { b[o] = (byte)(v >> 24); b[o + 1] = (byte)(v >> 16); b[o + 2] = (byte)(v >> 8); b[o + 3] = (byte)v; }

static void Chunk(Stream s, string type, byte[] data)
{
    var head = new byte[8]; BE(head, 0, data.Length); Encoding.ASCII.GetBytes(type).CopyTo(head, 4);
    s.Write(head); s.Write(data);
    var crc = 0xFFFFFFFFu;
    foreach (var b in head.AsSpan(4).ToArray().Concat(data)) { crc ^= b; for (var k = 0; k < 8; k++) crc = (crc >> 1) ^ (0xEDB88320u & (uint)-(int)(crc & 1)); }
    var c = new byte[4]; BE(c, 0, (int)~crc); s.Write(c);
}

static string Quote(string a) => a.Length > 0 && a.IndexOfAny([' ', '\t', '"']) < 0 ? a : "\"" + a.Replace("\"", "\\\"") + "\"";

static class N
{
    public delegate bool EnumProc(nint h, nint l);
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)]
    public struct BITMAPINFOHEADER
    {
        public int biSize, biWidth, biHeight; public short biPlanes, biBitCount;
        public int biCompression, biSizeImage, biXPelsPerMeter, biYPelsPerMeter, biClrUsed, biClrImportant;
    }
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    public struct STARTUPINFOW
    {
        public int cb; public nint lpReserved, lpDesktop, lpTitle;
        public int dwX, dwY, dwXSize, dwYSize, dwXCountChars, dwYCountChars, dwFillAttribute, dwFlags;
        public short wShowWindow, cbReserved2; public nint lpReserved2, hStdInput, hStdOutput, hStdError;
    }
    [StructLayout(LayoutKind.Sequential)] public struct PROCESS_INFORMATION { public nint hProcess, hThread; public int dwProcessId, dwThreadId; }
    [StructLayout(LayoutKind.Sequential)]
    public struct JOBOBJECT_BASIC_LIMIT_INFORMATION
    {
        public long PerProcessUserTimeLimit, PerJobUserTimeLimit; public uint LimitFlags;
        public nuint MinimumWorkingSetSize, MaximumWorkingSetSize; public uint ActiveProcessLimit; public nuint Affinity;
        public uint PriorityClass, SchedulingClass;
    }
    [StructLayout(LayoutKind.Sequential)]
    public struct JOBOBJECT_EXTENDED_LIMIT_INFORMATION
    {
        public JOBOBJECT_BASIC_LIMIT_INFORMATION Basic; public ulong r1, r2, r3, r4, r5, r6;
        public nuint ProcessMemoryLimit, JobMemoryLimit, PeakProcessMemoryUsed, PeakJobMemoryUsed;
    }
    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)] public static extern nint CreateDesktopW(string n, nint d, nint m, uint f, uint a, nint s);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern bool CloseDesktop(nint d);
    [DllImport("user32.dll")] public static extern bool EnumDesktopWindows(nint d, EnumProc p, nint l);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(nint h, out int pid);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(nint h);
    [DllImport("user32.dll")] public static extern nint GetWindow(nint h, uint cmd);
    [DllImport("user32.dll")] public static extern bool PostMessageW(nint h, uint m, nint w, nint l);
    [DllImport("user32.dll")] public static extern bool ClientToScreen(nint h, ref POINT p);
    [DllImport("user32.dll")] public static extern bool GetClientRect(nint h, out RECT r);
    [DllImport("user32.dll")] public static extern nint GetDC(nint h);
    [DllImport("user32.dll")] public static extern int ReleaseDC(nint h, nint dc);
    [DllImport("user32.dll")] public static extern bool PrintWindow(nint h, nint dc, uint flags);
    [DllImport("gdi32.dll")] public static extern nint CreateCompatibleDC(nint dc);
    [DllImport("gdi32.dll")] public static extern nint CreateCompatibleBitmap(nint dc, int w, int h);
    [DllImport("gdi32.dll")] public static extern nint SelectObject(nint dc, nint o);
    [DllImport("gdi32.dll")] public static extern bool DeleteObject(nint o);
    [DllImport("gdi32.dll")] public static extern bool DeleteDC(nint dc);
    [DllImport("gdi32.dll")] public static extern int GetDIBits(nint dc, nint bmp, uint start, uint lines, byte[] bits, ref BITMAPINFOHEADER bi, uint usage);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    public static extern bool CreateProcessW(string app, StringBuilder cmd, nint pa, nint ta, bool inherit, uint flags, nint env, string cwd, ref STARTUPINFOW si, out PROCESS_INFORMATION pi);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] public static extern nint CreateJobObjectW(nint a, string? n);
    [DllImport("kernel32.dll")] public static extern bool SetInformationJobObject(nint j, int c, ref JOBOBJECT_EXTENDED_LIMIT_INFORMATION i, int l);
    [DllImport("kernel32.dll")] public static extern bool AssignProcessToJobObject(nint j, nint p);
    [DllImport("kernel32.dll")] public static extern bool TerminateJobObject(nint j, uint c);
    [DllImport("kernel32.dll")] public static extern uint ResumeThread(nint t);
    [DllImport("kernel32.dll")] public static extern uint WaitForSingleObject(nint h, uint ms);
    [DllImport("kernel32.dll")] public static extern bool CloseHandle(nint h);
}
