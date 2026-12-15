// The process gate's launcher (Windows). Starts one program in a Job object and reads the job's completion port, so
// every process created anywhere in the tree is counted, short-lived ones included:
//
//   JOB_OBJECT_MSG_NEW_PROCESS   a process joined the job (the root when it is assigned, every descendant at creation)
//   JOB_OBJECT_MSG_EXIT_PROCESS  a process left the job
//
// The image path and the command line are read the moment the message is taken from the port. A process that is gone
// by then is still counted (by PID, with Image = null). Two counters have to agree at the end: the number of NEW_PROCESS
// messages and the job's own accounting (JOBOBJECT_BASIC_ACCOUNTING_INFORMATION.TotalProcesses). A difference is
// reported as CountMismatch and the gate treats it as a failure: it would mean a message was lost.
//
// What this cannot see: a launch that never created a process (CreateProcess failed) and file lookups such as a
// PATH search for git.exe. See tools/nogit/README.md, "Limits".
//
// Loaded by tools/nogit/lib/Gate.ps1 with Add-Type -Path. C# 7 only.

using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

namespace SgdNoGit
{
    public sealed class ProcRecord
    {
        public uint Pid;
        public uint ParentPid;
        public bool IsRoot;
        public double NewUtcMs;
        public double ExitUtcMs;
        public bool Exited;
        public bool Abnormal;
        public string Image;
        public string CommandLine;
        public string Note;
    }

    public sealed class GateResult
    {
        public bool Started;
        public string Error;
        public bool RootExited;
        /// <summary>-1 until the root has exited: a run that timed out (or never started) has no exit code.</summary>
        public int RootExitCode = -1;
        public bool TimedOut;
        public int NewMessages;
        public int ExitMessages;
        public uint AccountedProcesses;
        public bool CountMismatch;
        public int StillRunningAtEnd;
        public int Terminated;
        public List<ProcRecord> Processes = new List<ProcRecord>();
    }

    public static class JobGate
    {
        const uint JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO = 4;
        const uint JOB_OBJECT_MSG_NEW_PROCESS = 6;
        const uint JOB_OBJECT_MSG_EXIT_PROCESS = 7;
        const uint JOB_OBJECT_MSG_ABNORMAL_EXIT_PROCESS = 8;
        const int JobObjectBasicAccountingInformation = 1;
        const int JobObjectAssociateCompletionPortInformation = 7;
        const int JobObjectExtendedLimitInformation = 9;
        const uint JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE = 0x2000;
        const uint CREATE_SUSPENDED = 0x4;
        const uint CREATE_UNICODE_ENVIRONMENT = 0x400;
        const uint CREATE_NO_WINDOW = 0x08000000;
        const uint STARTF_USESTDHANDLES = 0x100;
        const uint PROCESS_QUERY_LIMITED_INFORMATION = 0x1000;
        const uint SYNCHRONIZE = 0x00100000;
        const uint GENERIC_ALL = 0x10000000;
        const uint GENERIC_WRITE = 0x40000000;
        const uint GENERIC_READ = 0x80000000;
        const uint FILE_SHARE_READ = 1;
        const uint FILE_SHARE_WRITE = 2;
        const uint CREATE_ALWAYS = 2;
        const uint OPEN_EXISTING = 3;
        const uint WAIT_OBJECT_0 = 0;
        static readonly IntPtr INVALID_HANDLE_VALUE = new IntPtr(-1);

        [StructLayout(LayoutKind.Sequential)]
        struct JOBOBJECT_BASIC_LIMIT_INFORMATION
        {
            public long PerProcessUserTimeLimit;
            public long PerJobUserTimeLimit;
            public uint LimitFlags;
            public UIntPtr MinimumWorkingSetSize;
            public UIntPtr MaximumWorkingSetSize;
            public uint ActiveProcessLimit;
            public UIntPtr Affinity;
            public uint PriorityClass;
            public uint SchedulingClass;
        }

        [StructLayout(LayoutKind.Sequential)]
        struct IO_COUNTERS
        {
            public ulong ReadOperationCount, WriteOperationCount, OtherOperationCount;
            public ulong ReadTransferCount, WriteTransferCount, OtherTransferCount;
        }

