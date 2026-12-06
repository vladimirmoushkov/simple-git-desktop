<#
.SYNOPSIS
  QA host: runs the packaged app and a QA driver together on a private Win32 desktop.

.DESCRIPTION
  Creates a new desktop (CreateDesktop) and starts the app on it (STARTUPINFO.lpDesktop), inside a job object that kills
  the whole process tree when the session ends (KILL_ON_JOB_CLOSE). Then starts QaDriver.ps1 on the same desktop, in the
  same job, so the driver can enumerate the app's windows, use UI Automation, post window messages and capture the
  windows with PrintWindow. Nothing appears on the interactive desktop; the user's screen is never captured.

  The session folder is the command channel (see QaClient.psm1). The session ends when a file named "stop" appears in
  it, when the app exits (after a 5 s grace for the driver), or after -TimeoutMinutes. Only processes in this job are
  ever terminated.
#>
param(
    [Parameter(Mandatory)] [string] $Exe,
    [string[]] $AppArgs = @(),
    [Parameter(Mandatory)] [string] $Session,
    [hashtable] $Environment = @{},
    [int] $TimeoutMinutes = 120,
    # Seconds the job (and any Git the app left running) stays alive after the app exits; a "stop" file ends it early.
    [int] $HoldAfterExit = 5
)
$ErrorActionPreference = 'Stop'
if (-not ('GwcQaHost' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;

public static class GwcQaHost
{
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct STARTUPINFOW { public int cb; public IntPtr lpReserved, lpDesktop, lpTitle; public int dwX, dwY, dwXSize, dwYSize, dwXCountChars, dwYCountChars, dwFillAttribute, dwFlags; public short wShowWindow, cbReserved2; public IntPtr lpReserved2, hStdInput, hStdOutput, hStdError; }
    [StructLayout(LayoutKind.Sequential)]
    struct PROCESS_INFORMATION { public IntPtr hProcess, hThread; public int dwProcessId, dwThreadId; }
    [StructLayout(LayoutKind.Sequential)]
    struct BASIC_LIMIT { public long a, b; public uint LimitFlags; public UIntPtr c, d; public uint e; public UIntPtr f; public uint g, h; }
    [StructLayout(LayoutKind.Sequential)]
    struct IO_COUNTERS { public ulong a, b, c, d, e, f; }
    [StructLayout(LayoutKind.Sequential)]
    struct EXTENDED_LIMIT { public BASIC_LIMIT Basic; public IO_COUNTERS Io; public UIntPtr a, b, c, d; }

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern IntPtr CreateDesktopW(string name, IntPtr device, IntPtr mode, uint flags, uint access, IntPtr attributes);
    [DllImport("user32.dll", SetLastError = true)] static extern bool CloseDesktop(IntPtr desktop);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern bool CreateProcessW(string app, StringBuilder cmd, IntPtr pa, IntPtr ta, bool inherit, uint flags, IntPtr env, string dir, ref STARTUPINFOW si, out PROCESS_INFORMATION pi);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern IntPtr CreateJobObjectW(IntPtr a, string name);
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool SetInformationJobObject(IntPtr job, int cls, ref EXTENDED_LIMIT info, int size);
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool AssignProcessToJobObject(IntPtr job, IntPtr process);
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool TerminateJobObject(IntPtr job, uint code);
    [DllImport("kernel32.dll", SetLastError = true)] static extern uint ResumeThread(IntPtr thread);
    [DllImport("kernel32.dll", SetLastError = true)] public static extern uint WaitForSingleObject(IntPtr handle, uint ms);
    [DllImport("kernel32.dll", SetLastError = true)] public static extern bool GetExitCodeProcess(IntPtr process, out uint code);
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool CloseHandle(IntPtr handle);

    public static IntPtr Desktop, Job;
    public static string DesktopName;

    public static void Open()
    {
        DesktopName = "gwc-qa-" + Environment.TickCount64;
        Desktop = CreateDesktopW(DesktopName, IntPtr.Zero, IntPtr.Zero, 0, 0x01FF | 0x000F0000, IntPtr.Zero);
        if (Desktop == IntPtr.Zero) throw new Win32Exception(Marshal.GetLastWin32Error(), "CreateDesktop");
        Job = CreateJobObjectW(IntPtr.Zero, null);
        var limit = new EXTENDED_LIMIT(); limit.Basic.LimitFlags = 0x2000; // KILL_ON_JOB_CLOSE
        SetInformationJobObject(Job, 9, ref limit, Marshal.SizeOf<EXTENDED_LIMIT>());
    }

    /// Starts a process suspended on the private desktop, assigns it to the job, resumes it. Returns (process handle, pid).
    public static IntPtr Start(string exe, string commandLine, string environmentBlock, string dir, bool noWindow, out int pid)
    {
        var desktopName = Marshal.StringToHGlobalUni(@"WinSta0\" + DesktopName);
        var env = environmentBlock == null ? IntPtr.Zero : Marshal.StringToHGlobalUni(environmentBlock);
        try
        {
            var si = new STARTUPINFOW { cb = Marshal.SizeOf<STARTUPINFOW>(), lpDesktop = desktopName };
            var cmd = new StringBuilder(commandLine);
            uint flags = 0x4 | 0x400 | (noWindow ? 0x08000000u : 0u); // SUSPENDED | UNICODE_ENVIRONMENT | NO_WINDOW
            if (!CreateProcessW(string.IsNullOrEmpty(exe) ? null : exe, cmd, IntPtr.Zero, IntPtr.Zero, false, flags, env, dir, ref si, out var pi))
                { var err = Marshal.GetLastWin32Error(); throw new Win32Exception(err, "CreateProcess " + exe + " error " + err); }
            AssignProcessToJobObject(Job, pi.hProcess);
            ResumeThread(pi.hThread);
            CloseHandle(pi.hThread);
            pid = pi.dwProcessId;
            return pi.hProcess;
        }
        finally
        {
            Marshal.FreeHGlobal(desktopName);
            if (env != IntPtr.Zero) Marshal.FreeHGlobal(env);
        }
    }

    public static void Close()
    {
        TerminateJobObject(Job, 1);
        CloseHandle(Job);
        CloseDesktop(Desktop);
    }
}
'@
}

New-Item -ItemType Directory -Force $Session | Out-Null
$Session = (Resolve-Path $Session).Path
Remove-Item (Join-Path $Session 'stop'), (Join-Path $Session 'host.json'), (Join-Path $Session 'cmd.json'), (Join-Path $Session 'res.json') -ErrorAction SilentlyContinue
$exePath = (Resolve-Path $Exe).Path
$log = Join-Path $Session 'host.log'
function Log([string] $text) { Add-Content -LiteralPath $log -Value ("{0:HH:mm:ss.fff} {1}" -f (Get-Date), $text) }

function Get-Block([hashtable] $extra) {
    $vars = @{}
    foreach ($entry in [System.Environment]::GetEnvironmentVariables().GetEnumerator()) { $vars[$entry.Key] = $entry.Value }
    foreach ($key in $extra.Keys) { $vars[$key] = $extra[$key] }
    return (($vars.GetEnumerator() | Sort-Object Key | ForEach-Object { "$($_.Key)=$($_.Value)" }) -join "`0") + "`0`0"
}

[GwcQaHost]::Open()
try {
    $quoted = ($AppArgs | ForEach-Object { '"' + $_ + '"' }) -join ' '
    $appPid = 0
    $appHandle = [GwcQaHost]::Start($exePath, "`"$exePath`" $quoted", (Get-Block $Environment), (Split-Path $exePath), $false, [ref] $appPid)
    Log "desktop $([GwcQaHost]::DesktopName); app pid $appPid; args $quoted"

    $pwsh = Join-Path $PSHOME 'pwsh.exe'
    $driver = Join-Path $PSScriptRoot 'QaDriver.ps1'
    $driverPid = 0
    $driverCmd = "`"$pwsh`" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File `"$driver`" -Session `"$Session`" -AppPid $appPid"
    $driverHandle = [GwcQaHost]::Start($pwsh, $driverCmd, (Get-Block @{}), $PSScriptRoot, $true, [ref] $driverPid)
    Log "driver pid $driverPid"
    @{ desktop = [GwcQaHost]::DesktopName; appPid = $appPid; driverPid = $driverPid; started = (Get-Date).ToString('o') } |
        ConvertTo-Json | Set-Content (Join-Path $Session 'host.json')

    $deadline = (Get-Date).AddMinutes($TimeoutMinutes)
    while ((Get-Date) -lt $deadline) {
        if (Test-Path (Join-Path $Session 'stop')) { Log 'stop requested'; break }
        if ([GwcQaHost]::WaitForSingleObject($appHandle, 0) -eq 0) {
            $code = 0u; [void][GwcQaHost]::GetExitCodeProcess($appHandle, [ref] $code)
            Log "app exited with code $code"
            Set-Content (Join-Path $Session 'app-exit.txt') "$code"
            $hold = (Get-Date).AddSeconds($HoldAfterExit)
            while ((Get-Date) -lt $hold -and -not (Test-Path (Join-Path $Session 'stop'))) { Start-Sleep -Milliseconds 200 }
            break
        }
        Start-Sleep -Milliseconds 200
    }
}
finally {
    # The Store-packaged pwsh can leave the job object; end the driver this session started by its PID.
    if ($driverPid) { Stop-Process -Id $driverPid -Force -ErrorAction SilentlyContinue }
    [GwcQaHost]::Close()
    Log 'session closed (job terminated, desktop closed)'
    Set-Content (Join-Path $Session 'closed.txt') (Get-Date).ToString('o')
}
