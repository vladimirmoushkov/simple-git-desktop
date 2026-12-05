using System.Collections.Concurrent;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Runtime.Versioning;
using System.Text;

namespace GitWorktreeClient.Bench.Runner;

/// <summary>One process observed in the target's job (the app and every descendant).</summary>
internal sealed record ChildProcess(int Pid, int ParentPid, string Image, string CommandLine, double? StartUtc, double? EndUtc, int? ExitCode);

/// <summary>
/// Launches the target on a private desktop (CreateDesktop + STARTUPINFO.lpDesktop) inside a job object.
/// The job's completion port reports every process created in the tree, so Git child processes are observed
/// from outside the app with kernel creation/exit times and exit codes. Closing the job kills the whole tree.
/// </summary>
[SupportedOSPlatform("windows")]
internal sealed class WindowsLauncher : IDisposable
{
    private readonly IntPtr _desktop;
    private readonly string _desktopName;
    private readonly IntPtr _job;
    private readonly IntPtr _port;
    private readonly Thread _portThread;
    private readonly ConcurrentDictionary<int, Tracked> _tracked = new();
    private readonly List<ChildProcess> _finished = [];
    private volatile bool _stopping;
    private IntPtr _process;
    private long _systemIdle, _systemKernel, _systemUser;

    private sealed class Tracked
    {
        public int Pid, ParentPid;
        public IntPtr Handle;
        public string Image = "", CommandLine = "";
    }

    public int ProcessId { get; private set; }

    public WindowsLauncher(bool privateDesktop)
    {
        _desktopName = $"gwc-bench-{Environment.ProcessId}-{Environment.TickCount64}";
        if (privateDesktop)
        {
            _desktop = CreateDesktopW(_desktopName, IntPtr.Zero, IntPtr.Zero, 0, DesktopAccess, IntPtr.Zero);
            if (_desktop == IntPtr.Zero)
                throw new Win32Exception(Marshal.GetLastWin32Error(), "CreateDesktop failed");
        }
        _job = CreateJobObjectW(IntPtr.Zero, null);
        if (_job == IntPtr.Zero)
            throw new Win32Exception(Marshal.GetLastWin32Error(), "CreateJobObject failed");
        var limits = new JOBOBJECT_EXTENDED_LIMIT_INFORMATION { BasicLimitInformation = { LimitFlags = 0x2000 /* KILL_ON_JOB_CLOSE */ } };
        if (!SetInformationJobObject(_job, 9, ref limits, Marshal.SizeOf<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()))
            throw new Win32Exception(Marshal.GetLastWin32Error(), "SetInformationJobObject(limits) failed");
        _port = CreateIoCompletionPort(new IntPtr(-1), IntPtr.Zero, UIntPtr.Zero, 1);
        var association = new JOBOBJECT_ASSOCIATE_COMPLETION_PORT { CompletionKey = _job, CompletionPort = _port };
        if (!SetInformationJobObject(_job, 7, ref association, Marshal.SizeOf<JOBOBJECT_ASSOCIATE_COMPLETION_PORT>()))
            throw new Win32Exception(Marshal.GetLastWin32Error(), "SetInformationJobObject(port) failed");
        _portThread = new Thread(PortLoop) { IsBackground = true, Name = "job-port", Priority = ThreadPriority.AboveNormal };
        _portThread.Start();
    }

    public string? DesktopName => _desktop == IntPtr.Zero ? null : _desktopName;

