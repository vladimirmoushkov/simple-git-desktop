namespace GitWorktreeClient.Core;

public sealed record UndoCommitResult(string Message, bool Staged);

public sealed partial class GitRepository
{
    public const int MaximumRewriteDivergence = 5;

    public static bool IsSmallRemoteRewrite(int ahead, int behind) =>
        ahead is >= 0 and <= MaximumRewriteDivergence && behind is >= 0 and <= MaximumRewriteDivergence;

    private sealed record Upstream(string TrackingRef, string Remote, string RemoteRef);
    private sealed record ReplayCommit(string Tree, string Message,
        IReadOnlyDictionary<string, string> Identity);

    public async Task<string> UndoCommitAsync(RepositoryLocation repository, string branch, string expectedHead) =>
        (await UndoCommitWithPlacementAsync(repository, branch, expectedHead).ConfigureAwait(false)).Message;

    public async Task<UndoCommitResult> UndoCommitWithPlacementAsync(RepositoryLocation repository, string branch, string expectedHead)
    {
        var message = "";
        var staged = false;
        await InWriteLockAsync(repository, async () =>
        {
            var directory = await VerifyCheckoutAsync(repository, branch, expectedHead).ConfigureAwait(false);
            message = (await ReadMessagesAsync(repository, [expectedHead], CancellationToken.None).ConfigureAwait(false))[0];
            var parent = await _git.RunAsync(directory, ["rev-parse", "--verify", "--quiet", $"{expectedHead}^1"],
                CancellationToken.None).ConfigureAwait(false);
            parent.EnsureSuccess(1);
            var parentId = parent.ExitCode == 0 ? parent.Output.Trim() : null;
            staged = await UndoIndexAndRefAsync(repository, directory, branch, expectedHead, parentId).ConfigureAwait(false);
        }).ConfigureAwait(false);
        return new UndoCommitResult(message, staged);
    }

    private async Task<bool> UndoIndexAndRefAsync(RepositoryLocation repository, string directory, string branch,
        string expectedHead, string? parent)
    {
        var index = Path.Combine(repository.GitDirectory, "index");
        var indexLock = index + ".lock";
        var preparedIndex = Path.Combine(repository.GitDirectory, $"worktree-client-undo-{Guid.NewGuid():N}.index");
        var ownsLock = false;
        var keepStaged = false;
        try
        {
            await using (var locked = new FileStream(indexLock, FileMode.CreateNew, FileAccess.Write, FileShare.None,
                8192, FileOptions.Asynchronous))
            {
                ownsLock = true;
                var activeBranch = await _git.RunAsync(directory, ["symbolic-ref", "--quiet", "HEAD"], CancellationToken.None)
                    .ConfigureAwait(false);
                if (activeBranch.ExitCode != 0 || activeBranch.Output.Trim() != $"refs/heads/{branch}" ||
                    Operation(repository.GitDirectory) != null)
                    throw new GitException("The selected checkout changed before undo could update the index.", 1);
                var existing = await _git.RunAsync(directory, ["diff", "--cached", "--quiet", "--no-ext-diff",
                    "--ita-invisible-in-index", expectedHead, "--"], CancellationToken.None).ConfigureAwait(false);
                existing.EnsureSuccess(1);
                keepStaged = existing.ExitCode == 1;
                if (!keepStaged)
                {
                    if (File.Exists(index))
                        File.Copy(index, preparedIndex);
                    var replacement = await _git.RunAsync(directory,
                        parent == null ? ["read-tree", "--empty"] : ["read-tree", "--reset", parent],
                        CancellationToken.None, readOnly: false, indexFile: preparedIndex).ConfigureAwait(false);
                    replacement.EnsureSuccess();
                    await using var input = File.OpenRead(preparedIndex);
                    await input.CopyToAsync(locked).ConfigureAwait(false);
                    await locked.FlushAsync().ConfigureAwait(false);
                }

                await RunMutationAsync(directory, ["update-ref", "-m", "save commit before undo", "ORIG_HEAD", expectedHead],
                    false, false).ConfigureAwait(false);
                if (parent == null)
                    await RunMutationAsync(directory, ["update-ref", "-d", $"refs/heads/{branch}", expectedHead],
                        false, false).ConfigureAwait(false);
                else
                    await UpdateBranchAsync(directory, branch, parent, expectedHead, "undo last commit").ConfigureAwait(false);
            }

            if (!keepStaged)
            {
                try
                {
                    File.Move(indexLock, index, overwrite: true);
                    ownsLock = false;
                }
                catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
                {
                    try
                    {
                        await UpdateBranchAsync(directory, branch, expectedHead, parent ?? new string('0', expectedHead.Length),
                            "restore commit after undo index update failed").ConfigureAwait(false);
                    }
                    catch (GitException rollback)
                    {
                        throw new IOException("Git could not install the new index or restore the original branch tip. Refresh before continuing.",
                            new AggregateException(ex, rollback));
                    }
                    throw new IOException("Git could not install the new index. The original branch tip was restored.", ex);
                }
            }
            return keepStaged;
        }
        finally
        {
            if (ownsLock)
                File.Delete(indexLock);
            File.Delete(preparedIndex);
        }
    }

