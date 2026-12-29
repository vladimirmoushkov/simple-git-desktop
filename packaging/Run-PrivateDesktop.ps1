<#
.SYNOPSIS
  Runs the Avalonia prototype's in-app bench scenario N times on a private Win32 desktop.

.DESCRIPTION
  Each run creates a new desktop (CreateDesktop) and starts the app with STARTUPINFO.lpDesktop set to it,
  inside a job object that kills the whole process tree when the run ends. Nothing appears on the
  interactive desktop and focus is never taken. Each run writes one trace contract v1 JSONL file.

.EXAMPLE
  ./Run-PrivateDesktop.ps1 -Exe artifacts/prototype/win-x64/SimpleGit.Desktop.exe `
      -Repo C:\dev\reference-repo -Scenario cold-first-diff -Runs 10 -Out artifacts/prototype/runs/win
#>
param(
    [Parameter(Mandatory)] [string] $Exe,
    [Parameter(Mandatory)] [string] $Repo,
    [Parameter(Mandatory)] [string] $Scenario,
    [int] $Runs = 10,
    [Parameter(Mandatory)] [string] $Out,
    [int] $TimeoutSeconds = 180,
    [int] $WarmupRuns = 1,
    [hashtable] $Environment = @{}
)

$ErrorActionPreference = 'Stop'
if (-not ('SgPrivateDesktop' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;

public static class SgPrivateDesktop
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
    [DllImport("kernel32.dll", SetLastError = true)] static extern uint WaitForSingleObject(IntPtr handle, uint ms);
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool GetExitCodeProcess(IntPtr process, out uint code);
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool CloseHandle(IntPtr handle);

    /// Returns the exit code, or -1 when the run timed out and the job was terminated.
    public static int Run(string exe, string arguments, string environmentBlock, string workingDirectory, int timeoutMs)
    {
        var name = "simplegit-proto-" + Environment.TickCount64;
        var desktop = CreateDesktopW(name, IntPtr.Zero, IntPtr.Zero, 0, 0x01FF | 0x000F0000, IntPtr.Zero);
        if (desktop == IntPtr.Zero) throw new Win32Exception(Marshal.GetLastWin32Error(), "CreateDesktop");
        var job = CreateJobObjectW(IntPtr.Zero, null);
        var limit = new EXTENDED_LIMIT(); limit.Basic.LimitFlags = 0x2000; // KILL_ON_JOB_CLOSE
        SetInformationJobObject(job, 9, ref limit, Marshal.SizeOf<EXTENDED_LIMIT>());
        var desktopName = Marshal.StringToHGlobalUni(@"WinSta0\" + name);
        var env = Marshal.StringToHGlobalUni(environmentBlock);
        try
        {
            var si = new STARTUPINFOW { cb = Marshal.SizeOf<STARTUPINFOW>(), lpDesktop = desktopName };
            var cmd = new StringBuilder("\"" + exe + "\" " + arguments);
            if (!CreateProcessW(exe, cmd, IntPtr.Zero, IntPtr.Zero, false, 0x4 | 0x400, env, workingDirectory, ref si, out var pi))
                throw new Win32Exception(Marshal.GetLastWin32Error(), "CreateProcess");
            AssignProcessToJobObject(job, pi.hProcess);
            ResumeThread(pi.hThread);
            CloseHandle(pi.hThread);
            var finished = WaitForSingleObject(pi.hProcess, (uint)timeoutMs) == 0;
            uint code = 0;
            if (finished) GetExitCodeProcess(pi.hProcess, out code);
            TerminateJobObject(job, 1); // also ends any Git child left behind
            CloseHandle(pi.hProcess);
            return finished ? (int)code : -1;
        }
        finally
        {
            Marshal.FreeHGlobal(desktopName);
            Marshal.FreeHGlobal(env);
            CloseHandle(job);
            CloseDesktop(desktop);
        }
    }
}
'@
}

$exePath = (Resolve-Path $Exe).Path
New-Item -ItemType Directory -Force $Out | Out-Null
$outPath = (Resolve-Path $Out).Path
$settings = Join-Path $outPath "settings-$Scenario.json"
Remove-Item $settings -ErrorAction SilentlyContinue

function Invoke-Run([string] $trace) {
    $vars = @{}
    foreach ($entry in [System.Environment]::GetEnvironmentVariables().GetEnumerator()) { $vars[$entry.Key] = $entry.Value }
    $vars['SIMPLE_GIT_DESKTOP_BENCH'] = $Scenario
    $vars['SIMPLE_GIT_DESKTOP_PERF_TRACE'] = $trace
    $vars['SIMPLE_GIT_DESKTOP_SETTINGS_PATH'] = $settings
    foreach ($key in $Environment.Keys) { $vars[$key] = $Environment[$key] }
    $block = (($vars.GetEnumerator() | Sort-Object Key | ForEach-Object { "$($_.Key)=$($_.Value)" }) -join "`0") + "`0`0"
    return [SgPrivateDesktop]::Run($exePath, "`"$Repo`"", $block, (Split-Path $exePath), $TimeoutSeconds * 1000)
}

for ($run = 0; $run -lt $WarmupRuns; $run++) {
    $trace = Join-Path $outPath "$Scenario-warmup-$run.jsonl"
    Remove-Item $trace -ErrorAction SilentlyContinue
    $code = Invoke-Run $trace
    Write-Host "warmup $run exit $code"
}
for ($run = 1; $run -le $Runs; $run++) {
    $trace = Join-Path $outPath ("{0}-{1:00}.jsonl" -f $Scenario, $run)
    Remove-Item $trace -ErrorAction SilentlyContinue
    $code = Invoke-Run $trace
    Write-Host ("run {0:00} exit {1} -> {2}" -f $run, $code, $trace)
}
