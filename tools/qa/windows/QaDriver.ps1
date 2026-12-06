<#
.SYNOPSIS
  QA driver: runs on the same private desktop as the app (started by Start-QaSession.ps1) and executes commands from
  the session folder: UI Automation (tree, find, invoke, toggle, select, expand, value, focus), input posted as window
  messages (click, right click, double click, hover, wheel, keys with modifiers, text), SendInput probing, window
  state and size, non-client hit testing and PrintWindow captures. Only windows of -AppPid are touched.

  Protocol: the client writes cmd.json ({"qid":n,"op":"...",...}); the driver deletes it, runs it and writes res.json
  ({"qid":n,"ok":true|false,...}).
#>
param([Parameter(Mandatory)] [string] $Session, [Parameter(Mandatory)] [int] $AppPid)
$ErrorActionPreference = 'Stop'
$log = Join-Path $Session 'driver.log'
function Log([string] $text) { Add-Content -LiteralPath $log -Value ("{0:HH:mm:ss.fff} {1}" -f (Get-Date), $text) }
Log "driver start pid $PID app $AppPid"
try {
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Drawing
Add-Type -ReferencedAssemblies System.Drawing.Common, System.Drawing.Primitives, System.Collections, System.Runtime.InteropServices, System.Threading, System.Runtime, System.Private.CoreLib, System.Private.Windows.GdiPlus, System.Private.Windows.Core -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public static class QaNative
{
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
    delegate bool EnumProc(IntPtr hwnd, IntPtr lParam);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc proc, IntPtr lParam);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out int pid);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern bool IsWindow(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern bool IsZoomed(IntPtr hwnd);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowTextW(IntPtr hwnd, StringBuilder text, int max);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr hwnd, StringBuilder text, int max);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr hwnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool ScreenToClient(IntPtr hwnd, ref POINT point);
    [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr hwnd, ref POINT point);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr hwnd, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] public static extern IntPtr SendMessageTimeoutW(IntPtr hwnd, uint msg, IntPtr w, IntPtr l, uint flags, uint timeout, out IntPtr result);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hwnd, IntPtr hdc, uint flags);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hwnd, int cmd);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hwnd, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] public static extern uint MapVirtualKeyW(uint code, uint type);
    [DllImport("user32.dll")] static extern bool AttachThreadInput(uint a, uint b, bool attach);
    [DllImport("user32.dll")] static extern bool GetKeyboardState(byte[] state);
    [DllImport("user32.dll")] static extern bool SetKeyboardState(byte[] state);
    [DllImport("kernel32.dll")] static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] public static extern IntPtr GetDC(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern IntPtr GetWindowDC(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern int ReleaseDC(IntPtr hwnd, IntPtr dc);
    [DllImport("gdi32.dll")] public static extern bool BitBlt(IntPtr dst, int x, int y, int w, int h, IntPtr src, int sx, int sy, uint rop);
    public static string ShotDc(IntPtr hwnd, string path)
    {
        GetWindowRect(hwnd, out var r);
        var w = Math.Max(1, r.Right - r.Left); var h = Math.Max(1, r.Bottom - r.Top);
        using var bmp = new Bitmap(w, h, PixelFormat.Format32bppArgb);
        using (var g = Graphics.FromImage(bmp))
        {
            var hdc = g.GetHdc(); var src = GetWindowDC(hwnd);
            BitBlt(hdc, 0, 0, w, h, src, 0, 0, 0x00CC0020 | 0x40000000);
            ReleaseDC(hwnd, src); g.ReleaseHdc(hdc);
        }
        bmp.Save(path, ImageFormat.Png);
        return w + "x" + h;
    }
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern IntPtr SetFocus(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern IntPtr GetFocus();
    [DllImport("user32.dll")] public static extern IntPtr GetCapture();
    [DllImport("user32.dll", SetLastError = true)] static extern uint SendInput(uint n, INPUT[] inputs, int size);
    [DllImport("user32.dll")] public static extern IntPtr GetThreadDesktop(uint tid);
    [DllImport("user32.dll")] public static extern IntPtr OpenInputDesktop(uint flags, bool inherit, uint access);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern bool GetUserObjectInformationW(IntPtr obj, int index, StringBuilder info, int length, out int needed);

    [StructLayout(LayoutKind.Sequential)] struct KEYBDINPUT { public ushort wVk, wScan; public uint dwFlags, time; public IntPtr extra; public int pad1, pad2; }
    [StructLayout(LayoutKind.Sequential)] struct INPUT { public uint type; public KEYBDINPUT ki; }

    public static List<IntPtr> AppWindows(int pid, bool visibleOnly)
    {
        var list = new List<IntPtr>();
        EnumWindows((hwnd, _) =>
        {
            GetWindowThreadProcessId(hwnd, out var owner);
            if (owner == pid && (!visibleOnly || IsWindowVisible(hwnd))) list.Add(hwnd);
            return true;
        }, IntPtr.Zero);
        return list; // z-order, topmost first
    }

    public static string Text(IntPtr hwnd) { var b = new StringBuilder(512); GetWindowTextW(hwnd, b, 512); return b.ToString(); }
    public static string Class(IntPtr hwnd) { var b = new StringBuilder(256); GetClassNameW(hwnd, b, 256); return b.ToString(); }
    public static RECT Rect(IntPtr hwnd) { GetWindowRect(hwnd, out var r); return r; }
    public static RECT Client(IntPtr hwnd) { GetClientRect(hwnd, out var r); return r; }
    public static uint Thread(IntPtr hwnd) => GetWindowThreadProcessId(hwnd, out _);

    static IntPtr LParam(int x, int y) => (IntPtr)((y << 16) | (x & 0xFFFF));

    /// Mouse at client pixel (x, y): move, then press/release with the given button, count times.
    public static void Click(IntPtr hwnd, int x, int y, string button, int count, int modifiersMk)
    {
        uint down = 0x0201, up = 0x0202, dbl = 0x0203; int mk = 0x0001;
        if (button == "right") { down = 0x0204; up = 0x0205; dbl = 0x0206; mk = 0x0002; }
        if (button == "middle") { down = 0x0207; up = 0x0208; dbl = 0x0209; mk = 0x0010; }
        var lp = LParam(x, y);
        PostMessageW(hwnd, 0x0200, (IntPtr)modifiersMk, lp);
        for (var i = 0; i < count; i++)
        {
            PostMessageW(hwnd, i == 1 ? dbl : down, (IntPtr)(mk | modifiersMk), lp);
            PostMessageW(hwnd, up, (IntPtr)modifiersMk, lp);
        }
    }

    public static void Move(IntPtr hwnd, int x, int y) => PostMessageW(hwnd, 0x0200, IntPtr.Zero, LParam(x, y));
    public static void Down(IntPtr hwnd, int x, int y) => PostMessageW(hwnd, 0x0201, (IntPtr)1, LParam(x, y));
    public static void DragTo(IntPtr hwnd, int x, int y) => PostMessageW(hwnd, 0x0200, (IntPtr)1, LParam(x, y));
    public static void Up(IntPtr hwnd, int x, int y) => PostMessageW(hwnd, 0x0202, IntPtr.Zero, LParam(x, y));

    public static void Wheel(IntPtr hwnd, int screenX, int screenY, int delta, bool horizontal, int mk)
    {
        PostMessageW(hwnd, horizontal ? 0x020Eu : 0x020Au, (IntPtr)(((delta & 0xFFFF) << 16) | mk), LParam(screenX, screenY));
    }

    static bool Extended(int vk) => vk is 0x21 or 0x22 or 0x23 or 0x24 or 0x25 or 0x26 or 0x27 or 0x28 or 0x2D or 0x2E or 0x5D or 0x6F;

    /// Key with modifiers: the modifier state is put into the app thread's keyboard state (AttachThreadInput +
    /// SetKeyboardState), the key goes as sent WM_KEYDOWN/WM_KEYUP (WM_SYSKEY* with Alt), then the state is restored.
    public static string Key(IntPtr hwnd, int vk, bool ctrl, bool shift, bool alt, bool sendChar, char ch)
    {
        var appThread = Thread(hwnd);
        var me = GetCurrentThreadId();
        var attached = AttachThreadInput(me, appThread, true);
        var saved = new byte[256];
        GetKeyboardState(saved);
        var state = (byte[])saved.Clone();
        void Set(int key, bool on) { state[key] = (byte)(on ? 0x80 : 0); }
        Set(0x11, ctrl); Set(0xA2, ctrl); Set(0x10, shift); Set(0xA0, shift); Set(0x12, alt); Set(0xA4, alt);
        SetKeyboardState(state);
        try
        {
            var scan = MapVirtualKeyW((uint)vk, 0);
            long lp = 1L | ((long)scan << 16) | (Extended(vk) ? (1L << 24) : 0L) | (alt ? (1L << 29) : 0L);
            uint kd = alt ? 0x0104u : 0x0100u, ku = alt ? 0x0105u : 0x0101u;
            SendMessageTimeoutW(hwnd, kd, (IntPtr)vk, (IntPtr)lp, 0x2, 5000, out _);
            if (sendChar) SendMessageTimeoutW(hwnd, 0x0102, (IntPtr)ch, (IntPtr)lp, 0x2, 5000, out _);
            SendMessageTimeoutW(hwnd, ku, (IntPtr)vk, (IntPtr)(lp | 0xC0000000L), 0x2, 5000, out _);
        }
        finally
        {
            SetKeyboardState(saved);
            if (attached) AttachThreadInput(me, appThread, false);
        }
        return attached ? "attached" : "not-attached";
    }

    /// Click with Ctrl/Shift held: the modifier state is put into the app thread's keyboard state while the mouse
    /// messages are sent (not posted), so the app reads the modifiers when it handles them.
    public static void ClickHeld(IntPtr hwnd, int x, int y, bool ctrl, bool shift)
    {
        var appThread = Thread(hwnd); var me = GetCurrentThreadId();
        var attached = AttachThreadInput(me, appThread, true);
        var saved = new byte[256]; GetKeyboardState(saved);
        var state = (byte[])saved.Clone();
        state[0x11] = state[0xA2] = (byte)(ctrl ? 0x80 : 0); state[0x10] = state[0xA0] = (byte)(shift ? 0x80 : 0);
        SetKeyboardState(state);
        try
        {
            int mk = (ctrl ? 0x8 : 0) | (shift ? 0x4 : 0); var lp = LParam(x, y);
            SendMessageTimeoutW(hwnd, 0x0200, (IntPtr)mk, lp, 0x2, 5000, out _);
            SendMessageTimeoutW(hwnd, 0x0201, (IntPtr)(mk | 1), lp, 0x2, 5000, out _);
            SendMessageTimeoutW(hwnd, 0x0202, (IntPtr)mk, lp, 0x2, 5000, out _);
        }
        finally { SetKeyboardState(saved); if (attached) AttachThreadInput(me, appThread, false); }
    }

    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern short VkKeyScanW(char ch);

    /// Types like a keyboard: for every UTF-16 unit WM_KEYDOWN (its virtual key, or VK_PACKET for characters without
    /// one), WM_CHAR, WM_KEYUP, all sent so they are handled in order.
    public static void Text(IntPtr hwnd, string text)
    {
        foreach (var ch in text)
        {
            var scan = VkKeyScanW(ch);
            int vk = (scan == -1 || char.IsSurrogate(ch) || ch > 0x7E) ? 0xE7 : (scan & 0xFF);
            var sc = MapVirtualKeyW((uint)vk, 0);
            long lp = 1L | ((long)sc << 16);
            SendMessageTimeoutW(hwnd, 0x0100, (IntPtr)vk, (IntPtr)lp, 0x2, 5000, out _);
            SendMessageTimeoutW(hwnd, 0x0102, (IntPtr)ch, (IntPtr)lp, 0x2, 5000, out _);
            SendMessageTimeoutW(hwnd, 0x0101, (IntPtr)vk, (IntPtr)(lp | 0xC0000000L), 0x2, 5000, out _);
        }
    }

    /// The old way (WM_CHAR only), kept for comparison.
    public static void CharsOnly(IntPtr hwnd, string text)
    {
        foreach (var ch in text)
            SendMessageTimeoutW(hwnd, 0x0102, (IntPtr)ch, (IntPtr)1, 0x2, 5000, out _);
    }

    public static int HitTest(IntPtr hwnd, int screenX, int screenY)
    {
        SendMessageTimeoutW(hwnd, 0x0084, IntPtr.Zero, LParam(screenX, screenY), 0x2, 5000, out var result);
        return (int)result;
    }

    public static void SysCommand(IntPtr hwnd, int command) => PostMessageW(hwnd, 0x0112, (IntPtr)command, IntPtr.Zero);
    public static void CloseWindow(IntPtr hwnd) => PostMessageW(hwnd, 0x0010, IntPtr.Zero, IntPtr.Zero);

    public static string Shot(IntPtr hwnd, string path, uint flags)
    {
        GetWindowRect(hwnd, out var r);
        var w = Math.Max(1, r.Right - r.Left); var h = Math.Max(1, r.Bottom - r.Top);
        using var bmp = new Bitmap(w, h, PixelFormat.Format32bppArgb);
        using (var g = Graphics.FromImage(bmp))
        {
            var hdc = g.GetHdc();
            var ok = PrintWindow(hwnd, hdc, flags);
            g.ReleaseHdc(hdc);
            if (!ok) return "PrintWindow failed";
        }
        bmp.Save(path, ImageFormat.Png);
        return w + "x" + h;
    }

    /// Probes SendInput on this (non-input) desktop with a harmless key (VK_F24 is not used by the app).
    public static string ProbeSendInput()
    {
        var inputs = new INPUT[2];
        inputs[0].type = 1; inputs[0].ki.wVk = 0x87;
        inputs[1].type = 1; inputs[1].ki.wVk = 0x87; inputs[1].ki.dwFlags = 2;
        var sent = SendInput(2, inputs, Marshal.SizeOf<INPUT>());
        var err = Marshal.GetLastWin32Error();
        var name = new StringBuilder(256);
        GetUserObjectInformationW(GetThreadDesktop(GetCurrentThreadId()), 2, name, 256, out _);
        var input = OpenInputDesktop(0, false, 0x0100);
        return "SendInput sent=" + sent + " lastError=" + err + " threadDesktop=" + name + " openInputDesktop=" + (input == IntPtr.Zero ? "denied" : "ok");
    }
}
'@
[void][QaNative]::SetThreadDpiAwarenessContext([IntPtr]-4) # per-monitor v2: physical pixels like UI Automation
} catch { Log "setup failed: $_"; throw }

$A = [System.Windows.Automation.AutomationElement]
$TreeScope = [System.Windows.Automation.TreeScope]

function Get-AppWindows { @([QaNative]::AppWindows($AppPid, $true) | Where-Object { [QaNative]::Class($_) -like 'Avalonia*' }) }

function Get-MainWindow {
    $list = [QaNative]::AppWindows($AppPid, $true) | Where-Object { [QaNative]::Class($_) -like 'Avalonia*' }
    $best = $null; $bestArea = 0
    foreach ($h in $list) {
        $r = [QaNative]::Rect($h); $area = ($r.Right - $r.Left) * ($r.Bottom - $r.Top)
        if ($area -gt $bestArea) { $best = $h; $bestArea = $area }
    }
    return $best
}

function Describe-Window([IntPtr] $h) {
    $r = [QaNative]::Rect($h); $c = [QaNative]::Client($h)
    [ordered]@{ hwnd = [int64]$h; class = [QaNative]::Class($h); title = [QaNative]::Text($h); visible = [QaNative]::IsWindowVisible($h)
        rect = @($r.Left, $r.Top, $r.Right, $r.Bottom); client = @($c.Right, $c.Bottom); iconic = [QaNative]::IsIconic($h)
        zoomed = [QaNative]::IsZoomed($h); dpi = [QaNative]::GetDpiForWindow($h) }
}

function Get-Patterns($el) {
    ($el.GetSupportedPatterns() | ForEach-Object { $_.ProgrammaticName -replace 'PatternIdentifiers\.Pattern$', '' }) -join ','
}

function Describe-Element($el, [int] $depth) {
    $c = $el.Current
    $r = $c.BoundingRectangle
    $o = [ordered]@{ d = $depth; type = $c.ControlType.ProgrammaticName -replace '^ControlType\.', ''; name = $c.Name; id = $c.AutomationId
        cls = $c.ClassName; help = $c.HelpText; enabled = $c.IsEnabled; offscreen = $c.IsOffscreen; focusable = $c.IsKeyboardFocusable
        focused = $c.HasKeyboardFocus; accel = $c.AcceleratorKey; access = $c.AccessKey
        rect = if ($r.IsEmpty) { $null } else { @([int]$r.X, [int]$r.Y, [int]$r.Width, [int]$r.Height) }; patterns = (Get-Patterns $el) }
    try { $vp = $el.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern); $o.value = $vp.Current.Value } catch {}
    try { $tp = $el.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern); $o.toggle = "$($tp.Current.ToggleState)" } catch {}
    try { $sp = $el.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern); $o.selected = $sp.Current.IsSelected } catch {}
    try { $ep = $el.GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern); $o.expand = "$($ep.Current.ExpandCollapseState)" } catch {}
    return $o
}

