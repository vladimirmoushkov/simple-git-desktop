using System.Runtime.InteropServices;
using System.Text.Json.Nodes;

namespace GitWorktreeClient.Bench.Runner;

internal static class Machine
{
    /// <summary>Whole-machine CPU busy percentage over the interval (Windows only).</summary>
    public static double? BusyPercent(TimeSpan interval)
    {
        if (!OperatingSystem.IsWindows() || !GetSystemTimes(out var idle0, out var kernel0, out var user0))
            return null;
        Thread.Sleep(interval);
        GetSystemTimes(out var idle1, out var kernel1, out var user1);
        var total = (kernel1 - kernel0) + (user1 - user0);
        return total <= 0 ? null : Math.Round(100.0 * (total - (idle1 - idle0)) / total, 1);
    }

    [System.Runtime.InteropServices.DllImport("kernel32.dll")]
    private static extern bool GetSystemTimes(out long idle, out long kernel, out long user);

    public static JsonObject Describe()
    {
        var result = new JsonObject
        {
            ["os"] = RuntimeInformation.OSDescription,
            ["architecture"] = RuntimeInformation.OSArchitecture.ToString(),
            ["logicalProcessors"] = Environment.ProcessorCount,
            ["memoryGb"] = Math.Round(GC.GetGCMemoryInfo().TotalAvailableMemoryBytes / 1073741824.0, 1),
            ["runnerRuntime"] = RuntimeInformation.FrameworkDescription,
            ["git"] = GitCli.Version(),
        };
        if (OperatingSystem.IsWindows())
        {
            using var cpu = Microsoft.Win32.Registry.LocalMachine.OpenSubKey(@"HARDWARE\DESCRIPTION\System\CentralProcessor\0");
            result["cpu"] = (cpu?.GetValue("ProcessorNameString") as string)?.Trim();
            using var nt = Microsoft.Win32.Registry.LocalMachine.OpenSubKey(@"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
            result["windows"] = $"{nt?.GetValue("ProductName")} {nt?.GetValue("DisplayVersion")} build {nt?.GetValue("CurrentBuild")}.{nt?.GetValue("UBR")}";
        }
        return result;
    }
}