    public void Start(string exe, IReadOnlyList<string> args, IDictionary<string, string> environment, string workingDirectory)
    {
        GetSystemTimes(out _systemIdle, out _systemKernel, out _systemUser);
        var commandLine = new StringBuilder(Quote(exe));
        foreach (var arg in args)
            commandLine.Append(' ').Append(Quote(arg));
        var block = new StringBuilder();
        foreach (var (key, value) in environment.OrderBy(pair => pair.Key, StringComparer.OrdinalIgnoreCase))
            block.Append(key).Append('=').Append(value).Append('\0');
        block.Append('\0');

        var desktop = _desktop == IntPtr.Zero ? IntPtr.Zero : Marshal.StringToHGlobalUni(@"WinSta0\" + _desktopName);
        var env = Marshal.StringToHGlobalUni(block.ToString());
        try
        {
            var startup = new STARTUPINFOW { cb = Marshal.SizeOf<STARTUPINFOW>(), lpDesktop = desktop };
            const uint flags = 0x4 /* SUSPENDED */ | 0x400 /* UNICODE_ENVIRONMENT */;
            if (!CreateProcessW(exe, commandLine, IntPtr.Zero, IntPtr.Zero, false, flags, env, workingDirectory, ref startup, out var info))
                throw new Win32Exception(Marshal.GetLastWin32Error(), "CreateProcess failed");
            _process = info.hProcess;
            ProcessId = info.dwProcessId;
            if (!AssignProcessToJobObject(_job, info.hProcess))
            {
                var error = Marshal.GetLastWin32Error();
                TerminateProcess(info.hProcess, 1);
                throw new Win32Exception(error, "AssignProcessToJobObject failed");
            }
            ResumeThread(info.hThread);
            CloseHandle(info.hThread);
        }
        finally
        {
            if (desktop != IntPtr.Zero)
                Marshal.FreeHGlobal(desktop);
            Marshal.FreeHGlobal(env);
        }
    }

    public bool HasExited => _process == IntPtr.Zero || WaitForSingleObject(_process, 0) == 0;

    public bool WaitForExit(TimeSpan timeout) => _process == IntPtr.Zero || WaitForSingleObject(_process, (uint)timeout.TotalMilliseconds) == 0;

    public void Kill() => TerminateJobObject(_job, 1);

    /// <summary>CPU use during the run: whole machine vs. the target's process tree (from job accounting).</summary>
    public (double MachineBusyPercent, double TargetPercent, double OtherPercent, double TargetCpuSeconds) CpuLoad()
    {
        GetSystemTimes(out var idle, out var kernel, out var user);
        var total = (kernel - _systemKernel) + (user - _systemUser); // kernel includes idle
        var busy = total - (idle - _systemIdle);
        var accounting = new JOBOBJECT_BASIC_ACCOUNTING_INFORMATION();
        QueryInformationJobObject(_job, 1, ref accounting, Marshal.SizeOf<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>(), IntPtr.Zero);
        var target = accounting.TotalUserTime + accounting.TotalKernelTime;
        if (total <= 0)
            return (0, 0, 0, target / 1e7);
        return (100.0 * busy / total, 100.0 * target / total, 100.0 * Math.Max(0, busy - target) / total, target / 1e7);
    }

    public IReadOnlyList<ChildProcess> Processes()
    {
        lock (_finished)
        {
            var still = _tracked.Values.Select(t => Describe(t, finished: false));
            return _finished.Concat(still).OrderBy(p => p.StartUtc ?? double.MaxValue).ToList();
        }
    }

    private void PortLoop()
    {
        while (!_stopping)
        {
            if (!GetQueuedCompletionStatus(_port, out var message, out _, out var overlapped, 200))
                continue;
            var pid = (int)overlapped.ToInt64();
            switch (message)
            {
                case 6: // JOB_OBJECT_MSG_NEW_PROCESS
                    var tracked = new Tracked { Pid = pid };
                    tracked.Handle = OpenProcess(0x1000 /* QUERY_LIMITED_INFORMATION */ | 0x100000 /* SYNCHRONIZE */, false, pid);
                    if (tracked.Handle != IntPtr.Zero)
                    {
                        tracked.Image = ImagePath(tracked.Handle) ?? "";
                        tracked.CommandLine = CommandLine(tracked.Handle) ?? "";
                        tracked.ParentPid = ParentPid(tracked.Handle);
                    }
                    _tracked[pid] = tracked;
                    break;
                case 7: // EXIT_PROCESS
                case 8: // ABNORMAL_EXIT_PROCESS
                    if (_tracked.TryRemove(pid, out var done))
                    {
                        lock (_finished)
                            _finished.Add(Describe(done, finished: true));
                        if (done.Handle != IntPtr.Zero)
                            CloseHandle(done.Handle);
                    }
                    break;
            }
        }
    }

    private static ChildProcess Describe(Tracked t, bool finished)
    {
        double? start = null, end = null;
        int? exit = null;
        if (t.Handle != IntPtr.Zero && GetProcessTimes(t.Handle, out var creation, out var exitTime, out _, out _))
        {
            start = FileTimeToUnixMs(creation);
            if (finished && exitTime > 0)
                end = FileTimeToUnixMs(exitTime);
            if (finished && GetExitCodeProcess(t.Handle, out var code))
                exit = (int)code;
        }
        return new ChildProcess(t.Pid, t.ParentPid, t.Image, t.CommandLine, start, end, exit);
    }

    private static double FileTimeToUnixMs(long fileTime) => (fileTime - 116444736000000000L) / 10_000.0;

    private static string? ImagePath(IntPtr handle)
    {
        var buffer = new StringBuilder(1024);
        var size = buffer.Capacity;
        return QueryFullProcessImageNameW(handle, 0, buffer, ref size) ? buffer.ToString() : null;
    }

    private static unsafe string? CommandLine(IntPtr handle)
    {
        var buffer = new byte[8192];
        fixed (byte* pointer = buffer)
        {
            if (NtQueryInformationProcess(handle, 60 /* ProcessCommandLineInformation */, (IntPtr)pointer, buffer.Length, out _) != 0)
                return null;
            var length = *(ushort*)pointer;
            var text = *(IntPtr*)(pointer + IntPtr.Size);
            return Marshal.PtrToStringUni(text, length / 2);
        }
    }

    private static int ParentPid(IntPtr handle)
    {
        var info = new PROCESS_BASIC_INFORMATION();
        return NtQueryInformationProcess(handle, 0, ref info, Marshal.SizeOf<PROCESS_BASIC_INFORMATION>(), out _) == 0
            ? (int)info.InheritedFromUniqueProcessId.ToInt64() : 0;
    }

    private static string Quote(string arg) =>
        arg.Length > 0 && arg.IndexOfAny([' ', '\t', '"']) < 0 ? arg : "\"" + arg.Replace("\"", "\\\"") + "\"";

    public void Dispose()
    {
        _stopping = true;
        TerminateJobObject(_job, 1);
        _portThread.Join(1000);
        foreach (var tracked in _tracked.Values)
            if (tracked.Handle != IntPtr.Zero)
                CloseHandle(tracked.Handle);
        if (_process != IntPtr.Zero)
            CloseHandle(_process);
        CloseHandle(_job);
        CloseHandle(_port);
        if (_desktop != IntPtr.Zero)
            CloseDesktop(_desktop);
    }

    // ------------------------------------------------------------------ interop

    private const uint DesktopAccess = 0x01FF | 0x000F0000; // DESKTOP_ALL_ACCESS minus nothing + standard rights

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct STARTUPINFOW
    {
        public int cb;
        public IntPtr lpReserved, lpDesktop, lpTitle;
        public int dwX, dwY, dwXSize, dwYSize, dwXCountChars, dwYCountChars, dwFillAttribute, dwFlags;
        public short wShowWindow, cbReserved2;
        public IntPtr lpReserved2, hStdInput, hStdOutput, hStdError;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct PROCESS_INFORMATION
    {
        public IntPtr hProcess, hThread;
        public int dwProcessId, dwThreadId;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct JOBOBJECT_BASIC_LIMIT_INFORMATION
    {
        public long PerProcessUserTimeLimit, PerJobUserTimeLimit;
        public uint LimitFlags;
        public UIntPtr MinimumWorkingSetSize, MaximumWorkingSetSize;
        public uint ActiveProcessLimit;
        public UIntPtr Affinity;
        public uint PriorityClass, SchedulingClass;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct IO_COUNTERS
    {
        public ulong ReadOperationCount, WriteOperationCount, OtherOperationCount, ReadTransferCount, WriteTransferCount, OtherTransferCount;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct JOBOBJECT_EXTENDED_LIMIT_INFORMATION
    {
        public JOBOBJECT_BASIC_LIMIT_INFORMATION BasicLimitInformation;
        public IO_COUNTERS IoInfo;
        public UIntPtr ProcessMemoryLimit, JobMemoryLimit, PeakProcessMemoryUsed, PeakJobMemoryUsed;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct JOBOBJECT_ASSOCIATE_COMPLETION_PORT
    {
        public IntPtr CompletionKey, CompletionPort;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct JOBOBJECT_BASIC_ACCOUNTING_INFORMATION
    {
        public long TotalUserTime, TotalKernelTime, ThisPeriodTotalUserTime, ThisPeriodTotalKernelTime;
        public uint TotalPageFaultCount, TotalProcesses, ActiveProcesses, TotalTerminatedProcesses;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct PROCESS_BASIC_INFORMATION
    {
        public IntPtr ExitStatus, PebBaseAddress, AffinityMask, BasePriority, UniqueProcessId, InheritedFromUniqueProcessId;
    }

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr CreateDesktopW(string name, IntPtr device, IntPtr devmode, uint flags, uint access, IntPtr attributes);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool CloseDesktop(IntPtr desktop);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool CreateProcessW(string application, StringBuilder commandLine, IntPtr processAttributes,
        IntPtr threadAttributes, bool inheritHandles, uint flags, IntPtr environment, string currentDirectory,
        ref STARTUPINFOW startupInfo, out PROCESS_INFORMATION processInformation);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr CreateJobObjectW(IntPtr attributes, string? name);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool SetInformationJobObject(IntPtr job, int infoClass, ref JOBOBJECT_EXTENDED_LIMIT_INFORMATION info, int length);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool SetInformationJobObject(IntPtr job, int infoClass, ref JOBOBJECT_ASSOCIATE_COMPLETION_PORT info, int length);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool QueryInformationJobObject(IntPtr job, int infoClass, ref JOBOBJECT_BASIC_ACCOUNTING_INFORMATION info, int length, IntPtr returned);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool AssignProcessToJobObject(IntPtr job, IntPtr process);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool TerminateJobObject(IntPtr job, uint exitCode);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool TerminateProcess(IntPtr process, uint exitCode);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr CreateIoCompletionPort(IntPtr file, IntPtr existingPort, UIntPtr key, uint threads);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool GetQueuedCompletionStatus(IntPtr port, out uint bytes, out UIntPtr key, out IntPtr overlapped, uint ms);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr OpenProcess(uint access, bool inherit, int pid);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool GetProcessTimes(IntPtr process, out long creation, out long exit, out long kernel, out long user);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool GetExitCodeProcess(IntPtr process, out uint code);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool QueryFullProcessImageNameW(IntPtr process, int flags, StringBuilder name, ref int size);

    [DllImport("ntdll.dll")]
    private static extern int NtQueryInformationProcess(IntPtr process, int infoClass, IntPtr info, int length, out int returned);

    [DllImport("ntdll.dll")]
    private static extern int NtQueryInformationProcess(IntPtr process, int infoClass, ref PROCESS_BASIC_INFORMATION info, int length, out int returned);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern uint ResumeThread(IntPtr thread);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern uint WaitForSingleObject(IntPtr handle, uint ms);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool CloseHandle(IntPtr handle);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool GetSystemTimes(out long idle, out long kernel, out long user);
}