function Walk($el, [int] $depth, [int] $max, [System.Collections.Generic.List[object]] $out) {
    $out.Add((Describe-Element $el $depth))
    if ($depth -ge $max) { return }
    $walker = [System.Windows.Automation.TreeWalker]::ControlViewWalker
    $child = $walker.GetFirstChild($el)
    while ($child) {
        Walk $child ($depth + 1) $max $out
        $child = $walker.GetNextSibling($child)
    }
}

function Get-Roots {
    $roots = @()
    $hs = @(Get-AppWindows) + @([QaNative]::AppWindows($AppPid, $true) | Where-Object { [QaNative]::Class($_) -eq '#32770' })
    foreach ($h in $hs) { try { $roots += $A::FromHandle($h) } catch {} }
    return $roots
}

function Find-Elements($cmd) {
    $found = @()
    foreach ($root in (Get-Roots)) {
        $all = $root.FindAll($TreeScope::Descendants -bor $TreeScope::Element, [System.Windows.Automation.Condition]::TrueCondition)
        foreach ($el in $all) {
            $c = $el.Current
            if ($cmd.name -and $c.Name -ne $cmd.name) { continue }
            if ($cmd.nameLike -and $c.Name -notlike $cmd.nameLike) { continue }
            if ($cmd.id -and $c.AutomationId -ne $cmd.id) { continue }
            if ($cmd.type -and ($c.ControlType.ProgrammaticName -replace '^ControlType\.', '') -ne $cmd.type) { continue }
            if ($cmd.onscreen -and $c.IsOffscreen) { continue }
            $found += $el
        }
    }
    return $found
}

