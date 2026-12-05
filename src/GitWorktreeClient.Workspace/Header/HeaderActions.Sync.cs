using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Operations;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Workspace.Header;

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

    /// <summary>Fetch: cancellable, with the saved authentication per remote (R32).</summary>
    private async Task FetchAsync()
    {
        if (Session is not { } session)
            return;
        var profiles = Profiles(session);
        await RunWriteAsync("Fetching…", operation => session.Git.FetchAsync(session.Location, operation.Token, profiles),
            "Fetch completed", OperationOptions.Write).ConfigureAwait(true);
    }

    /// <summary>
    /// Pull (inconsistency 19: R32's pull could not be cancelled). The network transfer is a cancellable fetch of the
    /// branch's remote (atomic: a cancel leaves the refs as they were); the fast-forward that follows is a local write
    /// that must finish, so Cancel is withdrawn for it ("Fast-forwarding…").
    /// <para>Core: <c>PullAsync</c> has no CancellationToken yet; with one, the second phase becomes cancellable too
    /// (<see cref="SyncTransport.PullAsync"/> is the one line to change).</para>
    /// </summary>
    private async Task PullAsync()
    {
        if (Session is not { Status: { Branch: { } branch, Upstream: { } upstream } } session)
            return;
        var profiles = Profiles(session);
        await RunWriteAsync("Pulling…", async operation =>
        {
            operation.Report($"Fetching {upstream}…");
            await session.Git.FetchAsync(session.Location, operation.Token, profiles).ConfigureAwait(true);
            operation.Token.ThrowIfCancellationRequested();
            operation.EnterFinishing($"Fast-forwarding {branch} to {upstream}…");
            await SyncTransport.PullAsync(session.Git, session.Location, profiles, CancellationToken.None).ConfigureAwait(true);
        }, "Pull completed", OperationOptions.Write).ConfigureAwait(true);
    }

    /// <summary>
    /// Push, or Publish for a branch without an upstream: choose the remote (origin or the first one), push and track
    /// it. With no remote it goes to "Add remote…" instead of pointing to a terminal (inconsistency 21).
    /// </summary>
    private async Task PushAsync()
    {
        if (Session is not { Status: { Branch: { } branch } status } session)
            return;
        var profiles = Profiles(session);
        if (status.Upstream != null)
        {
            await RunWriteAsync($"Pushing {branch}…", _ => SyncTransport.PushAsync(session.Git, session.Location, branch, null, profiles,
                CancellationToken.None), "Push completed", SyncTransport.PushOptions).ConfigureAwait(true);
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
        var dialog = new PublishDialog(branch, remotes);
        if (!await _dialogs.ShowAsync(dialog).ConfigureAwait(true) || dialog.Remote.Selected is not string remote ||
            !remotes.Contains(remote) || !CanStillWrite(session))
            return;
        await RunWriteAsync($"Publishing {branch} to {remote}…", _ => SyncTransport.PushAsync(session.Git, session.Location, branch, remote,
            profiles, CancellationToken.None), $"Published {branch} to {remote}", SyncTransport.PushOptions).ConfigureAwait(true);
    }

    /// <summary>
    /// "Rewrite remote branch…" (R32 <c>OnRewriteRemote</c>): prepare (a cancellable read that pins the lease to the
    /// last fetched remote tip), confirm by typing the branch name exactly, then a force-with-lease push of that tip.
    /// Nothing fetches in between, so if the remote moved after the last fetch Git refuses the push ("stale info").
    /// </summary>
    private async Task RewriteRemoteAsync()
    {
        if (Session is not { Status: { Branch: { } branch, Head: { } head } status } session || !_title.Sync.State.CanRewrite)
            return;
        var rewrite = await ReadAsync("Preparing remote rewrite…",
            token => session.Git.PrepareRemoteRewriteAsync(session.Location, branch, head, token)).ConfigureAwait(true);
        if (rewrite == null)
            return;
        if (!SameCheckout(session) || Session?.Status.Head != head)
        {
            _operations.ShowNotice(CheckoutChanged);
            return;
        }
        var dialog = new RewriteRemoteDialog(rewrite, status.Ahead, status.Behind);
        if (!await _dialogs.ShowAsync(dialog).ConfigureAwait(true))
            return;
        if (!string.Equals(dialog.Confirmation.Text, dialog.RemoteBranch, StringComparison.Ordinal))
        {
            _operations.ShowNotice("The remote branch name did not match.");
            return;
        }
        if (!CanStillWrite(session))
            return;
        var authentication = RepositoryRegistry.Authentication(_workspace.Settings.Current, session.Location.CommonDirectory, rewrite.Remote);
        await RunWriteAsync($"Rewriting {rewrite.Remote}/{dialog.RemoteBranch}…", async _ =>
        {
            try
            {
                await session.Git.RewriteRemoteAsync(session.Location, rewrite, authentication).ConfigureAwait(true);
            }
            catch (GitException ex) when (SyncTransport.IsStaleLease(ex))
            {
                throw new GitException(
                    $"{rewrite.Remote}/{dialog.RemoteBranch} moved after your last fetch, so Git refused to replace it. " +
                    $"Fetch, review the new commits and try again.\n\n{ex.Message}", ex.ExitCode);
            }
        }, "Remote branch rewritten", OperationOptions.UncancellableWrite).ConfigureAwait(true);
    }
}

/// <summary>
/// The transport calls whose Core methods do not take a CancellationToken yet (PullAsync, PushAsync). Callers pass a
/// token already; when Core gains the overloads, only these lines change, and <see cref="PushOptions"/> becomes
/// <see cref="OperationOptions.Write"/>.
/// </summary>
public static class SyncTransport
{
    /// <summary>Push is not cancellable until Core's PushAsync takes a token.</summary>
    public static OperationOptions PushOptions { get; } = OperationOptions.UncancellableWrite;

    public static Task PullAsync(GitRepository git, RepositoryLocation location, IReadOnlyDictionary<string, GitAuthentication> profiles,
        CancellationToken token) => git.PullAsync(location, profiles);

    public static Task PushAsync(GitRepository git, RepositoryLocation location, string branch, string? remote,
        IReadOnlyDictionary<string, GitAuthentication> profiles, CancellationToken token) =>
        git.PushAsync(location, branch, remote, profiles);

    /// <summary>Git's answer when a force-with-lease push finds the remote branch moved: "! [rejected] … (stale info)".</summary>
    public static bool IsStaleLease(GitException exception) =>
        exception.Message.Contains("stale info", StringComparison.OrdinalIgnoreCase);
}