        [StructLayout(LayoutKind.Sequential)]
        struct JOBOBJECT_EXTENDED_LIMIT_INFORMATION
        {
            public JOBOBJECT_BASIC_LIMIT_INFORMATION BasicLimitInformation;
            public IO_COUNTERS IoInfo;
            public UIntPtr ProcessMemoryLimit;
            public UIntPtr JobMemoryLimit;
            public UIntPtr PeakProcessMemoryUsed;
            public UIntPtr PeakJobMemoryUsed;
        }

        [StructLayout(LayoutKind.Sequential)]
        struct JOBOBJECT_ASSOCIATE_COMPLETION_PORT
        {
            public IntPtr CompletionKey;
            public IntPtr CompletionPort;
        }

        [StructLayout(LayoutKind.Sequential)]
        struct JOBOBJECT_BASIC_ACCOUNTING_INFORMATION
        {
            public long TotalUserTime, TotalKernelTime, ThisPeriodTotalUserTime, ThisPeriodTotalKernelTime;
            public uint TotalPageFaultCount, TotalProcesses, ActiveProcesses, TotalTerminatedProcesses;
        }

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        struct STARTUPINFO
        {
            public int cb;
            public string lpReserved;
            public string lpDesktop;
            public string lpTitle;
            public int dwX, dwY, dwXSize, dwYSize, dwXCountChars, dwYCountChars, dwFillAttribute;
            public uint dwFlags;
            public short wShowWindow, cbReserved2;
            public IntPtr lpReserved2, hStdInput, hStdOutput, hStdError;
        }

        [StructLayout(LayoutKind.Sequential)]
        struct PROCESS_INFORMATION
        {
            public IntPtr hProcess, hThread;
            public uint dwProcessId, dwThreadId;
        }

        [StructLayout(LayoutKind.Sequential)]
        struct SECURITY_ATTRIBUTES
        {
            public int nLength;
            public IntPtr lpSecurityDescriptor;
            public int bInheritHandle;
        }

