using System.Runtime.InteropServices;

namespace SimpleGit.Workspace.Platform;

/// <summary>
/// Whether this process runs with package identity, as the Microsoft Store edition (MSIX) does. The Store updates that
/// edition itself, so it must never run the app's own update check. Read once from Windows
/// (<c>GetCurrentPackageFullName</c>); false outside Windows and in the zip, MSI and development builds.
/// </summary>
public static class PackagedApp
{
    private const int ErrorSuccess = 0;
    private const int ErrorInsufficientBuffer = 122;

    /// <summary>APPMODEL_ERROR_NO_PACKAGE: the process has no package identity.</summary>
    private const int NoPackage = 15700;

    private static readonly Lazy<string?> Identity = new(Read);

    /// <summary>True in the Microsoft Store edition (an MSIX package).</summary>
    public static bool IsPackaged => Identity.Value != null;

    /// <summary>The package full name (<c>name_version_architecture_resource_publisherId</c>), or null when not packaged.</summary>
    public static string? FullName => Identity.Value;

    private static string? Read()
    {
        if (!OperatingSystem.IsWindowsVersionAtLeast(6, 2))
            return null;
        try
        {
            uint length = 0;
            var code = GetCurrentPackageFullName(ref length, null);
            if (code == NoPackage || code != ErrorInsufficientBuffer || length == 0)
                return null;
            var buffer = new char[length];
            code = GetCurrentPackageFullName(ref length, buffer);
            return code == ErrorSuccess ? new string(buffer).TrimEnd('\0') : null;
        }
        catch (Exception ex) when (ex is EntryPointNotFoundException or DllNotFoundException)
        {
            return null;
        }
    }

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern int GetCurrentPackageFullName(ref uint packageFullNameLength, [Out] char[]? packageFullName);
}
