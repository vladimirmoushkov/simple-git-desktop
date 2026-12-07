using Avalonia;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Data;
using Avalonia.Input;
using Avalonia.Media;
using Avalonia.VisualTree;
using GitWorktreeClient.Desktop.Controls;
using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Platform;

namespace GitWorktreeClient.Desktop.Input;

/// <summary>Something that owns the app's command registry (the main window).</summary>
public interface ICommandHost
{
    CommandRegistry? Commands { get; }
}

/// <summary>
/// <c>gwc:CommandBinder.Command="sync.fetch"</c> binds a button or menu item to a registry command, so the control
/// takes everything from the single definition: the command and enabled state, the tooltip (description and
/// gesture, or why it is disabled), the accessible name, and for menu items the header, icon and gesture text.
/// </summary>
public static class CommandBinder
{
    public static readonly AttachedProperty<string?> CommandProperty =
        AvaloniaProperty.RegisterAttached<Control, string?>("Command", typeof(CommandBinder));

    /// <summary>Set false to keep a control's own tooltip, or none (the identity chip; the sync button shows its commits card instead).</summary>
    public static readonly AttachedProperty<bool> ToolTipProperty =
        AvaloniaProperty.RegisterAttached<Control, bool>("ToolTip", typeof(CommandBinder), true);

    private static readonly AttachedProperty<AppCommand?> BoundProperty =
        AvaloniaProperty.RegisterAttached<Control, AppCommand?>("Bound", typeof(CommandBinder));

    /// <summary>The registry used when a control is not inside a command host (set by the main window).</summary>
    public static CommandRegistry? Fallback { get; set; }

    static CommandBinder()
    {
        CommandProperty.Changed.AddClassHandler<Control>((control, _) => Bind(control));
    }

    public static string? GetCommand(Control control) => control.GetValue(CommandProperty);
    public static void SetCommand(Control control, string? value) => control.SetValue(CommandProperty, value);
    public static bool GetToolTip(Control control) => control.GetValue(ToolTipProperty);
    public static void SetToolTip(Control control, bool value) => control.SetValue(ToolTipProperty, value);

    private static void Bind(Control control)
    {
        if (control.IsAttachedToVisualTree() || control is MenuItem)
            Apply(control);
        control.AttachedToVisualTree -= OnAttached;
        control.AttachedToVisualTree += OnAttached;
    }

    private static void OnAttached(object? sender, VisualTreeAttachmentEventArgs e)
    {
        if (sender is Control control)
            Apply(control);
    }

    /// <summary>Finds the registry: the nearest command host up the logical tree, the top level, or the fallback.</summary>
    public static CommandRegistry? Resolve(Control control)
    {
        for (StyledElement? element = control; element != null; element = element.Parent)
            if (element is ICommandHost { Commands: { } commands })
                return commands;
        if (TopLevel.GetTopLevel(control) is ICommandHost { Commands: { } fromTop })
            return fromTop;
        return Fallback;
    }

    private static void Apply(Control control)
    {
        if (GetCommand(control) is not { Length: > 0 } id || Resolve(control) is not { } registry ||
            !registry.TryGet(id, out var command))
            return;
        if (ReferenceEquals(control.GetValue(BoundProperty), command))
            return;
        control.SetValue(BoundProperty, command);
        switch (control)
        {
            case MenuItem item:
                item.Command = command;
                item.Header = registry.AccessText(command);
                if (command.Gesture is { } gesture)
                    item.InputGesture = KeyGestures.From(gesture, registry.Os);
                if (command.Icon is { } icon && item.Icon == null && Application.Current?.FindResource(icon) is Geometry geometry)
                    item.Icon = new Icon { Data = geometry, Size = 15 };
                item.Bind(Visual.IsVisibleProperty, new Binding(nameof(AppCommand.IsVisible)) { Source = command });
                if (!command.IsImplemented || GetToolTip(control))
                    item.Bind(ToolTip.TipProperty, new Binding(nameof(AppCommand.Tooltip)) { Source = command });
                break;
            case Button button:
                button.Command = command;
                if (GetToolTip(control))
                    button.Bind(ToolTip.TipProperty, new Binding(nameof(AppCommand.Tooltip)) { Source = command });
                break;
        }
        ToolTip.SetShowOnDisabled(control, true);
        if (string.IsNullOrEmpty(AutomationProperties.GetName(control)))
            control.Bind(AutomationProperties.NameProperty, new Binding(nameof(AppCommand.Label)) { Source = command });
        // A control that binds its own help text (the sync button's summary of its commits card) keeps it.
        if (!control.IsSet(AutomationProperties.HelpTextProperty))
            AutomationProperties.SetHelpText(control, command.Description);
        if (command.GestureText is { } text)
            AutomationProperties.SetAcceleratorKey(control, text);
    }
}

/// <summary>Maps portable gestures to Avalonia key gestures (Primary = Ctrl, or Cmd on macOS).</summary>
public static class KeyGestures
{
    public static KeyGesture? From(Gesture gesture, OsFamily os)
    {
        if (!Enum.TryParse<Key>(gesture.Key, ignoreCase: false, out var key))
            return null;
        var modifiers = KeyModifiers.None;
        if (gesture.Modifiers.HasFlag(GestureModifiers.Primary))
            modifiers |= os == OsFamily.MacOS ? KeyModifiers.Meta : KeyModifiers.Control;
        if (gesture.Modifiers.HasFlag(GestureModifiers.Control))
            modifiers |= KeyModifiers.Control;
        if (gesture.Modifiers.HasFlag(GestureModifiers.Shift))
            modifiers |= KeyModifiers.Shift;
        if (gesture.Modifiers.HasFlag(GestureModifiers.Alt))
            modifiers |= KeyModifiers.Alt;
        return new KeyGesture(key, modifiers);
    }
}