    public async Task<IReadOnlyList<string>> ReadMessagesAsync(RepositoryLocation repository, IReadOnlyList<string> commits,
        CancellationToken token)
    {
        if (commits.Count == 0)
            return [];
        foreach (var id in commits)
            EnsureObjectId(id);
        var result = await _git.RunAsync(repository.CommandDirectory,
            ["log", "--no-walk=unsorted", "--no-notes", "--format=%H%x00%B", "-z", .. commits, "--"], token).ConfigureAwait(false);
        result.EnsureSuccess();
        var fields = result.Output.Split('\0');
        var messages = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        for (var index = 0; index + 1 < fields.Length && fields[index].Length != 0; index += 2)
            messages[fields[index]] = fields[index + 1].TrimEnd('\r', '\n');
        return commits.Select(id => messages.TryGetValue(id, out var message) ? message :
            throw new GitException("Git could not read one of the selected commit messages.", 1)).ToArray();
    }

    public Task SquashCommitsAsync(RepositoryLocation repository, string branch, string expectedHead,
        IReadOnlyList<string> commits, string message, GitIdentity? identity = null)
    {
        ArgumentOutOfRangeException.ThrowIfLessThan(commits.Count, 2);
        ArgumentException.ThrowIfNullOrWhiteSpace(message);
        foreach (var id in commits)
            EnsureObjectId(id);

        return InWriteLockAsync(repository, async () =>
        {
            var directory = await VerifyCheckoutAsync(repository, branch, expectedHead).ConfigureAwait(false);
            var selection = await _git.RunAsync(directory,
                ["rev-list", "--no-walk=unsorted", "--parents", .. commits, "--"],
                CancellationToken.None).ConfigureAwait(false);
            selection.EnsureSuccess();
            var rows = Lines(selection.Output).Select(row => row.Split(' ', StringSplitOptions.RemoveEmptyEntries)).ToArray();
            if (rows.Length != commits.Count || rows.Any(row => row.Length is < 1 or > 2))
                throw new GitException("Select consecutive commits without merge commits.", 1);
            var links = rows.ToDictionary(row => row[0], row => row.ElementAtOrDefault(1), StringComparer.OrdinalIgnoreCase);
            var parents = links.Values.OfType<string>().ToHashSet(StringComparer.OrdinalIgnoreCase);
            var tips = links.Keys.Where(id => !parents.Contains(id)).ToArray();
            if (tips.Length != 1)
                throw new GitException("Select consecutive commits without merge commits.", 1);

            var newest = tips[0];
            string? parent = newest;
            var walked = 0;
            while (parent != null && links.TryGetValue(parent, out var previous))
            {
                parent = previous;
                walked++;
            }
            if (walked != commits.Count)
                throw new GitException("Select consecutive commits without merge commits.", 1);
            var replay = await ReadReplayTailAsync(directory, newest, expectedHead).ConfigureAwait(false);

            var sign = await _git.RunAsync(directory, ["config", "--type=bool", "--get", "commit.gpgsign"],
                CancellationToken.None).ConfigureAwait(false);
            sign.EnsureSuccess(1);
            string[] author = identity is { IsComplete: true }
                ? ["-c", $"user.name={identity.Name}", "-c", $"user.email={identity.Email}"] : [];
            var signed = sign.Output.Trim() == "true";
            var created = await WriteTreeCommitAsync(directory, $"{newest}^{{tree}}", parent, message, signed, author).ConfigureAwait(false);
            foreach (var commit in replay.Reverse())
                created = await WriteTreeCommitAsync(directory, commit.Tree, created, commit.Message, signed,
                    [], commit.Identity).ConfigureAwait(false);
            await UpdateBranchAsync(directory, branch, created, expectedHead, "squash selected commits").ConfigureAwait(false);
        });
    }

