using GitWorktreeClient.Workspace.Platform;

namespace GitWorktreeClient.Workspace.Commands;

/// <summary>Conditions the registry checks for a command in addition to its own handler.</summary>
[Flags]
public enum CommandFlags
{
    None = 0,
    /// <summary>Needs an open checkout.</summary>
    NeedsWorkspace = 1,
    /// <summary>Conflicts with a running write (Git operation): disabled while one runs (inconsistency 9).</summary>
    ConflictsWithWrites = 2,
    /// <summary>Changes the repository: <see cref="NeedsWorkspace"/> and <see cref="ConflictsWithWrites"/>.</summary>
    Write = NeedsWorkspace | ConflictsWithWrites
}

/// <summary>
/// The one registry of app commands: every action has a single definition (name, gesture per OS, enabled state,
/// tooltip). Registration rejects a duplicate id, a gesture already taken (on any OS), a gesture reserved by text
/// editing or the OS, and a duplicate access key within a scope (inconsistency 8).
/// </summary>
public sealed class CommandRegistry
{
    private static readonly OsFamily[] AllOs = [OsFamily.Windows, OsFamily.MacOS, OsFamily.Linux];

    /// <summary>Gestures owned by text fields, lists, menus and the OS. Commands may not take them.</summary>
    public static IReadOnlyList<(Gesture Gesture, string Owner)> Reserved { get; } =
    [
        (Gesture.Parse("Primary+C"), "Copy"), (Gesture.Parse("Primary+X"), "Cut"), (Gesture.Parse("Primary+V"), "Paste"),
        (Gesture.Parse("Primary+A"), "Select all"), (Gesture.Parse("Primary+Z"), "Undo"),
        (Gesture.Parse("Primary+Y"), "Redo"), (Gesture.Parse("Primary+Shift+Z"), "Redo"),
        (Gesture.Parse("Tab"), "Focus"), (Gesture.Parse("Shift+Tab"), "Focus"), (Gesture.Parse("Enter"), "Activate"),
        (Gesture.Parse("Escape"), "Close"), (Gesture.Parse("Space"), "Activate"), (Gesture.Parse("F10"), "Menu"),
        (Gesture.Parse("Alt+F4"), "Close window"), (Gesture.Parse("Primary+Q"), "Quit (macOS)"),
        (Gesture.Parse("Primary+W"), "Close window (macOS)"), (Gesture.Parse("Primary+M"), "Minimize (macOS)"),
        (Gesture.Parse("Primary+H"), "Hide (macOS)"), (Gesture.Parse("Primary+B"), "Bold (commit editor)"),
        (Gesture.Parse("Primary+I"), "Italic (commit editor)")
    ];

    private readonly Dictionary<string, AppCommand> _byId = new(StringComparer.Ordinal);
    private readonly List<AppCommand> _ordered = [];
    private readonly Dictionary<string, CommandFlags> _flags = new(StringComparer.Ordinal);
    private readonly Dictionary<string, (string Scope, char Key)> _accessKeys = new(StringComparer.Ordinal);
    private Func<bool> _hasWorkspace = () => false;
    private Func<bool> _isWriting = () => false;

    public CommandRegistry(OsFamily os)
    {
        Os = os;
    }

    public OsFamily Os { get; }

    public IReadOnlyList<AppCommand> All => _ordered;

    public AppCommand this[string id] => _byId.TryGetValue(id, out var command)
        ? command : throw new KeyNotFoundException($"No command '{id}' is registered.");

    public bool TryGet(string id, out AppCommand command) => _byId.TryGetValue(id, out command!);

    /// <summary>Failures thrown by handlers (the shell reports them in the status row).</summary>
    public event Action<AppCommand, Exception>? Failed;

    /// <summary>Connects the shared conditions (open checkout, running write) used by <see cref="CommandFlags"/>.</summary>
    public void SetContext(Func<bool> hasWorkspace, Func<bool> isWriting)
    {
        _hasWorkspace = hasWorkspace;
        _isWriting = isWriting;
        RefreshAll();
    }

