using SimpleGit.Core;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Workspace.Header;

// Sync: fetch, pull, push / publish, rewrite remote branch (PARITY §4).
public sealed partial class HeaderActions
{
    private void AttachSync()
    {
        var sync = _title.Sync;
        _commands[RepositoryCommands.Fetch].SetHandler(_ => FetchAsync(), _ => Ready && sync.State.CanFetch,
            _ => NotReadyReason() ?? sync.State.FetchBlocked);
        _commands[RepositoryCommands.Pull].SetHandler(_ => PullAsync(), _ => Ready && sync.State.CanPull,
            _ => NotReadyReason() ?? sync.State.PullBlocked);
        _commands[RepositoryCommands.Push].SetHandler(_ => PushAsync(), _ => Ready && sync.State.CanPush,
            _ => NotReadyReason() ?? sync.State.PushBlocked);
        _commands[RepositoryCommands.RewriteRemote].SetHandler(_ => RewriteRemoteAsync(), _ => Ready && sync.State.CanRewrite,
            _ => NotReadyReason() ?? sync.State.RewriteBlocked);
    }

    /// <summary>Fetch: cancellable while data moves, with the saved authentication per remote and Git's progress.</summary>
    private async Task FetchAsync()
    {
        if (Session is not { } session)
            return;
        await RunTransportAsync(session, null, "Fetching…", "Fetching", (transport, progress, token) =>
            transport.Git.FetchAsync(session.Location, progress, token, transport.Profiles), "Fetch completed").ConfigureAwait(true);
    }

    /// <summary>
    /// Pull (inconsistency 19: R32's pull could not be cancelled): one fast-forward pull with Git's progress. Core keeps
    /// it cancellable while the fetch transfers data; once the working tree is updated it runs to completion and the
    /// status row says "Finishing…" without Cancel.
    /// </summary>
    private async Task PullAsync()
    {
        if (Session is not { Status: { Branch: not null, Upstream: { } upstream } } session)
            return;
        await RunTransportAsync(session, RemoteOf(upstream), "Pulling…", $"Pulling {upstream}", (transport, progress, token) =>
            transport.Git.PullAsync(session.Location, progress, token, transport.Profiles), "Pull completed").ConfigureAwait(true);
    }

    /// <summary>
    /// Push, or Publish for a branch without an upstream: choose the remote (origin or the first one), push and track
    /// it. Cancellable until every object is sent (then the remote decides: "Finishing…"). With no remote it goes to
    /// "Add remote…" instead of pointing to a terminal (inconsistency 21).
    /// </summary>
    private async Task PushAsync()
    {
        if (Session is not { Status: { Branch: { } branch } status } session)
            return;
        if (status.Upstream is { } upstream)
        {
            await RunTransportAsync(session, RemoteOf(upstream), $"Pushing {branch}…", $"Pushing {branch}", (transport, progress, token) =>
                transport.Git.PushAsync(session.Location, branch, null, progress, token, transport.Profiles), "Push completed").ConfigureAwait(true);
            return;
        }
        var remotes = _title.Remotes ?? await ReadAsync("Reading remotes…",
            token => session.Git.ListRemotesAsync(session.Location, token)).ConfigureAwait(true);
        if (remotes == null || !SameCheckout(session))
            return;
        if (remotes.Count == 0)
        {
            var configure = _commands[SettingsCommands.ConfigureRemote];
            if (!configure.IsImplemented || !await configure.ExecuteAsync().ConfigureAwait(true))
                _operations.ShowNotice("Add a remote with Add remote… before publishing this branch.");
            return;
        }
        // The dialog opens with the cached remotes; they are read again behind it.
        var dialog = new PublishDialog(branch, remotes);
        var shown = _dialogs.ShowAsync(dialog);
        LoadBehind(dialog, session, "Reading remotes…", token => _title.ReadInventoryAsync(session, token),
            inventory => dialog.Remote.SetItems(inventory.Remotes.Cast<object>().ToArray()));
        if (!await shown.ConfigureAwait(true) || dialog.Remote.Selected is not string remote ||
            !dialog.Remote.Items.Contains(remote) || !CanStillWrite(session))
            return;
        await RunTransportAsync(session, remote, $"Publishing {branch} to {remote}…", $"Publishing {branch}", (transport, progress, token) =>
                transport.Git.PushAsync(session.Location, branch, remote, progress, token, transport.Profiles),
            $"Published {branch} to {remote}").ConfigureAwait(true);
    }

