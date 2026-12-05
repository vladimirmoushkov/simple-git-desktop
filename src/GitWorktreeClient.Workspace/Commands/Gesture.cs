using System.Text;
using GitWorktreeClient.Workspace.Platform;

namespace GitWorktreeClient.Workspace.Commands;

/// <summary>
/// Modifier keys of a portable gesture. <see cref="Primary"/> is Ctrl on Windows and Linux and Cmd on macOS;
/// <see cref="Control"/> is the physical Control key on every OS (rarely needed).
/// </summary>
[Flags]
public enum GestureModifiers
{
    None = 0,
    Primary = 1,
    Shift = 2,
    Alt = 4,
    Control = 8
}

/// <summary>
/// A keyboard gesture defined once for every OS, e.g. <c>Primary+Shift+F</c> → "Ctrl+Shift+F" on Windows and Linux,
/// "⇧⌘F" on macOS. <see cref="Key"/> is an Avalonia <c>Key</c> name (F5, F, D1, OemComma, Enter…).
/// </summary>
public readonly record struct Gesture(string Key, GestureModifiers Modifiers)
{
    /// <summary>Parses "Primary+Shift+F", "Shift+F7", "F5". Modifier names: Primary, Shift, Alt, Control (or Ctrl).</summary>
    public static Gesture Parse(string text)
    {
        var parts = text.Split('+', StringSplitOptions.TrimEntries | StringSplitOptions.RemoveEmptyEntries);
        if (parts.Length == 0)
            throw new FormatException("Empty gesture.");
        var modifiers = GestureModifiers.None;
        foreach (var part in parts[..^1])
        {
            modifiers |= part.ToLowerInvariant() switch
            {
                "primary" or "mod" => GestureModifiers.Primary,
                "shift" => GestureModifiers.Shift,
                "alt" or "option" => GestureModifiers.Alt,
                "control" or "ctrl" => GestureModifiers.Control,
                _ => throw new FormatException($"Unknown modifier '{part}' in '{text}'.")
            };
        }
        return new Gesture(NormalizeKey(parts[^1]), modifiers);
    }

    private static string NormalizeKey(string key) => key switch
    {
        "," => "OemComma",
        "." => "OemPeriod",
        "/" => "OemQuestion",
        "=" or "+" => "OemPlus",
        "-" => "OemMinus",
        _ when key.Length == 1 && char.IsDigit(key[0]) => "D" + key,
        _ when key.Length == 1 => key.ToUpperInvariant(),
        _ => key
    };

    /// <summary>The same physical chord on this OS, for duplicate detection (Primary = Ctrl except on macOS).</summary>
    public (string Key, bool Ctrl, bool Meta, bool Shift, bool Alt) Chord(OsFamily os)
    {
        var primary = Modifiers.HasFlag(GestureModifiers.Primary);
        var control = Modifiers.HasFlag(GestureModifiers.Control);
        return os == OsFamily.MacOS
            ? (Key, control, primary, Modifiers.HasFlag(GestureModifiers.Shift), Modifiers.HasFlag(GestureModifiers.Alt))
            : (Key, primary || control, false, Modifiers.HasFlag(GestureModifiers.Shift), Modifiers.HasFlag(GestureModifiers.Alt));
    }

    /// <summary>Display text: "Ctrl+Shift+F" on Windows and Linux, "⇧⌘F" on macOS.</summary>
    public string Format(OsFamily os)
    {
        var key = KeyText(Key, os);
        if (os == OsFamily.MacOS)
        {
            var builder = new StringBuilder();
            if (Modifiers.HasFlag(GestureModifiers.Control)) builder.Append('⌃');
            if (Modifiers.HasFlag(GestureModifiers.Alt)) builder.Append('⌥');
            if (Modifiers.HasFlag(GestureModifiers.Shift)) builder.Append('⇧');
            if (Modifiers.HasFlag(GestureModifiers.Primary)) builder.Append('⌘');
            return builder.Append(key).ToString();
        }
        var parts = new List<string>(4);
        if (Modifiers.HasFlag(GestureModifiers.Primary) || Modifiers.HasFlag(GestureModifiers.Control)) parts.Add("Ctrl");
        if (Modifiers.HasFlag(GestureModifiers.Shift)) parts.Add("Shift");
        if (Modifiers.HasFlag(GestureModifiers.Alt)) parts.Add("Alt");
        parts.Add(key);
        return string.Join('+', parts);
    }

    private static string KeyText(string key, OsFamily os) => key switch
    {
        "OemComma" => ",",
        "OemPeriod" => ".",
        "OemQuestion" => "/",
        "OemPlus" => "+",
        "OemMinus" => "-",
        "Enter" or "Return" => os == OsFamily.MacOS ? "↩" : "Enter",
        "Back" => os == OsFamily.MacOS ? "⌫" : "Backspace",
        "Delete" => os == OsFamily.MacOS ? "⌦" : "Delete",
        "Escape" => os == OsFamily.MacOS ? "⎋" : "Esc",
        "Up" => "↑",
        "Down" => "↓",
        "Left" => "←",
        "Right" => "→",
        _ when key.Length == 2 && key[0] == 'D' && char.IsDigit(key[1]) => key[1..],
        _ => key
    };

    public override string ToString() => Format(OsFamily.Windows);
}