    private async Task<IReadOnlyList<ReplayCommit>> ReadReplayTailAsync(string directory, string newest, string expectedHead)
    {
        if (newest == expectedHead)
            return [];
        var ancestor = await _git.RunAsync(directory, ["merge-base", "--is-ancestor", newest, expectedHead],
            CancellationToken.None).ConfigureAwait(false);
        if (ancestor.ExitCode == 1)
            throw new GitException("Select commits from the current branch.", 1);
        ancestor.EnsureSuccess();

        const string format = "--format=%H%x00%P%x00%T%x00%an%x00%ae%x00%aI%x00%cn%x00%ce%x00%cI%x00%B";
        var history = await _git.RunAsync(directory, ["log", "--first-parent", "--no-notes", "--encoding=UTF-8", "-z", format,
            $"{newest}..{expectedHead}", "--"], CancellationToken.None).ConfigureAwait(false);
        history.EnsureSuccess();
        var fields = history.Output.Split('\0');
        if (fields.Length < 11 || (fields.Length - 1) % 10 != 0)
            throw new GitException("Git could not read the commits following the squash selection.", 1);

        var result = new List<ReplayCommit>();
        var next = expectedHead;
        for (var index = 0; index + 10 < fields.Length; index += 10)
        {
            var id = fields[index];
            var parent = fields[index + 1];
            if (id != next || parent.Length == 0 || parent.Contains(' '))
                throw new GitException("Squash across a merge is available only on a linear part of the current branch.", 1);

            result.Add(new ReplayCommit(fields[index + 2], fields[index + 9], new Dictionary<string, string>
            {
                ["GIT_AUTHOR_NAME"] = fields[index + 3], ["GIT_AUTHOR_EMAIL"] = fields[index + 4], ["GIT_AUTHOR_DATE"] = fields[index + 5],
                ["GIT_COMMITTER_NAME"] = fields[index + 6], ["GIT_COMMITTER_EMAIL"] = fields[index + 7], ["GIT_COMMITTER_DATE"] = fields[index + 8]
            }));
            next = parent;
        }
        if (next != newest)
            throw new GitException("Select commits on the first-parent history of the current branch.", 1);
        return result;
    }

    private async Task<string> WriteTreeCommitAsync(string directory, string tree, string? parent, string message,
        bool signed, string[] author, IReadOnlyDictionary<string, string>? environment = null)
    {
        string[] ancestry = parent == null ? [] : ["-p", parent];
        string[] signing = signed ? ["-S"] : [];
        var created = await _git.RunAsync(directory, [.. author, "commit-tree", tree, .. ancestry, .. signing, "-F", "-"],
            CancellationToken.None, readOnly: false, standardInput: message, commandEnvironment: environment).ConfigureAwait(false);
        created.EnsureSuccess();
        return created.Output.Trim();
    }

    public Task MergeBranchAsync(RepositoryLocation repository, string branch, string expectedHead, string source) =>
        InWriteLockAsync(repository, async () =>
        {
            var directory = await VerifyCheckoutAsync(repository, branch, expectedHead).ConfigureAwait(false);
            await RunMutationAsync(directory, ["merge", "--ff", "--no-edit", "--", $"refs/heads/{source}"],
                false, false).ConfigureAwait(false);
        });

    public async Task<RemoteRewrite> PrepareRemoteRewriteAsync(RepositoryLocation repository, string branch, string localCommit,
        CancellationToken token = default)
    {
        EnsureObjectId(localCommit);
        var directory = RequireWorktree(repository);
        var upstream = await FindUpstreamAsync(directory, branch, token).ConfigureAwait(false);
        if (upstream == null || upstream.Remote == "." || upstream.TrackingRef.Length == 0)
            throw new GitException("Choose a branch tracking a remote branch.", 1);

        var expected = await _git.RunAsync(directory, ["rev-parse", "--verify", "--quiet", $"{upstream.TrackingRef}^{{commit}}"],
            token).ConfigureAwait(false);
        if (expected.ExitCode == 1)
            throw new GitException("Fetch the remote branch before preparing a rewrite.", 1);
        expected.EnsureSuccess();
        await RequireSmallRewriteAsync(directory, localCommit, expected.Output.Trim(), token).ConfigureAwait(false);
        var pushUrl = await ReadPushUrlAsync(directory, upstream.Remote, token).ConfigureAwait(false);
        return new RemoteRewrite(branch, localCommit, upstream.Remote, upstream.RemoteRef, expected.Output.Trim(), pushUrl);
    }

