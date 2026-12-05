using System.ComponentModel;
using System.Diagnostics;
using System.Globalization;
using System.Runtime.InteropServices;

namespace GitWorktreeClient.Core;

/// <summary>
/// Stops a Git process gracefully: the Git process alone is ended first, so its children (upload-pack,
/// receive-pack, index-pack, ssh, remote helpers) see their input close and clean up like after a lost
/// connection; whatever is still running after a grace period is ended by process ID (with its start time
/// checked, so a reused ID is never touched). Only descendants of the process this library started are affected.
/// </summary>
internal static class ProcessTree
{
    public static readonly TimeSpan Grace = TimeSpan.FromSeconds(3);

    private readonly record struct Member(int Id, DateTime Started);

    public static async Task StopAsync(Process process, Task outputsClosed)
    {
        var descendants = Descendants(process.Id);
        try
        {
            if (!process.HasExited)
                process.Kill(entireProcessTree: false);
        }
        catch (Exception ex) when (ex is InvalidOperationException or Win32Exception or NotSupportedException) { }

        // Children inherit the diagnostic pipe: it closes when the last of them has exited.
        await Task.WhenAny(outputsClosed, Task.Delay(Grace)).ConfigureAwait(false);
        if (descendants == null)
        {
            // No way to list descendants here (macOS): end the tree the platform way.
            try { process.Kill(entireProcessTree: true); }
            catch (Exception ex) when (ex is InvalidOperationException or Win32Exception or NotSupportedException) { }
            return;
        }
        foreach (var member in descendants)
        {
            try
            {
                using var child = Process.GetProcessById(member.Id);
                if (!child.HasExited && Math.Abs((child.StartTime - member.Started).TotalMilliseconds) < 1)
                    child.Kill(entireProcessTree: false);
            }
            catch (Exception ex) when (ex is ArgumentException or InvalidOperationException or Win32Exception or NotSupportedException) { }
        }
    }

    /// <summary>All descendants with their start times, or null when the platform offers no listing.</summary>
    private static List<Member>? Descendants(int root)
    {
        Dictionary<int, List<int>>? children = null;
        if (OperatingSystem.IsWindows())
            children = WindowsChildren();
        else if (OperatingSystem.IsLinux())
            children = LinuxChildren();
        if (children == null)
            return null;

        var result = new List<Member>();
        var pending = new Queue<int>([root]);
        var seen = new HashSet<int> { root };
        DateTime rootStart;
        try
        {
            using var rootProcess = Process.GetProcessById(root);
            rootStart = rootProcess.StartTime;
        }
        catch (Exception ex) when (ex is ArgumentException or InvalidOperationException or Win32Exception)
        {
            return result;
        }
        while (pending.TryDequeue(out var parent))
        {
            if (!children.TryGetValue(parent, out var list))
                continue;
            foreach (var id in list)
            {
                if (!seen.Add(id))
                    continue;
                try
                {
                    using var child = Process.GetProcessById(id);
                    // A child is never older than the process that started it (guards against reused parent IDs).
                    if (child.StartTime < rootStart)
                        continue;
                    result.Add(new Member(id, child.StartTime));
                    pending.Enqueue(id);
                }
                catch (Exception ex) when (ex is ArgumentException or InvalidOperationException or Win32Exception) { }
            }
        }
        return result;
    }

    private static Dictionary<int, List<int>>? LinuxChildren()
    {
        try
        {
            var map = new Dictionary<int, List<int>>();
            foreach (var directory in Directory.EnumerateDirectories("/proc"))
            {
                if (!int.TryParse(Path.GetFileName(directory), NumberStyles.None, CultureInfo.InvariantCulture, out var id))
                    continue;
                string stat;
                try { stat = File.ReadAllText(Path.Combine(directory, "stat")); }
                catch (IOException) { continue; }
                // "pid (comm) state ppid ..." — comm may contain spaces and parentheses.
                var fields = stat[(stat.LastIndexOf(')') + 2)..].Split(' ');
                if (fields.Length > 1 && int.TryParse(fields[1], NumberStyles.None, CultureInfo.InvariantCulture, out var parent))
                {
                    if (!map.TryGetValue(parent, out var list))
                        map[parent] = list = [];
                    list.Add(id);
                }
            }
            return map;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            return null;
        }
    }

    private static Dictionary<int, List<int>>? WindowsChildren()
    {
        var snapshot = CreateToolhelp32Snapshot(0x2, 0);
        if (snapshot == IntPtr.Zero || snapshot == new IntPtr(-1))
            return null;
        try
        {
            var map = new Dictionary<int, List<int>>();
            var entry = new ProcessEntry { Size = (uint)Marshal.SizeOf<ProcessEntry>() };
            if (!Process32First(snapshot, ref entry))
                return map;
            do
            {
                var parent = (int)entry.ParentProcessId;
                if (!map.TryGetValue(parent, out var list))
                    map[parent] = list = [];
                list.Add((int)entry.ProcessId);
            } while (Process32Next(snapshot, ref entry));
            return map;
        }
        finally
        {
            CloseHandle(snapshot);
        }
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct ProcessEntry
    {
        public uint Size;
        public uint Usage;
        public uint ProcessId;
        public IntPtr DefaultHeapId;
        public uint ModuleId;
        public uint Threads;
        public uint ParentProcessId;
        public int PriorityClassBase;
        public uint Flags;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)]
        public string ExeFile;
    }

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr CreateToolhelp32Snapshot(uint flags, uint processId);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true, EntryPoint = "Process32FirstW")]
    private static extern bool Process32First(IntPtr snapshot, ref ProcessEntry entry);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true, EntryPoint = "Process32NextW")]
    private static extern bool Process32Next(IntPtr snapshot, ref ProcessEntry entry);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool CloseHandle(IntPtr handle);
}
