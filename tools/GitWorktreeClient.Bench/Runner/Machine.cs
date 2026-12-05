using System.Runtime.InteropServices;
using System.Text.Json.Nodes;

namespace GitWorktreeClient.Bench.Runner;

internal static class Machine
{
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
