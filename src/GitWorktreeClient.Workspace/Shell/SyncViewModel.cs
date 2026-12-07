using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Header;
using GitWorktreeClient.Workspace.Threading;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Workspace.Shell;

/// <summary>
/// The sync button: the verb (Fetch, Pull, Push, Publish, Resolve, Add remote…), its counts and accessible summary, and
/// the state of the menu items, computed by <see cref="SyncRules"/> from the checkout's status and the repository's
/// remotes. The primary segment runs the command of the current verb and shows the commits card on hover and keyboard
/// focus (<see cref="SyncCardViewModel"/>); the chevron segment, Down / Alt+Down on the primary segment and
/// <see cref="RepositoryCommands.ShowSyncMenu"/> open the menu (no hold-to-open timing). Owner: header feature. UI thread.
/// </summary>
public sealed class SyncViewModel : ObservableObject
{
    private readonly CommandRegistry _commands;
    private SyncState _state = SyncState.Hidden;

    public SyncViewModel(CommandRegistry commands)
    {
        _commands = commands;
        _commands[RepositoryCommands.SyncPrimary].SetHandler(
            _ => VerbCommand is { } id ? _commands[id].ExecuteAsync() : Task.CompletedTask,
            _ => VerbCommand is { } id && _commands[id].CanExecute(null),
            _ => _state.Verb == SyncVerb.Pending ? SyncRules.ReadingRemotes : VerbCommand is { } id ? _commands[id].Tooltip : null);
    }

    public SyncState State => _state;
    public SyncVerb Verb => _state.Verb;
    public string Label => _state.Label;
    public string Icon => _state.Icon;
    public string Counts => _state.Counts;
    public bool HasCounts => _state.Counts.Length > 0;
    public string Tooltip => _state.Tooltip;

    /// <summary>
    /// The primary segment's accessible help text: the commits card in one sentence ("2 commits to push, 3 to pull from
    /// origin/feature/x"). The card replaces the segment's tooltip.
    /// </summary>
    public string Summary => _state.Summary;
    public bool IsVisible => _state.IsVisible;

    /// <summary>"Rewrite remote branch…" applies (inconsistency 1 corrected).</summary>
    public bool CanRewriteRemote => _state.CanRewrite;

    public AppCommand Primary => _commands[RepositoryCommands.SyncPrimary];

    /// <summary>Menu items in order (null is a separator).</summary>
    public IReadOnlyList<AppCommand?> MenuItems =>
    [
        _commands[RepositoryCommands.Fetch], _commands[RepositoryCommands.Pull], _commands[RepositoryCommands.Push], null,
        _commands[RepositoryCommands.RewriteRemote]
    ];

    /// <summary>The command the primary segment runs for the current verb, or null (hidden or pending).</summary>
    public string? VerbCommand => _state.Verb switch
    {
        SyncVerb.Fetch => RepositoryCommands.Fetch,
        SyncVerb.Pull => RepositoryCommands.Pull,
        SyncVerb.Push or SyncVerb.Publish => RepositoryCommands.Push,
        SyncVerb.Resolve => WorkspaceCommands.OpenTerminal,
        SyncVerb.Configure => SettingsCommands.ConfigureRemote,
        _ => null
    };

    /// <summary>Recomputes the state; <paramref name="remotes"/> is null while the repository's remotes are being read.</summary>
    public void Update(WorkspaceSession? session, IReadOnlyList<string>? remotes) =>
        Apply(SyncRules.Compute(session?.Status, session is { Location.IsBare: false }, remotes));

    /// <summary>Shows a computed state (also used by the renders to show every verb).</summary>
    public void Apply(SyncState state)
    {
        if (state == _state)
            return;
        _state = state;
        Primary.Label = state.Label;
        Primary.Description = state.Tooltip;
        var push = _commands[RepositoryCommands.Push];
        push.Label = state.PushPublishes ? "Publish…" : "Push";
        push.Description = state.PushPublishes ? "Publish this branch to a remote and track it" : "Push this branch to its upstream";
        _commands[RepositoryCommands.Fetch].Description = state.FetchDescription;
        foreach (var name in new[] { nameof(State), nameof(Verb), nameof(Label), nameof(Icon), nameof(Counts), nameof(HasCounts),
                     nameof(Tooltip), nameof(Summary), nameof(IsVisible), nameof(CanRewriteRemote), nameof(VerbCommand) })
            Raise(name);
        Primary.Refresh();
        foreach (var id in new[] { RepositoryCommands.Fetch, RepositoryCommands.Pull, RepositoryCommands.Push,
                     RepositoryCommands.RewriteRemote, RepositoryCommands.ShowSyncMenu })
            _commands[id].Refresh();
    }
}
