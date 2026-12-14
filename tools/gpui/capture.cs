// Starts a program on a private desktop (never on the interactive one), drives it with posted input and saves window
// captures as PNG. For reviewing the GPUI proof of concept without showing a window.
//
//   dotnet run tools/gpui/capture.cs -- --exe <path> [--arg <a>]... [--env K=V]... [--cwd <dir>]
//       [--steps "wait 1500; shot out/a.png; click 300 22; wait 300; shot out/b.png; key F5; type abc; wheel 900 400 -3"]
//
// Coordinates are window client pixels (the PNG's pixels). Steps: wait <ms>, shot <png>, click <x> <y>,
// rclick <x> <y>, drag <x1> <y1> <x2> <y2>, move <x> <y>, key <name> (F5, Enter, Escape, Down, Up, Tab, Home, End, PageDown, PageUp, Space,
// A-Z, 0-9, comma, period, backspace, delete; ctrl+/shift+/alt+ prefixes), type <text>, wheel <x> <y> <notches>,
// uia <txt> (the window's UI Automation tree as a screen reader on the same desktop reads it: see Uia below),
// caption min|max|restore|close|system-close. Example (no captures):
//   --steps "caption min; caption restore; caption max; caption restore; caption close"
// Close must be last. Use "caption system-close" separately to exercise the system menu's Close command.
// "header; caption close" checks both title rows on Welcome. Use a fresh profile with the default sidebar width.
// "reuse <fixture directory>; caption close" races two bare starts, tests a repeat launch, then two
// spellings of the same checkout. Use a disposable Git fixture and an isolated settings and Git environment.
// Exit code 0 = all steps succeeded, including a natural exit with code 0 for a close step.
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
var commands = steps.Split(';', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
var reuse = commands.Any(s => s == "reuse" || s.StartsWith("reuse ", StringComparison.Ordinal));
var header = commands.Contains("header");
var verifyNative = reuse || header || commands.Any(s => s.StartsWith("caption ", StringComparison.Ordinal));
if ((reuse || header) &&
    (args2.Count != 0 || !Path.IsPathFullyQualified(env.GetValueOrDefault("SIMPLE_GIT_DESKTOP_SETTINGS_PATH", "")) ||
     !Path.IsPathFullyQualified(env.GetValueOrDefault("GIT_CONFIG_GLOBAL", "")) || env.GetValueOrDefault("GIT_CONFIG_NOSYSTEM") != "1"))
{
    Console.Error.WriteLine("reuse and header need a bare launch, absolute settings and Git config paths, and GIT_CONFIG_NOSYSTEM=1");
    return 2;
}

var desktopName = $"sgd-capture-{Environment.ProcessId}-{Environment.TickCount64}";
var desktop = N.CreateDesktopW(desktopName, 0, 0, 0, 0x01FF | 0x000F0000, 0);
if (desktop == 0) throw new Win32Exception(Marshal.GetLastWin32Error(), "CreateDesktop");
var job = N.CreateJobObjectW(0, null);
var limits = new N.JOBOBJECT_EXTENDED_LIMIT_INFORMATION { Basic = { LimitFlags = 0x2000 } };
N.SetInformationJobObject(job, 9, ref limits, Marshal.SizeOf<N.JOBOBJECT_EXTENDED_LIMIT_INFORMATION>());
var failures = 0;
var children = new List<nint>();
nint deskPtr = 0, envPtr = 0;
try
{
    var block = new StringBuilder();
    foreach (var (k, v) in env.OrderBy(p => p.Key, StringComparer.OrdinalIgnoreCase)) block.Append(k).Append('=').Append(v).Append('\0');
    block.Append('\0');
    deskPtr = Marshal.StringToHGlobalUni(@"WinSta0\" + desktopName);
    envPtr = Marshal.StringToHGlobalUni(block.ToString());
    N.PROCESS_INFORMATION Launch(IEnumerable<string> arguments)
    {
        var cmd = new StringBuilder(Quote(exe));
        foreach (var a in arguments) cmd.Append(' ').Append(Quote(a));
        var si = new N.STARTUPINFOW { cb = Marshal.SizeOf<N.STARTUPINFOW>(), lpDesktop = deskPtr };
        if (!N.CreateProcessW(exe, cmd, 0, 0, false, 0x4 | 0x400, envPtr, cwd, ref si, out var child))
            throw new Win32Exception(Marshal.GetLastWin32Error(), "CreateProcess");
        children.Add(child.hProcess);
        try
        {
            if (!N.AssignProcessToJobObject(job, child.hProcess) || N.ResumeThread(child.hThread) == uint.MaxValue)
            {
                var error = Marshal.GetLastWin32Error();
                N.TerminateProcess(child.hProcess, 1); // Only this still-suspended child, even if assignment failed.
                throw new Win32Exception(error, "starting child in the private job");
            }
        }
        finally { N.CloseHandle(child.hThread); }
        Console.WriteLine($"started pid {child.dwProcessId} on desktop {desktopName}");
        return child;
    }

    nint Window(N.PROCESS_INFORMATION process)
    {
        if (N.WaitForSingleObject(process.hProcess, 0) != 258 /* WAIT_TIMEOUT */) return 0;
        nint found = 0;
        N.EnumDesktopWindows(desktop, (h, _) =>
        {
            N.GetWindowThreadProcessId(h, out var pid);
            if (pid == process.dwProcessId && N.IsWindowVisible(h) && N.GetWindow(h, 4 /* GW_OWNER */) == 0)
            {
                // Exclude the transient top-level windows created during graphics startup.
                if (verifyNative)
                {
                    var name = new StringBuilder(128);
                    if (N.GetClassNameW(h, name, name.Capacity) == 0 || name.ToString() != "Zed::Window") return true;
                }
                found = h;
                return false;
            }
            return true;
        }, 0);
        return found;
    }

    nint WaitWindow(N.PROCESS_INFORMATION process)
    {
        var started = Stopwatch.StartNew();
        while (started.ElapsedMilliseconds < 20000)
        {
            var handle = Window(process);
            if (handle != 0)
            {
                Console.WriteLine($"window after {started.ElapsedMilliseconds} ms");
                return handle;
            }
            if (N.WaitForSingleObject(process.hProcess, 20) != 258) break;
        }
        Console.Error.WriteLine($"expected a visible window for pid {process.dwProcessId} within 20 s");
        return 0;
    }
    var pi = Launch(args2);
    if (reuse)
    {
        // Start twice before waiting for a window. Either process may win.
        var other = Launch([]);
        var timer = Stopwatch.StartNew();
        while (N.WaitForSingleObject(pi.hProcess, 0) == 258 && N.WaitForSingleObject(other.hProcess, 20) == 258)
        {
            if ((Window(pi) != 0 && Window(other) != 0) || timer.ElapsedMilliseconds > 20000)
            {
                Console.Error.WriteLine("FAIL  concurrent launches did not converge on a single window");
                return 1;
            }
        }
        if (N.WaitForSingleObject(pi.hProcess, 0) == 0) (pi, other) = (other, pi);
        if (!N.GetExitCodeProcess(other.hProcess, out var code) || code != 0)
        {
            Console.Error.WriteLine("FAIL  redundant launch did not exit successfully");
            return 1;
        }
        Console.WriteLine($"PASS  concurrent launch: pid {other.dwProcessId} exited 0, owner {pi.dwProcessId}");
    }
    var hwnd = WaitWindow(pi);
    if (hwnd == 0) return 1;

    string? Reuse(string path)
    {
        if (string.IsNullOrWhiteSpace(path)) return "missing fixture directory";
        var repo = Path.TrimEndingDirectorySeparator(Path.GetFullPath(path, cwd));
        if (!Path.Exists(Path.Combine(repo, ".git"))) return "expected a generated checkout directory";

        // Visibility alone does not mean the startup placement is finished. Wait for the app's
        // actual caption in the rendered frame before testing a minimize/restore cycle.
        bool Minimize(N.PROCESS_INFORMATION owner, nint handle)
        {
            if (Window(owner) != handle || N.IsIconic(handle)) return false;
            if (Caption(handle, owner, "min") is not { } error) return true;
            Console.Error.WriteLine($"Minimize failed: {error}");
            return false;
        }

        string? Duplicate(N.PROCESS_INFORMATION owner, nint handle, string[] arguments)
        {
            if (!Minimize(owner, handle)) return $"could not minimize pid {owner.dwProcessId}";
            var duplicate = Launch(arguments);
            var wait = Stopwatch.StartNew();
            while (N.WaitForSingleObject(duplicate.hProcess, 30) == 258)
            {
                if (Window(duplicate) != 0) return $"duplicate pid {duplicate.dwProcessId} opened another window";
                if (wait.ElapsedMilliseconds >= 15000) return $"duplicate pid {duplicate.dwProcessId} did not exit";
            }
            if (!N.GetExitCodeProcess(duplicate.hProcess, out var code) || code != 0)
                return $"duplicate pid {duplicate.dwProcessId} did not exit successfully";
            if (!SpinWait.SpinUntil(() => Window(owner) == handle && !N.IsIconic(handle), 10000))
                return $"second launch did not restore the original window of pid {owner.dwProcessId}";
            Console.WriteLine($"PASS  reuse: pid {duplicate.dwProcessId} exited 0 and restored pid {owner.dwProcessId}");
            return null;
        }

        if (Duplicate(pi, hwnd, []) is { } bareError) return bareError;
        if (!Minimize(pi, hwnd)) return "could not minimize the default window again";
        var checkout = Launch([repo]);
        var other = WaitWindow(checkout);
        if (other == 0 || other == hwnd || N.IsIconic(other)) return "expected a separate checkout window";
        if (Window(pi) != hwnd || !N.IsIconic(hwnd)) return "checkout launch disturbed the default window";
        if (Duplicate(checkout, other, [Path.Join(repo, ".")]) is { } repoError) return repoError;
        if (Window(pi) != hwnd || !N.IsIconic(hwnd)) return "duplicate checkout disturbed the default window";
        if (Caption(other, checkout, "system-close") is { } closeError) return closeError;
        if (Window(pi) != hwnd) return "default window disappeared when the checkout closed";
        return N.IsIconic(hwnd) ? Caption(hwnd, pi, "restore") : null;
    }

    for (var index = 0; index < commands.Length; index++)
    {
        var raw = commands[index];
        var parts = raw.Split(' ', 2); var verb = parts[0]; var rest = parts.Length > 1 ? parts[1] : "";
        int[] Ints() => rest.Split(' ', StringSplitOptions.RemoveEmptyEntries).Select(int.Parse).ToArray();
        switch (verb)
        {
            case "wait": Thread.Sleep(int.Parse(rest)); break;
            case "header":
                if (!Header(hwnd, pi)) failures++;
                break;
            case "reuse":
                if (Reuse(rest) is { } reuseError) { Console.Error.WriteLine($"FAIL  reuse: {reuseError}"); return 1; }
                Console.WriteLine("PASS  reuse: default and explicit checkout stayed separate");
                break;
            case "caption":
                {
                    var action = rest.Trim().ToLowerInvariant();
                    var closing = action is "close" or "system-close";
                    if (closing && index + 1 != commands.Length)
                    {
                        Console.Error.WriteLine("a close step must be last");
                        return 2;
                    }
                    if (Caption(hwnd, pi, action) is { } captionError)
                    {
                        Console.Error.WriteLine($"FAIL  {raw}: {captionError}");
                        return 1;
                    }
                    Console.WriteLine($"PASS  {raw}" + (closing ? ": process exited with code 0" : ""));
                    if (closing) return failures == 0 ? 0 : 1;
                    break;
                }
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
            case "drag":
                {
                    // Press at the first point, move to the second with the left button down, release there.
                    var p = Ints();
                    N.PostMessageW(hwnd, 0x0200, 0, P(p[0], p[1]));
                    Thread.Sleep(150);
                    N.PostMessageW(hwnd, 0x0201, 1, P(p[0], p[1]));
                    for (var step = 1; step <= 6; step++)
                    {
                        N.PostMessageW(hwnd, 0x0200, 1, P(p[0] + (p[2] - p[0]) * step / 6, p[1] + (p[3] - p[1]) * step / 6));
                        Thread.Sleep(30);
                    }
                    N.PostMessageW(hwnd, 0x0202, 0, P(p[2], p[3]));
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
            case "uia":
                if (Uia.Dump(hwnd, desktop, Path.GetFullPath(rest, cwd)) is { } uiaError) { failures++; Console.Error.WriteLine($"uia {rest}: {uiaError}"); }
                else Console.WriteLine($"wrote {rest}");
                break;
            default: Console.Error.WriteLine($"unknown step: {raw}"); failures++; break;
        }
        if (N.WaitForSingleObject(pi.hProcess, 0) == 0) { Console.Error.WriteLine($"the program exited during '{raw}'"); return 1; }
    }
}
finally
{
    Marshal.FreeHGlobal(deskPtr);
    Marshal.FreeHGlobal(envPtr);
    N.TerminateJobObject(job, 1);
    foreach (var process in children) N.CloseHandle(process);
    Thread.Sleep(200);
    N.CloseHandle(job);
    N.CloseDesktop(desktop);
}
return failures == 0 ? 0 : 1;

static nint P(int x, int y) => (nint)((y << 16) | (x & 0xFFFF));

static bool Owns(nint hwnd, N.PROCESS_INFORMATION pi) =>
    N.WaitForSingleObject(pi.hProcess, 0) == 258 /* WAIT_TIMEOUT */
    && N.GetWindowThreadProcessId(hwnd, out var pid) != 0 && pid == pi.dwProcessId;

// Probe the two rows in logical pixels. A negative x is relative to the right edge (Settings).
// Move first: GPUI's Windows hit test reads the hovered area from the preceding frame.
static bool Header(nint hwnd, N.PROCESS_INFORMATION pi)
{
    const int Client = 1, Title = 2; // HTCLIENT, HTCAPTION
    const uint MouseMove = 0x0200, HitTest = 0x0084, NcDoubleClick = 0x00A3, NcUp = 0x00A2;
    bool Probe(string name, int x, int y, int expected, out nint screen)
    {
        screen = 0;
        // GPUI discards moves to the same point after placement changes.
        if (!Owns(hwnd, pi) || !N.PostMessageW(hwnd, MouseMove, 0, P(150, 100))) return false;
        Thread.Sleep(65);
        var timer = Stopwatch.StartNew();
        nint hit = 0;
        do
        {
            if (!Owns(hwnd, pi) || !N.GetClientRect(hwnd, out var rect) || N.IsIconic(hwnd)) return false;
            var dpi = N.GetDpiForWindow(hwnd);
            if (dpi == 0) return false;
            var cx = (int)Math.Round(x * dpi / 96.0) + (x < 0 ? rect.Right : 0);
            var cy = (int)Math.Round(y * dpi / 96.0);
            var point = new N.POINT { X = cx, Y = cy };
            if (!N.ClientToScreen(hwnd, ref point) || !N.PostMessageW(hwnd, MouseMove, 0, P(cx, cy))) return false;
            screen = P(point.X, point.Y);
            Thread.Sleep(65);
            if (Owns(hwnd, pi) && N.SendMessageTimeoutW(hwnd, HitTest, 0, screen, 2, 500, out hit) != 0 && hit == expected)
            {
                Console.WriteLine($"PASS  header {name} ({cx},{cy}) DPI {dpi}: hit {hit}");
                return true;
            }
        } while (timer.ElapsedMilliseconds < 2500);
        Console.Error.WriteLine($"FAIL  header {name} ({x},{y}) DIP: WM_NCHITTEST returned {hit}, expected {expected}");
        return false;
    }

    bool Toggle(string name, int y, bool maximize)
    {
        // Never synthesize a title double-click when Windows would have sent a client click.
        if (!Probe(name, 520, y, Title, out var point)) return false;
        if (!Owns(hwnd, pi) || N.IsZoomed(hwnd) == maximize ||
            !N.PostMessageW(hwnd, NcDoubleClick, Title, point) || !N.PostMessageW(hwnd, NcUp, Title, point) ||
            !SpinWait.SpinUntil(() => Owns(hwnd, pi) && N.IsZoomed(hwnd) == maximize, 10000))
        {
            Console.Error.WriteLine($"FAIL  header double-click: expected maximized={maximize}");
            return false;
        }
        Console.WriteLine($"PASS  {name} double-click: maximized={maximize}");
        return true;
    }

    // Alternate client and drag targets so a stale hover cannot satisfy consecutive probes.
    bool ok = Probe("repository", 190, 22, Client, out _);
    if (!Toggle("title", 22, true) || !Toggle("title", 22, false)) return false;
    ok &= Probe("Settings", -157, 22, Client, out _);
    ok &= Probe("status top", 520, 46, Title, out _);
    ok &= Probe("folder", 340, 54, Client, out _);
    ok &= Probe("status text", 120, 55, Title, out _);
    ok &= Probe("terminal", 364, 54, Client, out _);
    ok &= Probe("status bottom", 520, 66, Title, out _);
    ok &= Probe("app icon", 36, 44, Client, out _);
    ok &= Probe("below Close", -23, 55, Title, out _);
    ok &= Probe("below header", 520, 69, Client, out _);
    if (!Toggle("status middle", 56, true)) return false;
    ok &= Probe("folder", 340, 54, Client, out _);
    if (!Toggle("status middle", 56, false)) return false;
    ok &= Probe("terminal", 364, 54, Client, out _);
    return Probe("restored status", 520, 56, Title, out _) && ok;
}

// GPUI stores the hovered hitbox in the last rendered frame. Give it a chance to draw after the
// pointer moves, then require the native hit test to find the requested button before pressing it.
static string? Caption(nint hwnd, N.PROCESS_INFORMATION pi, string action)
{
    const uint MouseMove = 0x0200, HitTest = 0x0084, NcDown = 0x00A1, NcUp = 0x00A2, SysCommand = 0x0112;
    const int HtMin = 8, HtMax = 9, HtClose = 20, ScRestore = 0xF120, ScClose = 0xF060;
    bool OwnWindow() => Owns(hwnd, pi);
    bool Post(uint message, nint w, nint l) => OwnWindow() && N.PostMessageW(hwnd, message, w, l);
    if (!OwnWindow()) return "the launched window is gone";
    var minimized = N.IsIconic(hwnd);
    if (action == "system-close" || (action == "restore" && minimized))
    {
        // A minimized window has no visible client caption to click.
        if (!Post(SysCommand, action == "restore" ? ScRestore : ScClose, 0))
            return "could not post the system command";
    }
    else
    {
        if (minimized) return "restore the minimized window first";
        if (action == "max" && N.IsZoomed(hwnd)) return "already maximized";
        if (action == "restore" && !N.IsZoomed(hwnd)) return "already restored";
        // Each button is 46 by 44 logical pixels, counted from the right edge of the client area.
        var (expected, offset) = action switch
        {
            "close" => (HtClose, 23),
            "max" or "restore" => (HtMax, 69),
            "min" => (HtMin, 115),
            _ => (0, 0),
        };
        if (expected == 0) return $"unknown caption action '{action}'";
        if (!Post(MouseMove, 0, P(150, 100))) return "could not move to the client area";
        Thread.Sleep(65);
        var timer = Stopwatch.StartNew();
        nint hit = 0, screen = 0;
        while (true)
        {
            if (!OwnWindow() || !N.GetClientRect(hwnd, out var rect)) return "no client area";
            var dpi = N.GetDpiForWindow(hwnd);
            if (dpi == 0) return "could not determine the window DPI";
            var x = rect.Right - (int)Math.Round(offset * dpi / 96.0);
            var y = (int)Math.Round(22 * dpi / 96.0);
            var point = new N.POINT { X = x, Y = y };
            if (!N.ClientToScreen(hwnd, ref point) || !Post(MouseMove, 0, P(x, y))) return "could not hover";
            screen = P(point.X, point.Y);
            Thread.Sleep(50);
            if (OwnWindow() && N.SendMessageTimeoutW(hwnd, HitTest, 0, screen, 2 /* SMTO_ABORTIFHUNG */, 500, out hit) != 0
                && hit == expected)
            {
                Console.WriteLine($"caption {action}: hit {hit} at ({x}, {y}), DPI {dpi}");
                break;
            }
            if (timer.ElapsedMilliseconds >= 10000) return $"WM_NCHITTEST returned {hit}, expected {expected}";
        }
        if (!Post(NcDown, hit, screen) || !Post(NcUp, hit, screen)) return "could not post the non-client click";
    }

    if (action is "close" or "system-close")
    {
        // Wait before the job is terminated in finally. A disappeared HWND or cleanup of a hung
        // child must never count as a successful Close.
        if (N.WaitForSingleObject(pi.hProcess, 15000) != 0) return "the process did not exit within 15 s";
        if (!N.GetExitCodeProcess(pi.hProcess, out var code)) return "could not read the process exit code";
        return code == 0 ? null : $"the process exited with code {code}";
    }
    var wait = Stopwatch.StartNew();
    while (wait.ElapsedMilliseconds < 10000 && OwnWindow())
    {
        var reached = action switch
        {
            "min" => N.IsIconic(hwnd),
            "max" => !N.IsIconic(hwnd) && N.IsZoomed(hwnd),
            // Restoring from the taskbar returns to the previous state, which may have been maximized.
            _ => !N.IsIconic(hwnd) && (minimized || !N.IsZoomed(hwnd)),
        };
        if (reached) return null;
        Thread.Sleep(30);
    }
    return "window did not reach the requested state within 10 s";
}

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

// The window's UI Automation tree (raw view), read the way a screen reader on the same desktop reads it, through the
// UIAutomationClient COM interfaces on a thread moved to the private desktop. One line per element: control type and
// name, then what is set of automation id, help text, full description (AccessKit's description), value, accelerator,
// states (disabled, focused, dialog, modal, toggle, expanded, selected), place in a list ("3 of 7", 1-based as UIA
// reports it), heading level and live setting, and the bounds in client pixels (the PNG's). A summary follows: the
// count and the controls without a name. GPUI builds its tree only after an assistive client's first WM_GETOBJECT, so
// the step asks, waits for the tree to settle (at most 5 s) and reads it then.
static unsafe class Uia
{
    static readonly string[] Types =
    [
        "Button", "Calendar", "CheckBox", "ComboBox", "Edit", "Hyperlink", "Image", "ListItem", "List", "Menu", "MenuBar",
        "MenuItem", "ProgressBar", "RadioButton", "ScrollBar", "Slider", "Spinner", "StatusBar", "Tab", "TabItem", "Text",
        "ToolBar", "ToolTip", "Tree", "TreeItem", "Custom", "Group", "Thumb", "DataGrid", "DataItem", "Document",
        "SplitButton", "Window", "Pane", "Header", "HeaderItem", "Table", "TitleBar", "Separator", "SemanticZoom", "AppBar",
    ];
    // What a screen reader user operates: these need a name.
    static readonly HashSet<string> Controls =
        ["Button", "CheckBox", "ComboBox", "Edit", "Hyperlink", "ListItem", "MenuItem", "RadioButton", "Slider", "Spinner", "TabItem", "TreeItem", "SplitButton", "List"];

    public static string? Dump(nint hwnd, nint desktop, string path)
    {
        string? error = null;
        var thread = new Thread(() =>
        {
            try { error = Run(hwnd, desktop, path); }
            catch (Exception e) { error = e.Message; }
        });
        thread.Start();
        return thread.Join(60000) ? error : "no answer after 60 s";
    }

    static string? Run(nint hwnd, nint desktop, string path)
    {
        if (!N.SetThreadDesktop(desktop)) return $"SetThreadDesktop failed ({Marshal.GetLastWin32Error()})";
        N.CoInitializeEx(0, 0 /* COINIT_MULTITHREADED */);
        try
        {
            var clsid = new Guid("ff48dba4-60ef-4201-aa87-54103eef594e"); // CUIAutomation
            var iid = new Guid("30cbe57d-d9d0-452a-ab13-7ac5ac4825ee"); // IUIAutomation
            var hr = N.CoCreateInstance(ref clsid, 0, 1 /* CLSCTX_INPROC_SERVER */, ref iid, out var uia);
            if (hr < 0) return $"CoCreateInstance(CUIAutomation) failed: 0x{hr:X8}";
            try
            {
                var origin = new N.POINT(); N.ClientToScreen(hwnd, ref origin);
                var watch = Stopwatch.StartNew();
                List<(int Depth, string Type, string Line, bool Unnamed)> nodes = [];
                var previous = -1;
                while (true)
                {
                    nodes = Read(uia, hwnd, origin);
                    if (nodes.Count > 1 && nodes.Count == previous) break;
                    if (watch.ElapsedMilliseconds > 5000) break;
                    previous = nodes.Count;
                    Thread.Sleep(300);
                }
                if (nodes.Count <= 1) return "no accessibility tree after 5 s (only the window)";
                var text = new StringBuilder();
                text.AppendLine("# UI Automation tree (raw view): control type \"name\", then what is set; bounds in client pixels");
                foreach (var node in nodes) text.Append(' ', node.Depth * 2).AppendLine(node.Line);
                var unnamed = nodes.Where(node => node.Unnamed).ToList();
                text.AppendLine().AppendLine($"# {nodes.Count} elements; controls without a name: {unnamed.Count}");
                foreach (var node in unnamed) text.Append("#   ").AppendLine(node.Line);
                Directory.CreateDirectory(Path.GetDirectoryName(path)!);
                File.WriteAllText(path, text.ToString());
                return null;
            }
            finally { Release(uia); }
        }
        finally { N.CoUninitialize(); }
    }

    static List<(int, string, string, bool)> Read(nint uia, nint hwnd, N.POINT origin)
    {
        var nodes = new List<(int, string, string, bool)>();
        nint root = 0, walker = 0;
        if (Call(uia, 6 /* ElementFromHandle */, hwnd, &root) < 0 || root == 0) return nodes;
        if (Call(uia, 16 /* get_RawViewWalker */, &walker) < 0 || walker == 0) { Release(root); return nodes; }
        try { Walk(walker, root, 0, origin, nodes); }
        finally { Release(walker); Release(root); }
        return nodes;
    }

    static void Walk(nint walker, nint element, int depth, N.POINT origin, List<(int, string, string, bool)> nodes)
    {
        if (depth > 60 || nodes.Count >= 5000) return;
        nodes.Add(Describe(element, depth, origin));
        nint child = 0;
        Call(walker, 4 /* GetFirstChildElement */, element, &child);
        while (child != 0)
        {
            Walk(walker, child, depth + 1, origin, nodes);
            nint next = 0;
            Call(walker, 6 /* GetNextSiblingElement */, child, &next);
            Release(child);
            child = next;
        }
    }

    static (int, string, string, bool) Describe(nint e, int depth, N.POINT origin)
    {
        var type = Prop(e, 30003) is int t && t >= 50000 && t - 50000 < Types.Length ? Types[t - 50000] : "?";
        var name = Prop(e, 30005) as string ?? "";
        var line = new StringBuilder(type).Append(" \"").Append(Escape(name)).Append('"');
        void Text(string label, int id) { if (Prop(e, id) is string s && s.Length > 0) line.Append(' ').Append(label).Append("=\"").Append(Escape(s)).Append('"'); }
        Text("id", 30011);
        Text("help", 30013);
        Text("description", 30159);
        Text("value", 30045);
        Text("key", 30006);
        if (Prop(e, 30004) is string localized && localized.Length > 0 && !string.Equals(localized, type, StringComparison.OrdinalIgnoreCase))
            line.Append(" (").Append(localized).Append(')');
        if (Prop(e, 30010) is false) line.Append(" disabled");
        if (Prop(e, 30008) is true) line.Append(" focused");
        if (Prop(e, 30174) is true) line.Append(" dialog");
        // Pattern properties: without "ignore defaults" UIA reports a default (Indeterminate, LeafNode) for every element.
        if (Prop(e, 30077, true) is true) line.Append(" modal");
        if (Prop(e, 30086, true) is int toggle) line.Append(toggle switch { 0 => " off", 1 => " on", _ => " mixed" });
        if (Prop(e, 30070, true) is int state && state < 3) line.Append(state == 0 ? " collapsed" : " expanded");
        if (Prop(e, 30079, true) is true) line.Append(" selected");
        if (Prop(e, 30152) is int position && position > 0) line.Append($" {position} of {(Prop(e, 30153) is int size ? size : 0)}");
        if (Prop(e, 30154) is int level && level > 0) line.Append($" level {level}");
        if (Prop(e, 30135) is int live && live > 0) line.Append(live == 1 ? " live=polite" : " live=assertive");
        if (Prop(e, 30001) is double[] { Length: 4 } r) line.Append($" [{r[0] - origin.X:0},{r[1] - origin.Y:0} {r[2]:0}x{r[3]:0}]");
        return (depth, type, line.ToString(), Controls.Contains(type) && name.Trim().Length == 0);
    }

    static string Escape(string s) => s.Replace("\\", "\\\\").Replace("\"", "\\\"").Replace("\r", "\\r").Replace("\n", "\\n");

    // GetCurrentPropertyValue(Ex), decoded by hand (built-in COM marshalling is off in file-based apps): null when the
    // element does not support the property (with ignoreDefault, also when the provider does not set it).
    static object? Prop(nint e, int id, bool ignoreDefault = false)
    {
        var v = stackalloc byte[24];
        new Span<byte>(v, 24).Clear();
        var hr = ignoreDefault
            ? ((delegate* unmanaged<nint, int, int, byte*, int>)Slot(e, 11))(e, id, 1, v)
            : ((delegate* unmanaged<nint, int, byte*, int>)Slot(e, 10))(e, id, v);
        if (hr < 0) return null;
        try
        {
            var data = v + 8;
            return *(ushort*)v switch
            {
                3 => *(int*)data,                                    // VT_I4
                5 => *(double*)data,                                 // VT_R8
                8 => *(nint*)data == 0 ? "" : Marshal.PtrToStringBSTR(*(nint*)data), // VT_BSTR (null: empty)
                11 => *(short*)data != 0,                            // VT_BOOL
                0x2005 => Doubles(*(nint*)data),                     // VT_ARRAY | VT_R8
                _ => null,                                           // VT_EMPTY, VT_UNKNOWN (not supported), ...
            };
        }
        finally { N.VariantClear((nint)v); }
    }

    static double[] Doubles(nint array)
    {
        N.SafeArrayGetLBound(array, 1, out var lower); N.SafeArrayGetUBound(array, 1, out var upper);
        var result = new double[upper - lower + 1];
        if (result.Length > 0 && N.SafeArrayAccessData(array, out var data) >= 0)
        {
            new Span<double>((void*)data, result.Length).CopyTo(result);
            N.SafeArrayUnaccessData(array);
        }
        return result;
    }

    static nint Slot(nint o, int slot) => (*(nint**)o)[slot];
    static int Call(nint o, int slot, nint* result) => ((delegate* unmanaged<nint, nint*, int>)Slot(o, slot))(o, result);
    static int Call(nint o, int slot, nint arg, nint* result) => ((delegate* unmanaged<nint, nint, nint*, int>)Slot(o, slot))(o, arg, result);
    static void Release(nint o) { if (o != 0) ((delegate* unmanaged<nint, uint>)Slot(o, 2))(o); }
}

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
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassNameW(nint h, StringBuilder name, int capacity);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(nint h);
    [DllImport("user32.dll")] public static extern nint GetWindow(nint h, uint cmd);
    [DllImport("user32.dll")] public static extern bool PostMessageW(nint h, uint m, nint w, nint l);
    [DllImport("user32.dll")] public static extern nint SendMessageTimeoutW(nint h, uint m, nint w, nint l, uint flags, uint ms, out nint result);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(nint hwnd);
    [DllImport("user32.dll")] public static extern bool IsIconic(nint hwnd);
    [DllImport("user32.dll")] public static extern bool IsZoomed(nint hwnd);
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
    [DllImport("kernel32.dll", SetLastError = true)] public static extern bool AssignProcessToJobObject(nint j, nint p);
    [DllImport("kernel32.dll")] public static extern bool TerminateProcess(nint process, uint code);
    [DllImport("kernel32.dll")] public static extern bool TerminateJobObject(nint j, uint c);
    [DllImport("kernel32.dll", SetLastError = true)] public static extern uint ResumeThread(nint t);
    [DllImport("kernel32.dll")] public static extern uint WaitForSingleObject(nint h, uint ms);
    [DllImport("kernel32.dll")] public static extern bool GetExitCodeProcess(nint process, out uint exitCode);
    [DllImport("kernel32.dll")] public static extern bool CloseHandle(nint h);
    [DllImport("user32.dll", SetLastError = true)] public static extern bool SetThreadDesktop(nint d);
    [DllImport("ole32.dll")] public static extern int CoInitializeEx(nint r, uint c);
    [DllImport("ole32.dll")] public static extern void CoUninitialize();
    [DllImport("ole32.dll")] public static extern int CoCreateInstance(ref Guid clsid, nint outer, uint context, ref Guid iid, out nint o);
    [DllImport("oleaut32.dll")] public static extern int VariantClear(nint v);
    [DllImport("oleaut32.dll")] public static extern int SafeArrayGetLBound(nint a, uint dim, out int bound);
    [DllImport("oleaut32.dll")] public static extern int SafeArrayGetUBound(nint a, uint dim, out int bound);
    [DllImport("oleaut32.dll")] public static extern int SafeArrayAccessData(nint a, out nint data);
    [DllImport("oleaut32.dll")] public static extern int SafeArrayUnaccessData(nint a);
}