        [StructLayout(LayoutKind.Sequential)]
        struct PROCESS_BASIC_INFORMATION
        {
            public IntPtr ExitStatus, PebBaseAddress, AffinityMask, BasePriority, UniqueProcessId, InheritedFromUniqueProcessId;
        }

        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        static extern IntPtr CreateJobObjectW(IntPtr attributes, string name);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool SetInformationJobObject(IntPtr job, int infoClass, IntPtr info, uint length);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool QueryInformationJobObject(IntPtr job, int infoClass, out JOBOBJECT_BASIC_ACCOUNTING_INFORMATION info, uint length, IntPtr returned);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool AssignProcessToJobObject(IntPtr job, IntPtr process);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool TerminateJobObject(IntPtr job, uint exitCode);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern IntPtr CreateIoCompletionPort(IntPtr file, IntPtr existing, UIntPtr key, uint threads);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool GetQueuedCompletionStatus(IntPtr port, out uint bytes, out UIntPtr key, out IntPtr overlapped, uint milliseconds);
        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        static extern bool CreateProcessW(string application, StringBuilder commandLine, IntPtr processAttributes, IntPtr threadAttributes,
            bool inheritHandles, uint flags, IntPtr environment, string directory, ref STARTUPINFO startup, out PROCESS_INFORMATION information);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern uint ResumeThread(IntPtr thread);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern uint WaitForSingleObject(IntPtr handle, uint milliseconds);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool GetExitCodeProcess(IntPtr process, out uint code);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool TerminateProcess(IntPtr process, uint code);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool CloseHandle(IntPtr handle);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern IntPtr OpenProcess(uint access, bool inherit, uint pid);
        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        static extern bool QueryFullProcessImageNameW(IntPtr process, uint flags, StringBuilder name, ref uint size);
        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        static extern IntPtr CreateFileW(string name, uint access, uint share, ref SECURITY_ATTRIBUTES attributes, uint disposition, uint flags, IntPtr template);
        [DllImport("ntdll.dll")]
        static extern int NtQueryInformationProcess(IntPtr process, int infoClass, IntPtr info, uint length, out uint returned);
        [DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        static extern IntPtr CreateDesktopW(string name, IntPtr device, IntPtr devmode, uint flags, uint access, IntPtr attributes);
        [DllImport("user32.dll", SetLastError = true)]
        static extern bool CloseDesktop(IntPtr desktop);

        static double UtcNowMs()
        {
            return (DateTime.UtcNow - new DateTime(1970, 1, 1, 0, 0, 0, DateTimeKind.Utc)).TotalMilliseconds;
        }

        static IntPtr OpenInheritable(string path, bool write)
        {
            SECURITY_ATTRIBUTES sa = new SECURITY_ATTRIBUTES();
            sa.nLength = Marshal.SizeOf(typeof(SECURITY_ATTRIBUTES));
            sa.bInheritHandle = 1;
            IntPtr handle = CreateFileW(path, write ? GENERIC_WRITE : GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, ref sa,
                write ? CREATE_ALWAYS : OPEN_EXISTING, 0x80, IntPtr.Zero);
            if (handle == INVALID_HANDLE_VALUE) throw new Win32Exception(Marshal.GetLastWin32Error(), "open " + path);
            return handle;
        }

        static void ReadProcess(ProcRecord record)
        {
            IntPtr handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, record.Pid);
            if (handle == IntPtr.Zero)
            {
                record.Note = "gone before it could be opened (error " + Marshal.GetLastWin32Error() + ")";
                return;
            }
            try
            {
                StringBuilder name = new StringBuilder(2048);
                uint size = (uint)name.Capacity;
                if (QueryFullProcessImageNameW(handle, 0, name, ref size)) record.Image = name.ToString();
                IntPtr buffer = Marshal.AllocHGlobal(8192);
                try
                {
                    uint returned;
                    if (NtQueryInformationProcess(handle, 60, buffer, 8192, out returned) == 0)
                    {
                        // UNICODE_STRING { USHORT Length; USHORT MaximumLength; PWSTR Buffer }, the text follows in the buffer.
                        ushort length = (ushort)Marshal.ReadInt16(buffer, 0);
                        IntPtr text = Marshal.ReadIntPtr(buffer, IntPtr.Size);
                        if (text != IntPtr.Zero && length > 0) record.CommandLine = Marshal.PtrToStringUni(text, length / 2);
                    }
                    if (NtQueryInformationProcess(handle, 0, buffer, (uint)Marshal.SizeOf(typeof(PROCESS_BASIC_INFORMATION)), out returned) == 0)
                    {
                        PROCESS_BASIC_INFORMATION basic = (PROCESS_BASIC_INFORMATION)Marshal.PtrToStructure(buffer, typeof(PROCESS_BASIC_INFORMATION));
                        record.ParentPid = (uint)basic.InheritedFromUniqueProcessId.ToInt64();
                    }
                }
                finally { Marshal.FreeHGlobal(buffer); }
            }
            finally { CloseHandle(handle); }
            if (record.Image == null) record.Note = "image path unreadable (process had already ended or access denied)";
        }

