using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Interactivity;
using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Dialogs;

namespace GitWorktreeClient.Desktop.Input;

/// <summary>
/// Routes key chords to registry commands: one handler on the window, tunnelling so a focused text box cannot swallow
/// an app shortcut (text-editing chords are reserved in the registry, so nothing collides). Suspended while a dialog
/// is open so shortcuts never act behind it.
/// </summary>
public static class KeyboardShortcuts
{
    public static void Attach(TopLevel top, CommandRegistry registry, DialogService dialogs)
    {
        top.AddHandler(InputElement.KeyDownEvent, (_, e) =>
        {
            if (e.Handled || dialogs.IsOpen || e.Key is Key.None or Key.LeftCtrl or Key.RightCtrl or Key.LeftShift
                    or Key.RightShift or Key.LeftAlt or Key.RightAlt or Key.LWin or Key.RWin)
                return;
            var modifiers = e.KeyModifiers;
            // Plain keys (letters, Enter, arrows) belong to the focused control; only F-keys and chords are global.
            var isFunctionKey = e.Key is >= Key.F1 and <= Key.F24;
            if (!isFunctionKey && (modifiers & (KeyModifiers.Control | KeyModifiers.Meta | KeyModifiers.Alt)) == 0)
                return;
            var command = registry.FindByChord(e.Key.ToString(), modifiers.HasFlag(KeyModifiers.Control),
                modifiers.HasFlag(KeyModifiers.Meta), modifiers.HasFlag(KeyModifiers.Shift), modifiers.HasFlag(KeyModifiers.Alt));
            if (command == null || !command.IsImplemented)
                return;
            e.Handled = true;
            if (command.CanExecute(null))
                _ = command.ExecuteAsync();
        }, RoutingStrategies.Tunnel);
    }
}
