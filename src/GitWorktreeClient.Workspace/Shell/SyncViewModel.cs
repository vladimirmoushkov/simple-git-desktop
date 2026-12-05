using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Threading;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Workspace.Shell;

/// <summary>
/// The sync button: the verb (Fetch, Pull, Push, Publish), its counts and the menu items' visibility, from the
/// checkout's status. The primary segment runs the command of the current verb. Owner: header feature.
/// </summary>
public sealed class SyncViewModel : ObservableObject
{
    private readonly CommandRegistry _commands;
    private string _verb = "Fetch";
    private string _icon = "IconFetch";
    private string _counts = "";
    private string _tooltip = "Fetch";
    private string _verbCommand = RepositoryCommands.Fetch;

    public SyncViewModel(CommandRegistry commands)
    {
        _commands = commands;
        _commands[RepositoryCommands.SyncPrimary].SetHandler(
            _ => _commands[_verbCommand].ExecuteAsync(),
            _ => _commands[_verbCommand].CanExecute(null),
            _ => _commands[_verbCommand].Tooltip);
    }

    public string Verb { get => _verb; private set => Set(ref _verb, value); }
    public string Icon { get => _icon; private set => Set(ref _icon, value); }
    public string Counts { get => _counts; private set { if (Set(ref _counts, value)) Raise(nameof(HasCounts)); } }
    public bool HasCounts => _counts.Length > 0;
    public string Tooltip { get => _tooltip; private set => Set(ref _tooltip, value); }

    /// <summary>"Rewrite remote branch…" applies: behind by 1–5 and ahead by at most 5 (R32 rule, inconsistency 1 fixed).</summary>
    public bool CanRewriteRemote { get; private set; }

    public AppCommand Primary => _commands[RepositoryCommands.SyncPrimary];

    /// <summary>Menu items in order (null is a separator).</summary>
    public IReadOnlyList<AppCommand?> MenuItems =>
    [
        _commands[RepositoryCommands.Fetch], _commands[RepositoryCommands.Pull], _commands[RepositoryCommands.Push], null,
        _commands[RepositoryCommands.RewriteRemote]
    ];

    /// <summary>R32's rules (PARITY §4) with inconsistency 1 fixed: rewrite is offered when ahead and behind are both ≤ 5.</summary>
    public void Update(WorkspaceSession? session)
    {
        var status = session?.Status;
        (string verb, string icon, string command) = status switch
        {
            null => ("Fetch", "IconFetch", RepositoryCommands.Fetch),
            { Upstream: null, Branch: not null, Head: not null } => ("Publish", "IconPublish", RepositoryCommands.Push),
            { Behind: > 0 } => ("Pull", "IconPull", RepositoryCommands.Pull),
            { Ahead: > 0 } => ("Push", "IconPush", RepositoryCommands.Push),
            _ => ("Fetch", "IconFetch", RepositoryCommands.Fetch)
        };
        _verbCommand = command;
        Verb = verb;
        Icon = icon;
        Counts = status switch
        {
            { Ahead: > 0, Behind: > 0 } s => $"↑{s.Ahead} ↓{s.Behind}",
            { Ahead: > 0 } s => $"↑{s.Ahead}",
            { Behind: > 0 } s => $"↓{s.Behind}",
            _ => ""
        };
        Tooltip = status switch
        {
            { Upstream: { } upstream } s when s.Ahead + s.Behind > 0 => $"{verb} · {s.Ahead} ahead, {s.Behind} behind {upstream} at last fetch",
            { Upstream: { } upstream } => $"{verb} · in sync with {upstream} at last fetch",
            { Branch: not null } => $"{verb} · this branch has no upstream",
            _ => verb
        };
        Primary.Label = verb;
        Primary.Description = Tooltip;
        // The menu shows Fetch, Pull and Push as designed; the feature decides their enabled state in its handlers.
        CanRewriteRemote = status is { Upstream: not null, Branch: not null, Head: not null, Operation: null }
            and { Behind: > 0 and <= 5, Ahead: <= 5 };
        Primary.Refresh();
    }
}
