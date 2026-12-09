using Avalonia.Input;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Platform;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// The modifier keys the self-checks press. App shortcuts are defined with "Primary" (<see cref="Gesture"/>), which is
/// Cmd on macOS and Ctrl elsewhere, and the commit message's Ctrl+Enter follows the same rule; Avalonia's own list and
/// text keys (select all, Ctrl+click, the diff's Ctrl+Home) are pressed with Ctrl as before.
/// </summary>
internal static class SelfCheckKeys
{
    /// <summary>Cmd on macOS, Ctrl elsewhere.</summary>
    public static RawInputModifiers Primary { get; } =
        OsInfo.Current == OsFamily.MacOS ? RawInputModifiers.Meta : RawInputModifiers.Control;

    /// <summary>A gesture as this OS shows it in tooltips: "Ctrl+1" on Windows and Linux, "⌘1" on macOS.</summary>
    public static string Text(string gesture) => Gesture.Parse(gesture).Format(OsInfo.Current);
}