    /// <summary>
    /// Registers a command. <paramref name="gesture"/> uses the portable syntax ("Primary+Shift+F", "F5").
    /// <paramref name="accessKey"/> is unique within <paramref name="accessScope"/> (the controls visible together).
    /// </summary>
    public AppCommand Register(string id, string label, string? description = null, string? gesture = null,
        string? icon = null, CommandFlags flags = CommandFlags.None, char? accessKey = null, string accessScope = "main")
    {
        if (_byId.ContainsKey(id))
            throw new InvalidOperationException($"Command '{id}' is already registered.");
        Gesture? parsed = gesture != null ? Gesture.Parse(gesture) : null;
        if (parsed is { } value)
        {
            foreach (var os in AllOs)
            {
                var chord = value.Chord(os);
                foreach (var (reserved, owner) in Reserved)
                    if (reserved.Chord(os) == chord)
                        throw new InvalidOperationException($"Gesture {value.Format(os)} of '{id}' is reserved for {owner}.");
                foreach (var other in _ordered)
                    if (other.Gesture is { } taken && taken.Chord(os) == chord)
                        throw new InvalidOperationException(
                            $"Gesture {value.Format(os)} of '{id}' is already used by '{other.Id}' on {os}.");
            }
        }
        if (accessKey is { } key)
        {
            var upper = char.ToUpperInvariant(key);
            if (label.IndexOf(key.ToString(), StringComparison.OrdinalIgnoreCase) < 0)
                throw new InvalidOperationException($"Access key '{key}' does not occur in '{label}'.");
            foreach (var (otherId, (scope, otherKey)) in _accessKeys)
                if (scope == accessScope && otherKey == upper)
                    throw new InvalidOperationException($"Access key Alt+{upper} of '{id}' is already used by '{otherId}' in '{scope}'.");
            _accessKeys[id] = (accessScope, upper);
        }

        var command = new AppCommand(this, id, label, description ?? label.TrimEnd('…'), parsed, icon, Os);
        _byId[id] = command;
        _ordered.Add(command);
        _flags[id] = flags;
        command.Refresh();
        return command;
    }

    /// <summary>The label with an access-key marker for menus and buttons ("_Fetch"), or the plain label.</summary>
    public string AccessText(AppCommand command)
    {
        if (!_accessKeys.TryGetValue(command.Id, out var access))
            return command.Label.Replace("_", "__", StringComparison.Ordinal);
        var escaped = command.Label.Replace("_", "__", StringComparison.Ordinal);
        var index = escaped.IndexOf(access.Key.ToString(), StringComparison.OrdinalIgnoreCase);
        return escaped.Insert(index, "_");
    }

    /// <summary>Finds the command bound to a chord on this OS (the shell's key handler).</summary>
    public AppCommand? FindByChord(string key, bool ctrl, bool meta, bool shift, bool alt)
    {
        var chord = (key, ctrl, meta, shift, alt);
        foreach (var command in _ordered)
            if (command.Gesture is { } gesture && gesture.Chord(Os) == chord)
                return command;
        return null;
    }

    /// <summary>Re-evaluates every command's enabled state and tooltip.</summary>
    public void RefreshAll()
    {
        foreach (var command in _ordered)
            command.Refresh();
    }

    internal bool Allows(AppCommand command, object? parameter)
    {
        var flags = _flags.GetValueOrDefault(command.Id);
        if (flags.HasFlag(CommandFlags.NeedsWorkspace) && !_hasWorkspace())
            return false;
        if (flags.HasFlag(CommandFlags.ConflictsWithWrites) && _isWriting())
            return false;
        return true;
    }

    /// <summary>Why the registry disables a command right now (shown as its tooltip), or null.</summary>
    public string? BlockedReason(AppCommand command)
    {
        var flags = _flags.GetValueOrDefault(command.Id);
        if (flags.HasFlag(CommandFlags.NeedsWorkspace) && !_hasWorkspace())
            return "Open a repository first";
        if (flags.HasFlag(CommandFlags.ConflictsWithWrites) && _isWriting())
            return "Wait for the running Git operation to finish";
        return null;
    }

    internal void ReportFailure(AppCommand command, Exception exception)
    {
        if (Failed == null)
            throw new InvalidOperationException($"Command '{command.Id}' failed.", exception);
        Failed(command, exception);
    }
}
