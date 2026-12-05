using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Operations;
using GitWorktreeClient.Workspace.Settings;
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
        var dialog = new PublishDialog(branch, remotes);
        if (!await _dialogs.ShowAsync(dialog).ConfigureAwait(true) || dialog.Remote.Selected is not string remote ||
            !remotes.Contains(remote) || !CanStillWrite(session))
            return;
        await RunTransportAsync(session, remote, $"Publishing {branch} to {remote}…", $"Publishing {branch}", (transport, progress, token) =>
                transport.Git.PushAsync(session.Location, branch, remote, progress, token, transport.Profiles),
            $"Published {branch} to {remote}").ConfigureAwait(true);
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
    /// <summary>
    /// Rewrite is not cancellable until Core's <c>RewriteRemoteAsync</c> takes progress and a token; then
    /// <see cref="RewriteRemoteAsync"/> calls it and this becomes <see cref="OperationOptions.Write"/>.
    /// </summary>
    public static OperationOptions RewriteOptions { get; } = OperationOptions.UncancellableWrite;

    public static Task RewriteRemoteAsync(GitRepository git, RepositoryLocation location, RemoteRewrite rewrite,
        GitAuthentication? authentication, IProgress<GitProgress> progress, CancellationToken token) =>
        git.RewriteRemoteAsync(location, rewrite, authentication);

    /// <summary>Git's answer when a force-with-lease push finds the remote branch moved: "! [rejected] … (stale info)".</summary>
    public static bool IsStaleLease(GitException exception) =>
        exception.Message.Contains("stale info", StringComparison.OrdinalIgnoreCase);

    /// <summary>
    /// What a transport runs with. <see cref="Profiles"/> goes to Core's fetch, pull and push, <see cref="Single"/> to
    /// calls for one remote. On macOS and Linux an OpenSSH mode runs through a Git instance of its own
    /// (<see cref="SettingsFeature.Route"/>), disposed with the plan.
    /// </summary>
    public sealed record Plan(GitRepository Git, IReadOnlyDictionary<string, GitAuthentication> Profiles, GitAuthentication? Single,
        bool MayPrompt, bool OwnsGit) : IDisposable
    {
        public void Dispose()
        {
            if (OwnsGit)
                Git.Dispose();
        }
    }

    /// <summary>The saved authentication of the repository for a transport to <paramref name="remote"/> (null: Git's choice).</summary>
    public static async Task<Plan> PlanAsync(SettingsFeature settings, WorkspaceSession session, string? remote)
    {
        var saved = settings.AuthenticationFor(session.Location.CommonDirectory);
        var single = remote != null ? saved.GetValueOrDefault(remote) : null;
        var mayPrompt = AuthenticationRules.MayPrompt(single, null);
        if (saved.Values.All(mode => AuthenticationRules.CoreSupports(mode, settings.Os)))
            return new Plan(session.Git, saved, single, mayPrompt, false);
        // Core cannot run some saved mode here (OpenSSH on macOS and Linux): the remote's own mode goes through a routed
        // Git (created on a worker); the others are left out, so Core never applies a mode it cannot run.
        var route = await Task.Run(() => settings.Route(session.Git, single)).ConfigureAwait(true);
        var usable = saved.Where(entry => entry.Key != remote && AuthenticationRules.CoreSupports(entry.Value, settings.Os))
            .ToDictionary(entry => entry.Key, entry => entry.Value, StringComparer.Ordinal);
        if (!route.UsesOwnEnvironment && single != null)
            usable[remote!] = single;
        return new Plan(route.Git, usable, route.Authentication, mayPrompt, route.UsesOwnEnvironment);
    }
}