        /// <summary>
        /// Runs the program in a job and returns what the job saw. <paramref name="environment"/> is the complete
        /// environment of the program. <paramref name="desktop"/>: the name of a private desktop to create for the
        /// program (null: the current one; console programs do not need one).
        /// </summary>
        public static GateResult Run(string executable, string arguments, string directory, IDictionary<string, string> environment,
            string stdoutPath, string stderrPath, bool privateDesktop, int timeoutMs, int settleMs)
        {
            GateResult result = new GateResult();
            IntPtr job = IntPtr.Zero, port = IntPtr.Zero, desktop = IntPtr.Zero, outH = IntPtr.Zero, errH = IntPtr.Zero, inH = IntPtr.Zero;
            IntPtr block = IntPtr.Zero, limitMemory = IntPtr.Zero, portMemory = IntPtr.Zero;
            PROCESS_INFORMATION pi = new PROCESS_INFORMATION();
            try
            {
                job = CreateJobObjectW(IntPtr.Zero, null);
                if (job == IntPtr.Zero) throw new Win32Exception(Marshal.GetLastWin32Error(), "CreateJobObject");
                port = CreateIoCompletionPort(INVALID_HANDLE_VALUE, IntPtr.Zero, UIntPtr.Zero, 1);
                if (port == IntPtr.Zero) throw new Win32Exception(Marshal.GetLastWin32Error(), "CreateIoCompletionPort");

                JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits = new JOBOBJECT_EXTENDED_LIMIT_INFORMATION();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                limitMemory = Marshal.AllocHGlobal(Marshal.SizeOf(typeof(JOBOBJECT_EXTENDED_LIMIT_INFORMATION)));
                Marshal.StructureToPtr(limits, limitMemory, false);
                if (!SetInformationJobObject(job, JobObjectExtendedLimitInformation, limitMemory, (uint)Marshal.SizeOf(typeof(JOBOBJECT_EXTENDED_LIMIT_INFORMATION))))
                    throw new Win32Exception(Marshal.GetLastWin32Error(), "SetInformationJobObject(limits)");

                JOBOBJECT_ASSOCIATE_COMPLETION_PORT association = new JOBOBJECT_ASSOCIATE_COMPLETION_PORT();
                association.CompletionKey = new IntPtr(1);
                association.CompletionPort = port;
                portMemory = Marshal.AllocHGlobal(Marshal.SizeOf(typeof(JOBOBJECT_ASSOCIATE_COMPLETION_PORT)));
                Marshal.StructureToPtr(association, portMemory, false);
                if (!SetInformationJobObject(job, JobObjectAssociateCompletionPortInformation, portMemory, (uint)Marshal.SizeOf(typeof(JOBOBJECT_ASSOCIATE_COMPLETION_PORT))))
                    throw new Win32Exception(Marshal.GetLastWin32Error(), "SetInformationJobObject(port)");

                STARTUPINFO si = new STARTUPINFO();
                si.cb = Marshal.SizeOf(typeof(STARTUPINFO));
                if (privateDesktop)
                {
                    string name = "sgd-gate-" + Guid.NewGuid().ToString("N");
                    desktop = CreateDesktopW(name, IntPtr.Zero, IntPtr.Zero, 0, GENERIC_ALL, IntPtr.Zero);
                    if (desktop == IntPtr.Zero) throw new Win32Exception(Marshal.GetLastWin32Error(), "CreateDesktop");
                    si.lpDesktop = name;
                }
                inH = OpenInheritable("NUL", false);
                outH = OpenInheritable(stdoutPath ?? "NUL", true);
                errH = OpenInheritable(stderrPath ?? "NUL", true);
                si.dwFlags = STARTF_USESTDHANDLES;
                si.hStdInput = inH; si.hStdOutput = outH; si.hStdError = errH;

                List<string> keys = new List<string>(environment.Keys);
                keys.Sort(StringComparer.OrdinalIgnoreCase);
                StringBuilder env = new StringBuilder();
                foreach (string key in keys) env.Append(key).Append('=').Append(environment[key]).Append('\0');
                env.Append('\0');
                block = Marshal.StringToHGlobalUni(env.ToString());

                StringBuilder commandLine = new StringBuilder("\"" + executable + "\"" + (string.IsNullOrEmpty(arguments) ? "" : " " + arguments));
                if (!CreateProcessW(executable, commandLine, IntPtr.Zero, IntPtr.Zero, true,
                        CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | (privateDesktop ? 0 : CREATE_NO_WINDOW), block, directory, ref si, out pi))
                    throw new Win32Exception(Marshal.GetLastWin32Error(), "CreateProcess " + executable);
                if (!AssignProcessToJobObject(job, pi.hProcess))
                {
                    int error = Marshal.GetLastWin32Error();
                    TerminateProcess(pi.hProcess, 1);
                    throw new Win32Exception(error, "AssignProcessToJobObject");
                }

                object gate = new object();
                Dictionary<uint, List<ProcRecord>> open = new Dictionary<uint, List<ProcRecord>>();
                bool stop = false;
                int active = 0;
                IntPtr portCopy = port;
                Thread reader = new Thread(delegate ()
                {
                    while (true)
                    {
                        uint message; UIntPtr key; IntPtr overlapped;
                        bool got = GetQueuedCompletionStatus(portCopy, out message, out key, out overlapped, 100);
                        if (!got && overlapped == IntPtr.Zero)
                        {
                            lock (gate) { if (stop) return; }
                            continue;
                        }
                        double now = UtcNowMs();
                        uint pid = (uint)overlapped.ToInt64();
                        if (message == JOB_OBJECT_MSG_NEW_PROCESS)
                        {
                            ProcRecord record = new ProcRecord();
                            record.Pid = pid; record.NewUtcMs = now;
                            ReadProcess(record);
                            lock (gate)
                            {
                                record.IsRoot = result.Processes.Count == 0;
                                result.Processes.Add(record);
                                result.NewMessages++;
                                active++;
                                List<ProcRecord> list;
                                if (!open.TryGetValue(pid, out list)) { list = new List<ProcRecord>(); open[pid] = list; }
                                list.Add(record);
                            }
                        }
                        else if (message == JOB_OBJECT_MSG_EXIT_PROCESS || message == JOB_OBJECT_MSG_ABNORMAL_EXIT_PROCESS)
                        {
                            lock (gate)
                            {
                                result.ExitMessages++;
                                active--;
                                List<ProcRecord> list;
                                if (open.TryGetValue(pid, out list) && list.Count > 0)
                                {
                                    ProcRecord record = list[0];
                                    list.RemoveAt(0);
                                    record.Exited = true; record.ExitUtcMs = now;
                                    record.Abnormal = message == JOB_OBJECT_MSG_ABNORMAL_EXIT_PROCESS;
                                }
                            }
                        }
                    }
                });
                reader.IsBackground = true;
                reader.Start();

                ResumeThread(pi.hThread);
                result.Started = true;
                uint wait = WaitForSingleObject(pi.hProcess, (uint)timeoutMs);
                if (wait == WAIT_OBJECT_0)
                {
                    result.RootExited = true;
                    uint code; GetExitCodeProcess(pi.hProcess, out code); result.RootExitCode = unchecked((int)code);
                }
                else
                {
                    result.TimedOut = true;
                }

                // Let descendants that outlive the root finish (a helper that is still shutting down), then end the rest.
                DateTime until = DateTime.UtcNow.AddMilliseconds(result.TimedOut ? 0 : settleMs);
                JOBOBJECT_BASIC_ACCOUNTING_INFORMATION accounting;
                while (true)
                {
                    QueryInformationJobObject(job, JobObjectBasicAccountingInformation, out accounting, (uint)Marshal.SizeOf(typeof(JOBOBJECT_BASIC_ACCOUNTING_INFORMATION)), IntPtr.Zero);
                    if (accounting.ActiveProcesses == 0 || DateTime.UtcNow >= until) break;
                    Thread.Sleep(25);
                }
                result.StillRunningAtEnd = (int)accounting.ActiveProcesses;
                if (accounting.ActiveProcesses > 0)
                {
                    result.Terminated = (int)accounting.ActiveProcesses;
                    TerminateJobObject(job, 1);
                }
                // Drain the port: wait until the queue has stayed empty for a moment.
                Thread.Sleep(300);
                QueryInformationJobObject(job, JobObjectBasicAccountingInformation, out accounting, (uint)Marshal.SizeOf(typeof(JOBOBJECT_BASIC_ACCOUNTING_INFORMATION)), IntPtr.Zero);
                result.AccountedProcesses = accounting.TotalProcesses;
                lock (gate) { stop = true; }
                reader.Join(2000);
                lock (gate) { result.CountMismatch = result.NewMessages != (int)result.AccountedProcesses; }
            }
            catch (Exception exception)
            {
                result.Error = exception.Message;
            }
            finally
            {
                if (pi.hThread != IntPtr.Zero) CloseHandle(pi.hThread);
                if (pi.hProcess != IntPtr.Zero) CloseHandle(pi.hProcess);
                if (job != IntPtr.Zero) CloseHandle(job); // KILL_ON_JOB_CLOSE: nothing outlives the gate
                if (port != IntPtr.Zero) CloseHandle(port);
                if (desktop != IntPtr.Zero) CloseDesktop(desktop);
                if (outH != IntPtr.Zero && outH != INVALID_HANDLE_VALUE) CloseHandle(outH);
                if (errH != IntPtr.Zero && errH != INVALID_HANDLE_VALUE) CloseHandle(errH);
                if (inH != IntPtr.Zero && inH != INVALID_HANDLE_VALUE) CloseHandle(inH);
                if (block != IntPtr.Zero) Marshal.FreeHGlobal(block);
                if (limitMemory != IntPtr.Zero) Marshal.FreeHGlobal(limitMemory);
                if (portMemory != IntPtr.Zero) Marshal.FreeHGlobal(portMemory);
            }
            return result;
        }
    }
}