function Find-One($cmd) {
    $found = @(Find-Elements $cmd)
    $index = if ($null -ne $cmd.index) { [int]$cmd.index } else { 0 }
    if ($found.Count -le $index) { throw "element not found: $($cmd | ConvertTo-Json -Compress) (matches: $($found.Count))" }
    return $found[$index]
}

<# Window at a screen point among the app's visible windows (z-order). #>
function Window-At([int] $sx, [int] $sy) {
    foreach ($h in (Get-AppWindows)) {
        $r = [QaNative]::Rect($h)
        if ($sx -ge $r.Left -and $sx -lt $r.Right -and $sy -ge $r.Top -and $sy -lt $r.Bottom) { return $h }
    }
    return (Get-MainWindow)
}

function To-Client([IntPtr] $h, [int] $sx, [int] $sy) {
    $p = New-Object QaNative+POINT; $p.X = $sx; $p.Y = $sy
    [void][QaNative]::ScreenToClient($h, [ref] $p)
    return $p
}

function Element-Point($cmd) {
    $el = Find-One $cmd
    $r = $el.Current.BoundingRectangle
    $fx = if ($null -ne $cmd.fx) { [double]$cmd.fx } else { 0.5 }
    $fy = if ($null -ne $cmd.fy) { [double]$cmd.fy } else { 0.5 }
    $sx = [int]($r.X + $r.Width * $fx) + [int]($cmd.dx ?? 0); $sy = [int]($r.Y + $r.Height * $fy) + [int]($cmd.dy ?? 0)
    return @{ sx = $sx; sy = $sy; el = $el }
}