    public Task RewriteRemoteAsync(RepositoryLocation repository, RemoteRewrite rewrite, GitAuthentication? authentication = null) =>
        InWriteLockAsync(repository, async () =>
        {
            EnsureObjectId(rewrite.ExpectedRemoteCommit);
            var directory = await VerifyCheckoutAsync(repository, rewrite.Branch, rewrite.LocalCommit).ConfigureAwait(false);
            var upstream = await FindUpstreamAsync(directory, rewrite.Branch, CancellationToken.None).ConfigureAwait(false);
            if (upstream == null || upstream.Remote == "." || upstream.Remote != rewrite.Remote || upstream.RemoteRef != rewrite.RemoteRef ||
                await ReadPushUrlAsync(directory, rewrite.Remote, CancellationToken.None).ConfigureAwait(false) != rewrite.PushUrl)
                throw new GitException("The upstream changed. Review the current target before rewriting it.", 1);
            await RequireSmallRewriteAsync(directory, rewrite.LocalCommit, rewrite.ExpectedRemoteCommit, CancellationToken.None)
                .ConfigureAwait(false);
            await RunMutationAsync(directory,
                ["push", $"--force-with-lease={rewrite.RemoteRef}:{rewrite.ExpectedRemoteCommit}", "--",
                    rewrite.Remote, $"{rewrite.LocalCommit}:{rewrite.RemoteRef}"], false, true,
                authentication: authentication).ConfigureAwait(false);
        });

    private async Task RequireSmallRewriteAsync(string directory, string local, string remote, CancellationToken token)
    {
        var result = await _git.RunAsync(directory, ["rev-list", "--left-right", $"--max-count={MaximumRewriteDivergence * 2 + 1}",
            $"{local}...{remote}", "--"], token).ConfigureAwait(false);
        result.EnsureSuccess();
        var commits = Lines(result.Output);
        if (!IsSmallRemoteRewrite(commits.Count(row => row.StartsWith('<')), commits.Count(row => row.StartsWith('>'))))
            throw new GitException($"Remote rewrite is available for differences of up to {MaximumRewriteDivergence} commits on either side.", 1);
    }

    private async Task<string> ReadPushUrlAsync(string directory, string remote, CancellationToken token)
    {
        var result = await _git.RunAsync(directory, ["remote", "get-url", "--push", "--all", "--", remote], token).ConfigureAwait(false);
        result.EnsureSuccess();
        var urls = Lines(result.Output);
        if (urls.Length != 1)
            throw new GitException("Remote rewrite requires a single push URL.", 1);
        return urls[0];
    }

    private async Task<Upstream?> FindUpstreamAsync(string directory, string branch, CancellationToken token)
    {
        var reference = $"refs/heads/{branch}";
        var result = await _git.RunAsync(directory,
            ["for-each-ref", "--format=%(refname)%00%(upstream)%00%(upstream:remotename)%00%(upstream:remoteref)", reference],
            token).ConfigureAwait(false);
        result.EnsureSuccess();
        var fields = Lines(result.Output).Select(line => line.Split('\0'))
            .FirstOrDefault(row => row.Length == 4 && row[0] == reference);
        return fields is [_, _, { Length: > 0 }, _] && fields[3].StartsWith("refs/heads/", StringComparison.Ordinal)
            ? new Upstream(fields[1], fields[2], fields[3]) : null;
    }

    private async Task<string> VerifyCheckoutAsync(RepositoryLocation repository, string branch, string expectedHead)
    {
        EnsureObjectId(expectedHead);
        var directory = RequireWorktree(repository);
        var head = await _git.RunAsync(directory, ["symbolic-ref", "--quiet", "HEAD"], CancellationToken.None).ConfigureAwait(false);
        if (head.ExitCode != 0 || head.Output.Trim() != $"refs/heads/{branch}" ||
            await ResolveTipAsync(repository).ConfigureAwait(false) != expectedHead || Operation(repository.GitDirectory) != null)
            throw new GitException("The selected branch or HEAD changed, or Git has an operation in progress. Refresh and try again.", 1);
        return directory;
    }

    private Task UpdateBranchAsync(string directory, string branch, string newHead, string expectedHead, string reason)
    {
        EnsureObjectId(newHead);
        return RunMutationAsync(directory,
            ["update-ref", "-m", reason, $"refs/heads/{branch}", newHead, expectedHead], false, false);
    }
}