    /// <summary>
    /// "Rewrite remote branch…" (R32 <c>OnRewriteRemote</c>): the confirmation opens at once on the upstream and
    /// prepares behind it (a read that pins the lease to the last fetched remote tip); confirm by typing the branch name
    /// exactly, then a force-with-lease push of that tip. Nothing fetches in between, so if the remote moved after the
    /// last fetch Git refuses the push ("stale info").
    /// </summary>
    private async Task RewriteRemoteAsync()
    {
        if (Session is not { Status: { Branch: { } branch, Head: { } head, Upstream: { } upstream } status } session ||
            !_title.Sync.State.CanRewrite)
            return;
        var remoteName = RemoteOf(upstream) ?? "";
        var dialog = new RewriteRemoteDialog(remoteName, remoteName.Length > 0 ? upstream[(remoteName.Length + 1)..] : upstream, head,
            status.Ahead, status.Behind);
        var shown = _dialogs.ShowAsync(dialog);
        LoadBehind(dialog, session, "Preparing remote rewrite…",
            token => session.Git.PrepareRemoteRewriteAsync(session.Location, branch, head, token), dialog.Prepared,
            error => dialog.Refuse(OperationError.From(error).Summary));
        if (!await shown.ConfigureAwait(true) || dialog.Rewrite is not { } rewrite)
            return;
        if (!string.Equals(dialog.Confirmation.Text, dialog.RemoteBranch, StringComparison.Ordinal))
        {
            _operations.ShowNotice("The remote branch name did not match.");
            return;
        }
        if (!CanStillWrite(session))
            return;
        if (Session?.Status.Head != head)
        {
            _operations.ShowNotice(CheckoutChanged);
            return;
        }
        await RunTransportAsync(session, rewrite.Remote, $"Rewriting {rewrite.Remote}/{dialog.RemoteBranch}…",
            $"Rewriting {rewrite.Remote}/{dialog.RemoteBranch}", async (transport, progress, token) =>
            {
                try
                {
                    await SyncTransport.RewriteRemoteAsync(transport.Git, session.Location, rewrite, transport.Single, progress, token)
                        .ConfigureAwait(true);
                }
                catch (GitException ex) when (SyncTransport.IsStaleLease(ex))
                {
                    throw new GitException(
                        $"{rewrite.Remote}/{dialog.RemoteBranch} moved after your last fetch, so Git refused to replace it. " +
                        $"Fetch, review the new commits and try again.\n\n{ex.Message}", ex.ExitCode);
                }
            }, "Remote branch rewritten", SyncTransport.RewriteOptions).ConfigureAwait(true);
    }

    /// <summary>
    /// Runs a transport of the open repository as a write: the saved authentication of <paramref name="remote"/> (null:
    /// the remote Git picks), Git's phase and percent in the status row, "Waiting for sign-in…" while a prompt may be
    /// open, and Cancel until Core says the operation must finish.
    /// </summary>
    private Task<bool> RunTransportAsync(WorkspaceSession session, string? remote, string text, string subject,
        Func<SyncTransport.Plan, IProgress<GitProgress>, CancellationToken, Task> work, string notice, OperationOptions? options = null) =>
        RunWriteAsync(text, async operation =>
        {
            using var transport = await SyncTransport.PlanAsync(_settings, session, remote ?? DefaultRemote(session)).ConfigureAwait(true);
            using var progress = new GitOperationProgress(operation, subject, _workspace.Time, transport.MayPrompt);
            await work(transport, progress, operation.Token).ConfigureAwait(true);
        }, notice, options ?? OperationOptions.Write);

    /// <summary>The remote of an upstream such as "origin/main" (the longest known remote name that prefixes it).</summary>
    private string? RemoteOf(string upstream) =>
        _title.Remotes?.Where(name => upstream.StartsWith(name + "/", StringComparison.Ordinal)).MaxBy(name => name.Length)
        ?? (upstream.IndexOf('/') is > 0 and var slash ? upstream[..slash] : null);

    /// <summary>The remote a plain <c>git fetch</c> uses: the branch's, the only one, or origin (as Core picks it).</summary>
    private string? DefaultRemote(WorkspaceSession session)
    {
        if (session.Status.Upstream is { } upstream)
            return RemoteOf(upstream);
        return _title.Remotes switch
        {
            [var only] => only,
            { } names when names.Contains("origin") => "origin",
            _ => null
        };
    }
}

/// <summary>The Git instance and saved authentication for one transport, and the Core calls without an overload yet.</summary>
public static class SyncTransport
{
    /// <summary>Rewrite is cancellable until every object is written (Core main b96d629); then "Finishing…".</summary>
    public static OperationOptions RewriteOptions { get; } = OperationOptions.Write;

    public static Task RewriteRemoteAsync(GitRepository git, RepositoryLocation location, RemoteRewrite rewrite,
        GitAuthentication? authentication, IProgress<GitProgress> progress, CancellationToken token) =>
        git.RewriteRemoteAsync(location, rewrite, progress, token, authentication);

    /// <summary>Git's answer when a force-with-lease push finds the remote branch moved: "! [rejected] … (stale info)".</summary>
    public static bool IsStaleLease(GitException exception) =>
        exception.Message.Contains("stale info", StringComparison.OrdinalIgnoreCase);

    /// <summary>
    /// What a transport runs with: the session's Git, the saved authentication by remote (<see cref="Profiles"/>, for
    /// Core's fetch, pull and push) and the one remote's (<see cref="Single"/>). Core runs every saved mode itself
    /// (main bc3d7f0 accepts executable SSH clients on macOS and Linux), so no routed Git instance is needed.
    /// </summary>
    public sealed record Plan(GitRepository Git, IReadOnlyDictionary<string, GitAuthentication> Profiles, GitAuthentication? Single,
        bool MayPrompt) : IDisposable
    {
        public void Dispose() { }
    }

    /// <summary>The saved authentication of the repository for a transport to <paramref name="remote"/> (null: Git's choice).</summary>
    public static Task<Plan> PlanAsync(SettingsFeature settings, WorkspaceSession session, string? remote)
    {
        var saved = settings.AuthenticationFor(session.Location.CommonDirectory);
        var single = remote != null ? saved.GetValueOrDefault(remote) : null;
        return Task.FromResult(new Plan(session.Git, saved, single, AuthenticationRules.MayPrompt(single, null)));
    }
}