$vkMap = @{ F1 = 0x70; F2 = 0x71; F3 = 0x72; F4 = 0x73; F5 = 0x74; F6 = 0x75; F7 = 0x76; F8 = 0x77; F9 = 0x78; F10 = 0x79; F11 = 0x7A; F12 = 0x7B
    Enter = 0x0D; Escape = 0x1B; Esc = 0x1B; Tab = 0x09; Space = 0x20; Up = 0x26; Down = 0x28; Left = 0x25; Right = 0x27; Home = 0x24; End = 0x23
    PageUp = 0x21; PageDown = 0x22; Delete = 0x2E; Back = 0x08; Backspace = 0x08; Insert = 0x2D; Apps = 0x5D; Comma = 0xBC; OemComma = 0xBC }

function Resolve-Vk([string] $key) {
    if ($vkMap.ContainsKey($key)) { return $vkMap[$key] }
    if ($key.Length -eq 1) { return [int][char]$key.ToUpperInvariant() }
    throw "unknown key $key"
}

function Target-Window($cmd) {
    if ($cmd.hwnd) { return [IntPtr][int64]$cmd.hwnd }
    if ($cmd.popup) {
        $main = Get-MainWindow
        foreach ($h in (Get-AppWindows)) { if ($h -ne $main) { return $h } }
    }
    return (Get-MainWindow)
}

function Run-Command($cmd) {
    $r = [ordered]@{ qid = $cmd.qid; ok = $true }
    switch ($cmd.op) {
        'ping' { $r.pid = $PID }
        'windows' { $r.windows = @([QaNative]::AppWindows($AppPid, -not $cmd.all) | ForEach-Object { Describe-Window $_ }) }
        'tree' {
            $out = [System.Collections.Generic.List[object]]::new()
            $max = if ($cmd.depth) { [int]$cmd.depth } else { 60 }
            foreach ($root in (Get-Roots)) { Walk $root 0 $max $out }
            if ($cmd.file) { $out | ForEach-Object { $_ | ConvertTo-Json -Compress -Depth 4 } | Set-Content -LiteralPath $cmd.file -Encoding utf8; $r.count = $out.Count }
            else { $r.elements = $out }
        }
        'find' { $r.elements = @(Find-Elements $cmd | ForEach-Object { Describe-Element $_ 0 }) }
        'invoke' { (Find-One $cmd).GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke() }
        'toggle' { (Find-One $cmd).GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Toggle() }
        'select' { (Find-One $cmd).GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Select() }
        'addselect' { (Find-One $cmd).GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).AddToSelection() }
        'expand' { (Find-One $cmd).GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern).Expand() }
        'collapse' { (Find-One $cmd).GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern).Collapse() }
        'setvalue' { (Find-One $cmd).GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).SetValue([string]$cmd.value) }
        'focus' { (Find-One $cmd).SetFocus() }
        'focused' { $f = $A::FocusedElement; $r.element = if ($f) { Describe-Element $f 0 } else { $null } }
        'click' {
            # Client pixels of the target window, or a UIA element (by name/id) with fractional offset.
            if ($cmd.name -or $cmd.id -or $cmd.nameLike) { $p = Element-Point $cmd; $h = Window-At $p.sx $p.sy; $c = To-Client $h $p.sx $p.sy }
            elseif ($null -ne $cmd.sx) { $h = Window-At ([int]$cmd.sx) ([int]$cmd.sy); $c = To-Client $h ([int]$cmd.sx) ([int]$cmd.sy) }
            else { $h = Target-Window $cmd; $c = New-Object QaNative+POINT; $c.X = [int]$cmd.x; $c.Y = [int]$cmd.y }
            $mk = 0; if ($cmd.ctrl) { $mk = $mk -bor 0x8 }; if ($cmd.shift) { $mk = $mk -bor 0x4 }
            $button = if ($cmd.button) { [string]$cmd.button } else { 'left' }
            $count = if ($cmd.count) { [int]$cmd.count } else { 1 }
            if ($cmd.ctrl -or $cmd.shift) { [QaNative]::ClickHeld($h, $c.X, $c.Y, [bool]$cmd.ctrl, [bool]$cmd.shift) }
            else { [QaNative]::Click($h, $c.X, $c.Y, $button, $count, $mk) }
            $r.at = @($c.X, $c.Y); $r.hwnd = [int64]$h
        }
        'hover' {
            if ($cmd.name -or $cmd.id -or $cmd.nameLike) { $p = Element-Point $cmd; $h = Window-At $p.sx $p.sy; $c = To-Client $h $p.sx $p.sy }
            else { $h = Target-Window $cmd; $c = New-Object QaNative+POINT; $c.X = [int]$cmd.x; $c.Y = [int]$cmd.y }
            [QaNative]::Move($h, $c.X, $c.Y); $r.at = @($c.X, $c.Y)
        }
        'drag' {
            $h = Target-Window $cmd
            [QaNative]::Move($h, [int]$cmd.x1, [int]$cmd.y1); [QaNative]::Down($h, [int]$cmd.x1, [int]$cmd.y1)
            $steps = 8
            for ($i = 1; $i -le $steps; $i++) {
                [QaNative]::DragTo($h, [int]($cmd.x1 + ($cmd.x2 - $cmd.x1) * $i / $steps), [int]($cmd.y1 + ($cmd.y2 - $cmd.y1) * $i / $steps)); Start-Sleep -Milliseconds 30
            }
            [QaNative]::Up($h, [int]$cmd.x2, [int]$cmd.y2)
        }
        'wheel' {
            if ($cmd.name -or $cmd.id) { $p = Element-Point $cmd; $sx = $p.sx; $sy = $p.sy; $h = Window-At $sx $sy }
            else { $h = Target-Window $cmd; $pt = New-Object QaNative+POINT; $pt.X = [int]$cmd.x; $pt.Y = [int]$cmd.y; [void][QaNative]::ClientToScreen($h, [ref]$pt); $sx = $pt.X; $sy = $pt.Y }
            $c = To-Client $h $sx $sy; [QaNative]::Move($h, $c.X, $c.Y)
            $mk = 0; if ($cmd.shift) { [void][QaNative]::Key($h, 0x87, $false, $true, $false, $false, [char]0); $mk = 0x4 }
            [QaNative]::Wheel($h, $sx, $sy, [int]$cmd.delta, [bool]$cmd.horizontal, $mk)
        }
        'key' {
            $h = Target-Window $cmd
            $vk = Resolve-Vk ([string]$cmd.key)
            $count = if ($cmd.count) { [int]$cmd.count } else { 1 }
            for ($i = 0; $i -lt $count; $i++) {
                $r.state = [QaNative]::Key($h, $vk, [bool]$cmd.ctrl, [bool]$cmd.shift, [bool]$cmd.alt, $false, [char]0)
                if ($cmd.delay) { Start-Sleep -Milliseconds ([int]$cmd.delay) }
            }
        }
        'text' { [QaNative]::Text((Target-Window $cmd), [string]$cmd.text) }
        'shot' {
            $h = Target-Window $cmd
            $flags = if ($null -ne $cmd.flags) { [uint32]$cmd.flags } else { 2 }
            $r.size = [QaNative]::Shot($h, [string]$cmd.file, $flags); $r.file = $cmd.file
        }
        'shotdc' { $r.size = [QaNative]::ShotDc((Target-Window $cmd), [string]$cmd.file); $r.file = $cmd.file }
        'shotall' {
            $i = 0; $r.files = @()
            foreach ($h in (Get-AppWindows)) {
                $file = $cmd.file -replace '\.png$', ("-{0}.png" -f $i); [void][QaNative]::Shot($h, $file, 2); $r.files += $file; $i++
            }
        }
        'state' {
            $h = Get-MainWindow
            switch ($cmd.value) { 'max' { [QaNative]::SysCommand($h, 0xF030) } 'min' { [QaNative]::SysCommand($h, 0xF020) } 'restore' { [QaNative]::SysCommand($h, 0xF120) } 'close' { [QaNative]::CloseWindow($h) } }
        }
        'size' {
            $h = Get-MainWindow
            $x = if ($null -ne $cmd.left) { [int]$cmd.left } else { 0 }; $y = if ($null -ne $cmd.top) { [int]$cmd.top } else { 0 }
            [void][QaNative]::SetWindowPos($h, [IntPtr]::Zero, $x, $y, [int]$cmd.w, [int]$cmd.h, 0x0014) # NOZORDER|NOACTIVATE
            Start-Sleep -Milliseconds 300
            $r.window = Describe-Window $h
        }
        'hittest' {
            $h = Get-MainWindow
            $pt = New-Object QaNative+POINT; $pt.X = [int]$cmd.x; $pt.Y = [int]$cmd.y; [void][QaNative]::ClientToScreen($h, [ref]$pt)
            $r.hit = [QaNative]::HitTest($h, $pt.X, $pt.Y)
        }
        'activate' { $h = Get-MainWindow; $r.fg = [QaNative]::SetForegroundWindow($h); $r.foreground = [int64][QaNative]::GetForegroundWindow() }
        'probe' { $r.sendInput = [QaNative]::ProbeSendInput() }
        'post' { [void][QaNative]::PostMessageW([IntPtr][int64]$cmd.hwnd, [uint32]$cmd.msg, [IntPtr][int64]$cmd.w, [IntPtr][int64]$cmd.l) }
        'eval' { $r.out = (& ([scriptblock]::Create([string]$cmd.script)) | Out-String) }
        'quit' { $r.bye = $true }
        default { throw "unknown op $($cmd.op)" }
    }
    return $r
}

$cmdFile = Join-Path $Session 'cmd.json'
$resFile = Join-Path $Session 'res.json'
Set-Content (Join-Path $Session 'driver-ready.txt') $PID
while ($true) {
    if (Test-Path -LiteralPath $cmdFile) {
        $text = $null
        try { $text = Get-Content -LiteralPath $cmdFile -Raw; Remove-Item -LiteralPath $cmdFile } catch { Start-Sleep -Milliseconds 20; continue }
        $cmd = $text | ConvertFrom-Json
        try { $res = Run-Command $cmd }
        catch { $res = [ordered]@{ qid = $cmd.qid; ok = $false; error = "$_" }; Log "error in $($cmd.op): $_" }
        $tmp = "$resFile.tmp"
        $res | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $tmp -Encoding utf8
        Move-Item -LiteralPath $tmp $resFile -Force
        if ($cmd.op -eq 'quit') { break }
    }
    Start-Sleep -Milliseconds 25
}
