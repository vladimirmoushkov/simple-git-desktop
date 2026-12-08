using System.Collections.Concurrent;
using System.Globalization;
using System.Runtime.CompilerServices;

namespace SimpleGit.Core;

public sealed partial class GitRepository
{
    private readonly GitProcess _git;
    private readonly IndexCache _indexes = new();
    private readonly RouteSelector _statusRoutes = new(GitReadOptions.DefaultNativeFastEnoughMs);
    private readonly NativeRepositoryPool _handles;
    private readonly GitHelperPool _helpers;

    /// <summary>Read strategy switches (internal: benchmark and equivalence tests force single routes).</summary>
    internal GitReadOptions ReadOptions { get; } = new();
    private readonly ConcurrentDictionary<string, SemaphoreSlim> _writes =
        new(OperatingSystem.IsWindows() ? StringComparer.OrdinalIgnoreCase : StringComparer.Ordinal);

    public GitRepository(string executable, IReadOnlyDictionary<string, string>? environment = null)
    {
        if (!Path.IsPathFullyQualified(executable) || !File.Exists(executable))
            throw new FileNotFoundException(OperatingSystem.IsWindows()
                ? "Choose the absolute path to the Git for Windows executable."
                : "Choose the absolute path to the git program.", executable);
        _git = new GitProcess(executable, environment);
        _handles = new NativeRepositoryPool(SharedConfigFiles);
        _helpers = new GitHelperPool(_git, SharedConfigFiles);
    }

    private IReadOnlyList<string> SharedConfigFiles() => _git.Locations.Current is { } locations
        ? [.. locations.ConfigGlobal, locations.ConfigSystem ?? ""] : [];

    /// <summary>The page size History uses by default (<see cref="OpenHistory"/>).</summary>
    public const int HistoryPageSize = 200;

    /// <summary>The Git executable this instance was created with (for example to open a terminal with the same Git).</summary>
    public string ExecutablePath => _git.Executable;

    public static string? FindGit() => GitProcess.ExistingExecutables().FirstOrDefault();
    public static IReadOnlyList<string> FindGitExecutables() => GitProcess.ExistingExecutables().ToArray();

    public async Task<RepositoryLocation> OpenAsync(string directory, CancellationToken token = default)
    {
        var path = Path.GetFullPath(directory);
        var info = await _git.RunAsync(path,
            ["rev-parse", "--path-format=absolute", "--git-common-dir", "--absolute-git-dir",
                "--is-bare-repository", "--is-inside-work-tree", "--show-toplevel"], token).ConfigureAwait(false);
        var values = Lines(info.Output);
        if (values is [_, _, "true", "false"] && info.ExitCode == 128)
            return new RepositoryLocation(Path.GetFullPath(values[0]), Path.GetFullPath(values[1]), null, true);
        info.EnsureSuccess();
        if (values is [_, _, "false", "true", _])
            return new RepositoryLocation(Path.GetFullPath(values[0]), Path.GetFullPath(values[1]),
                Path.GetFullPath(values[4]), false);
        throw new GitException("Open a checkout directory or a bare repository.", -1);
    }

    public async Task<RepositoryLocation> InitializeAsync(string directory, CancellationToken token = default)
    {
        var path = Path.GetFullPath(directory);
        var parent = Path.GetDirectoryName(path) ?? path;
        var result = await _git.RunAsync(parent, ["init", "--initial-branch=main", "--", path],
            token, readOnly: false).ConfigureAwait(false);
        result.EnsureSuccess();
        return await OpenAsync(path, token).ConfigureAwait(false);
    }

    public async Task<RepositoryLocation> CloneAsync(string remote, string directory, CancellationToken token = default,
        GitAuthentication? authentication = null)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(remote);
        if (Uri.TryCreate(remote, UriKind.Absolute, out var uri) && uri.Scheme is "http" or "https"
            && (uri.UserInfo.Contains(':') || uri.Query.Length > 0))
            throw new ArgumentException("Enter the repository URL and sign in through Git Credential Manager.", nameof(remote));

        var path = Path.GetFullPath(directory);
        var parent = Path.GetDirectoryName(path) ?? throw new ArgumentException("Choose a parent folder.", nameof(directory));
        if (authentication != null)
            await Task.Run(() => authentication.Validate(remote), token).ConfigureAwait(false);
        var result = await RunTransportAsync(parent, ["clone", "--", remote, path],
            token, authentication, readOnly: false).ConfigureAwait(false);
        result.EnsureSuccess();
        return await OpenAsync(path, token).ConfigureAwait(false);
    }

    public Task<IReadOnlyList<Worktree>> ListWorktreesAsync(RepositoryLocation repository,
        CancellationToken token = default) => ListWorktreesAsync(repository.CommandDirectory, token);

    public async Task<IReadOnlyList<Worktree>> ListWorktreesAsync(string directory,
        CancellationToken token = default)
    {
        var result = await _git.RunAsync(directory, ["worktree", "list", "--porcelain", "-z"],
            token).ConfigureAwait(false);
        result.EnsureSuccess();
        var worktrees = new List<Worktree>();
        var fields = new Dictionary<string, string>(StringComparer.Ordinal);

        foreach (var field in result.Output.Split('\0'))
        {
            if (field.Length == 0)
            {
                if (fields.TryGetValue("worktree", out var path))
                {
                    worktrees.Add(new Worktree(Path.GetFullPath(path), fields.GetValueOrDefault("HEAD"),
                        ShortBranch(fields.GetValueOrDefault("branch")), worktrees.Count == 0,
                        fields.ContainsKey("bare"), fields.ContainsKey("detached"), fields.ContainsKey("locked"),
                        fields.GetValueOrDefault("locked"), fields.ContainsKey("prunable"),
                        fields.GetValueOrDefault("prunable")));
                }
                fields.Clear();
                continue;
            }

            var space = field.IndexOf(' ');
            if (space < 0)
                fields[field] = "";
            else
                fields[field[..space]] = field[(space + 1)..];
        }
        return worktrees;
    }

    /// <summary>
    /// <c>git status</c> as Git answers it by default: a submodule with modified or untracked files inside is a change
    /// (Git runs a status inside every initialized submodule for that). The workspace refresh uses
    /// <see cref="ReadWorkspaceStatusAsync"/> instead, which leaves the submodules' content out.
    /// </summary>
    public Task<RepositoryStatus> GetStatusAsync(RepositoryLocation repository, CancellationToken token = default) =>
        GetStatusAsync(repository, submoduleContent: true, token);

    private async Task<RepositoryStatus> GetStatusAsync(RepositoryLocation repository, bool submoduleContent, CancellationToken token)
    {
        if (repository.WorktreePath == null)
        {
            var tip = await ResolveTipAsync(repository, token).ConfigureAwait(false);
            return new RepositoryStatus(tip, null, null, 0, 0, [], null);
        }

        var result = await _git.RunAsync(repository.WorktreePath, StatusArguments(submoduleContent), token).ConfigureAwait(false);
        result.EnsureSuccess();
        return ParseStatus(result.Output, Operation(repository.GitDirectory)) with { SubmoduleContent = submoduleContent };
    }

    /// <summary>
    /// The arguments of the checkout status, in one place: <see cref="GetStatusAsync(RepositoryLocation, bool, CancellationToken)"/>
    /// reads with them, and the speed-up's warm-up (<see cref="ApplySpeedUpAsync"/>) runs exactly the same command so the
    /// untracked cache it stores is the one these reads use.
    /// <para>
    /// --ignore-submodules=dirty: a submodule whose recorded commit moved is still a change, but Git does not run a
    /// status inside each submodule (seconds per large submodule); HasChangesInsideAsync reads that afterwards.
    /// status.showUntrackedFiles=all (for this command only): Git uses the untracked cache for --untracked-files=all
    /// only when the configured mode is "all" too (dir.c, validate_untracked_cache). It is not set on the recursive
    /// read: Git passes -c options on to the status it runs inside each submodule.
    /// </para>
    /// </summary>
    internal static IReadOnlyList<string> StatusArguments(bool submoduleContent) =>
        submoduleContent ? RecursiveStatusArguments : RefreshStatusArguments;

    private static readonly string[] RecursiveStatusArguments = ["status", "--porcelain=v2", "--branch", "--untracked-files=all", "-z"];

    private static readonly string[] RefreshStatusArguments =
        ["-c", "status.showUntrackedFiles=all", "status", "--porcelain=v2", "--branch", "--untracked-files=all", "--ignore-submodules=dirty", "-z"];

    public async Task<string?> ResolveTipAsync(RepositoryLocation repository, CancellationToken token = default)
    {
        var result = await _git.RunAsync(repository.CommandDirectory, ["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
            token).ConfigureAwait(false);
        result.EnsureSuccess(1);
        return result.ExitCode == 0 ? result.Output.Trim() : null;
    }

    public async Task<IReadOnlyList<BranchReference>> ListBranchesAsync(RepositoryLocation repository,
        CancellationToken token = default)
    {
        var result = await _git.RunAsync(repository.CommandDirectory,
            ["for-each-ref", "--sort=refname", "--format=%(refname)%00%(worktreepath)", "refs/heads/"], token)
            .ConfigureAwait(false);
        result.EnsureSuccess();
        return Lines(result.Output).Select(line => line.Split('\0', 2))
            .Where(fields => fields.Length == 2 && fields[0].StartsWith("refs/heads/", StringComparison.Ordinal))
            .Select(fields => new BranchReference(fields[0]["refs/heads/".Length..],
                fields[1].Length > 0 ? Path.GetFullPath(fields[1]) : null)).ToArray();
    }

    public Task StageAsync(RepositoryLocation repository, Change file) => StageAsync(repository, [file]);

    public Task StageAsync(RepositoryLocation repository, IReadOnlyList<Change> files)
    {
        var selection = FilePathspec(files, indexed: false);
        return MutateAsync(repository, ["add", "-A", "--pathspec-from-file=-", "--pathspec-file-nul"],
            workingTree: true, literal: true, standardInput: selection);
    }

    public Task UnstageAsync(RepositoryLocation repository, Change file) => UnstageAsync(repository, [file]);

    public async Task UnstageAsync(RepositoryLocation repository, IReadOnlyList<Change> files)
    {
        var selection = FilePathspec(files, indexed: true);
        await InWriteLockAsync(repository, async () =>
        {
            var tip = await ResolveTipAsync(repository).ConfigureAwait(false);
            IReadOnlyList<string> args = tip == null
                ? ["rm", "--cached", "-f", "--pathspec-from-file=-", "--pathspec-file-nul"]
                : ["restore", "--staged", "--pathspec-from-file=-", "--pathspec-file-nul"];
            await RunMutationAsync(RequireWorktree(repository), args, true, false, selection).ConfigureAwait(false);
        }).ConfigureAwait(false);
    }

    private static string FilePathspec(IReadOnlyList<Change> files, bool indexed)
    {
        ArgumentOutOfRangeException.ThrowIfZero(files.Count);
        var paths = new HashSet<string>(StringComparer.Ordinal);
        foreach (var file in files)
        {
            paths.Add(file.Path);
            if ((indexed ? file.IndexCode : file.WorktreeCode) == 'R' && file.OldPath != null)
                paths.Add(file.OldPath);
        }
        return string.Join('\0', paths) + '\0';
    }

    public Task CommitAsync(RepositoryLocation repository, string message, GitIdentity? defaultIdentity = null)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(message);
        IReadOnlyList<string> args = defaultIdentity is { IsComplete: true } identity
            ? ["-c", $"user.name={identity.Name}", "-c", $"user.email={identity.Email}", "commit", "--message", message]
            : ["commit", "--message", message];
        return MutateAsync(repository, args, workingTree: true);
    }

    public Task SwitchAsync(RepositoryLocation repository, string branch) =>
        MutateAsync(repository, ["switch", "--", branch], workingTree: true);

    public Task CreateBranchAsync(RepositoryLocation repository, string name) =>
        MutateAsync(repository, ["switch", "--create", name], workingTree: true);

    public Task DeleteBranchAsync(RepositoryLocation repository, string name) =>
        MutateAsync(repository, ["branch", "--delete", "--", name]);

    public Task FetchAsync(RepositoryLocation repository) => FetchAsync(repository, CancellationToken.None);

    public Task FetchAsync(RepositoryLocation repository, CancellationToken token,
        IReadOnlyDictionary<string, GitAuthentication>? authentication = null) =>
        InWriteLockAsync(repository, async () =>
        {
            var directory = repository.CommandDirectory;
            var remote = authentication is { Count: > 0 } ? await FetchRemoteAsync(directory, token).ConfigureAwait(false) : null;
            var profile = AuthenticationFor(authentication, remote);
            await RunMutationAsync(directory, profile == null ? ["fetch", "--atomic"] : ["fetch", "--atomic", "--", remote!],
                literal: false, interactive: true, token: token, authentication: profile).ConfigureAwait(false);
        }, token);

    public Task PullAsync(RepositoryLocation repository, IReadOnlyDictionary<string, GitAuthentication>? authentication = null) =>
        InWriteLockAsync(repository, async () =>
        {
            var directory = RequireWorktree(repository);
            var remote = authentication is { Count: > 0 }
                ? await FetchRemoteAsync(directory, CancellationToken.None).ConfigureAwait(false) : null;
            var profile = AuthenticationFor(authentication, remote);
            await RunMutationAsync(directory, profile == null ? ["pull", "--ff-only", "--no-rebase"] :
                ["-c", "fetch.all=false", "pull", "--ff-only", "--no-rebase"], false, true,
                authentication: profile).ConfigureAwait(false);
        });

    public async Task<IReadOnlyList<string>> ListRemotesAsync(RepositoryLocation repository,
        CancellationToken token = default)
    {
        var result = await _git.RunAsync(repository.CommandDirectory, ["remote"], token).ConfigureAwait(false);
        result.EnsureSuccess();
        return Lines(result.Output);
    }

    public async Task<Uri?> GetRemotePageAsync(RepositoryLocation repository, string? branch,
        CancellationToken token = default)
    {
        string? remote = null;
        if (branch != null)
        {
            var tracking = await _git.RunAsync(repository.CommandDirectory,
                ["config", "--get", $"branch.{branch}.remote"], token).ConfigureAwait(false);
            tracking.EnsureSuccess(1);
            remote = tracking.ExitCode == 0 ? tracking.Output.Trim() : null;
        }

        if (string.IsNullOrEmpty(remote) || remote == ".")
        {
            var remotes = await ListRemotesAsync(repository, token).ConfigureAwait(false);
            remote = remotes.Contains("origin") ? "origin" : remotes.FirstOrDefault();
        }
        if (remote == null)
            return null;

        return await GetRemotePageForAsync(repository, remote, token).ConfigureAwait(false);
    }

    public async Task<Uri?> GetRemotePageForAsync(RepositoryLocation repository, string remote, CancellationToken token)
    {
        var result = await _git.RunAsync(repository.CommandDirectory,
            ["remote", "get-url", "--", remote], token).ConfigureAwait(false);
        result.EnsureSuccess();
        var value = result.Output.Trim();
        if (Uri.TryCreate(value, UriKind.Absolute, out var uri) && uri.Scheme is "http" or "https" or "ssh")
        {
            var address = uri.Scheme == "ssh"
                ? new UriBuilder("https", uri.Host)
                : new UriBuilder(uri);
            address.Path = StripGitSuffix(uri.AbsolutePath);
            address.UserName = "";
            address.Password = "";
            address.Query = "";
            address.Fragment = "";
            return address.Uri;
        }

        var at = value.IndexOf('@');
        var colon = at < 0 ? -1 : value.IndexOf(':', at + 1);
        if (colon < 0 || colon == value.Length - 1 ||
            Uri.CheckHostName(value[(at + 1)..colon]) == UriHostNameType.Unknown)
            return null;

        return new UriBuilder("https", value[(at + 1)..colon], -1, StripGitSuffix(value[(colon + 1)..])).Uri;
    }

    private static string StripGitSuffix(string path) =>
        path.TrimEnd('/').EndsWith(".git", StringComparison.OrdinalIgnoreCase) ? path.TrimEnd('/')[..^4] : path;

    public Task PushAsync(RepositoryLocation repository, string branch, string? firstRemote,
        IReadOnlyDictionary<string, GitAuthentication>? authentication = null) =>
        InWriteLockAsync(repository, async () =>
        {
            var directory = RequireWorktree(repository);
            var tracking = await FindUpstreamAsync(directory, branch, CancellationToken.None).ConfigureAwait(false);
            if (tracking != null)
            {
                await RunMutationAsync(directory, ["push", "--", tracking.Remote, $"refs/heads/{branch}:{tracking.RemoteRef}"],
                    false, true, authentication: AuthenticationFor(authentication, tracking.Remote)).ConfigureAwait(false);
                return;
            }

            if (string.IsNullOrWhiteSpace(firstRemote))
                throw new GitException("Choose a remote to publish this branch.", -1);

            await RunMutationAsync(directory,
                ["push", "--set-upstream", "--", firstRemote, $"refs/heads/{branch}:refs/heads/{branch}"],
                false, true, authentication: AuthenticationFor(authentication, firstRemote)).ConfigureAwait(false);
        });

    public Task AddWorktreeAsync(RepositoryLocation repository, string path, string branch, string? startPoint) =>
        startPoint != null
            ? MutateAsync(repository, ["worktree", "add", "-b", branch, "--", Path.GetFullPath(path), startPoint])
            : MutateAsync(repository, ["worktree", "add", "--", Path.GetFullPath(path), branch]);

    public Task MoveWorktreeAsync(RepositoryLocation repository, Worktree worktree, string destination) =>
        RelocateWorktreeAsync(repository, worktree, ["worktree", "move", "--", LinkedPath(worktree), Path.GetFullPath(destination)]);

    public Task LockWorktreeAsync(RepositoryLocation repository, Worktree worktree, string? reason) =>
        string.IsNullOrWhiteSpace(reason)
            ? MutateAsync(repository, ["worktree", "lock", "--", LinkedPath(worktree)])
            : MutateAsync(repository, ["worktree", "lock", "--reason", reason, "--", LinkedPath(worktree)]);

    public Task UnlockWorktreeAsync(RepositoryLocation repository, Worktree worktree) =>
        MutateAsync(repository, ["worktree", "unlock", "--", LinkedPath(worktree)]);

    public Task RemoveWorktreeAsync(RepositoryLocation repository, Worktree worktree) =>
        RelocateWorktreeAsync(repository, worktree, ["worktree", "remove", "--", LinkedPath(worktree)], removes: true);

    private Task RelocateWorktreeAsync(RepositoryLocation repository, Worktree worktree, IReadOnlyList<string> args,
        bool removes = false) =>
        InWriteLockAsync(repository, async () =>
        {
            var directory = repository.CommandDirectory;
            if (string.Equals(directory, worktree.Path,
                    OperatingSystem.IsWindows() ? StringComparison.OrdinalIgnoreCase : StringComparison.Ordinal))
            {
                var candidates = await ListWorktreesAsync(repository).ConfigureAwait(false);
                directory = candidates.FirstOrDefault(candidate => candidate.Path != worktree.Path &&
                                !candidate.IsPrunable && Directory.Exists(candidate.Path))?.Path
                            ?? throw new GitException("Open another checkout before moving or removing this worktree.", -1);
            }
            // Where Git keeps this worktree's entry (<common>/worktrees/<id>), read while the worktree still exists.
            var entry = removes ? WorktreeEntryDirectory(repository, worktree) : null;
            // On Windows a running file monitor daemon may keep the worktree's folder busy.
            await StopFileMonitorAsync(worktree.Path).ConfigureAwait(false);
            try
            {
                await RunMutationAsync(directory, args, false, false).ConfigureAwait(false);
            }
            catch (GitException) when (entry != null && !Directory.Exists(worktree.Path))
            {
                // Git deletes the working folder first and the worktree's entry under .git/worktrees second. On
                // Windows the second step fails ("failed to delete …: Permission denied") while a read that was
                // running when the write began still has a file of that entry open. The folder is gone, so the
                // removal cannot be undone: it is finished here instead of leaving a half-removed worktree.
                if (!await FinishWorktreeRemovalAsync(repository, directory, worktree, entry).ConfigureAwait(false))
                    throw;
            }
        });

    /// <summary>
    /// The folder of a linked worktree's entry in the repository, from the worktree's <c>.git</c> file
    /// ("gitdir: …/worktrees/&lt;id&gt;"). Null unless it is a direct child of the repository's <c>worktrees</c> folder.
    /// </summary>
    private static string? WorktreeEntryDirectory(RepositoryLocation repository, Worktree worktree)
    {
        try
        {
            var pointer = File.ReadAllText(Path.Combine(worktree.Path, ".git")).Trim();
            if (!pointer.StartsWith("gitdir:", StringComparison.Ordinal))
                return null;
            var entry = Path.TrimEndingDirectorySeparator(Path.GetFullPath(pointer[7..].Trim(), worktree.Path));
            var parent = Path.TrimEndingDirectorySeparator(Path.GetFullPath(Path.Combine(repository.CommonDirectory, "worktrees")));
            return string.Equals(Path.GetDirectoryName(entry), parent, PathComparison) ? entry : null;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException or NotSupportedException)
        {
            return null;
        }
    }

    private static StringComparison PathComparison =>
        OperatingSystem.IsWindows() ? StringComparison.OrdinalIgnoreCase : StringComparison.Ordinal;

    /// <summary>
    /// Finishes a removal whose working folder is already deleted, as Git's own second step would: deletes this
    /// worktree's entry folder (and the <c>worktrees</c> folder when it is left empty), again after a short wait while
    /// a reader still holds a file in it (about two seconds at most). Only this worktree's entry is touched: no
    /// repository-wide prune, which would also drop worktrees whose folder is merely unavailable. True when the entry
    /// is gone, or when it could not be deleted yet but Git no longer lists the worktree (Git prunes the rest later).
    /// </summary>
    private async Task<bool> FinishWorktreeRemovalAsync(RepositoryLocation repository, string directory, Worktree worktree,
        string entry)
    {
        for (var attempt = 0; attempt < 10; attempt++)
        {
            if (attempt > 0)
                await Task.Delay(200).ConfigureAwait(false);
            ReleaseReaders(repository);
            try
            {
                if (Directory.Exists(entry))
                    Directory.Delete(entry, recursive: true);
                var parent = Path.GetDirectoryName(entry)!;
                if (Directory.Exists(parent) && !Directory.EnumerateFileSystemEntries(parent).Any())
                    Directory.Delete(parent);
                return true;
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
            {
                // Still held: wait and try again.
            }
        }
        var listed = await _git.RunAsync(directory, ["worktree", "list", "--porcelain", "-z"], CancellationToken.None).ConfigureAwait(false);
        return listed.ExitCode == 0 && !listed.Output.Split((char)0).Any(item => item.StartsWith("worktree ", StringComparison.Ordinal) &&
            string.Equals(Path.GetFullPath(item[9..]), Path.GetFullPath(worktree.Path), PathComparison));
    }

    public PagedStream<Commit> OpenHistory(RepositoryLocation repository, string tip, int pageSize = HistoryPageSize,
        string? search = null) => new(token => StreamHistoryAsync(repository, tip, search, token), pageSize);

    public async Task<Commit?> ReadPendingTipAsync(RepositoryLocation repository, string tip, bool localOnly, CancellationToken token)
    {
        EnsureObjectId(tip);
        string[] exclude = localOnly ? ["--not", "--remotes"] : [];
        var result = await _git.RunAsync(repository.CommandDirectory, ["log", "--max-count=1", "-z", "--no-notes",
            "--format=%H%x00%P%x00%an%x00%aI%x00%s", "--encoding=UTF-8", tip, .. exclude, "--"], token).ConfigureAwait(false);
        result.EnsureSuccess();
        var fields = result.Output.Split('\0');
        return fields.Length >= 5 ? new Commit(fields[0], fields[1].Split(' ', StringSplitOptions.RemoveEmptyEntries),
            fields[2], fields[3], fields[4]) : null;
    }

    public async Task<long> CountCommitsAsync(RepositoryLocation repository, string tip,
        CancellationToken token = default)
    {
        EnsureObjectId(tip);
        var result = await _git.RunAsync(repository.CommandDirectory,
            ["rev-list", "--count", tip, "--"], token).ConfigureAwait(false);
        result.EnsureSuccess();
        return long.Parse(result.Output.AsSpan().Trim(), CultureInfo.InvariantCulture);
    }

    private async IAsyncEnumerable<Commit> StreamHistoryAsync(RepositoryLocation repository, string tip, string? search,
        [EnumeratorCancellation] CancellationToken token)
    {
        EnsureObjectId(tip);
        var recent = string.IsNullOrWhiteSpace(search) && tip.Length == 40
            ? await Task.Run(() => TryReadRecentHistory(repository, tip, token), token).ConfigureAwait(false)
            : null;
        if (recent is not null)
        {
            foreach (var commit in recent.Commits)
            {
                token.ThrowIfCancellationRequested();
                yield return commit;
            }
            if (recent.Complete)
                yield break;
        }

        // A commit ID (exact or a unique prefix) is answered in-process before any process start or walk.
        if (search is { } text && LooksLikeCommitId(text.Trim()) &&
            await Task.Run(() => TryReadCommitById(repository, text.Trim(), token), token).ConfigureAwait(false) is { } byId)
        {
            yield return byId;
            yield break;
        }

        var directory = repository.CommandDirectory;
        var fields = new string[5];
        var index = 0;
        var criteria = await HistoryArgumentsAsync(directory, tip, search, token).ConfigureAwait(false);
        var skip = recent == null ? Array.Empty<string>() : new[] { $"--skip={recent.Commits.Count}" };
        IReadOnlyList<string> args = ["log", "-z", "--no-notes", "--format=%H%x00%P%x00%an%x00%aI%x00%s",
            "--encoding=UTF-8", .. skip, .. criteria, "--"];
        await foreach (var field in _git.StreamAsync(directory, args, '\0', 8192, token: token,
                           flushRecords: !string.IsNullOrWhiteSpace(search)).ConfigureAwait(false))
        {
            fields[index++] = field;
            if (index != fields.Length)
                continue;

            index = 0;
            yield return new Commit(fields[0], fields[1].Split(' ', StringSplitOptions.RemoveEmptyEntries),
                fields[2], fields[3], fields[4]);
        }
    }

    private static void EnsureObjectId(string value)
    {
        if (value.Length is not (40 or 64) || !value.All(Uri.IsHexDigit))
            throw new ArgumentException("A full Git object ID is required.", nameof(value));
    }

    private async Task RunMutationAsync(string directory, IReadOnlyList<string> args, bool literal, bool interactive,
        string? standardInput = null, CancellationToken token = default, GitAuthentication? authentication = null)
    {
        var result = authentication == null ? await _git.RunAsync(directory, args, token,
            readOnly: false, literalPaths: literal, interactive: interactive, standardInput: standardInput).ConfigureAwait(false) :
            await RunTransportAsync(directory, args, token, authentication, false, literal, standardInput).ConfigureAwait(false);
        result.EnsureSuccess();
    }

    private Task MutateAsync(RepositoryLocation repository, IReadOnlyList<string> args, bool workingTree = false,
        bool literal = false, bool interactive = false, string? standardInput = null) => InWriteLockAsync(repository, () =>
        RunMutationAsync(workingTree ? RequireWorktree(repository) : repository.CommandDirectory, args, literal, interactive, standardInput));

    private async Task<T> InWriteLockAsync<T>(RepositoryLocation repository, Func<Task<T>> action, CancellationToken token = default,
        IProgress<GitProgress>? progress = null)
    {
        T result = default!;
        await InWriteLockAsync(repository, async () => { result = await action().ConfigureAwait(false); }, token, progress).ConfigureAwait(false);
        return result;
    }

    private async Task InWriteLockAsync(RepositoryLocation repository, Func<Task> action, CancellationToken token = default,
        IProgress<GitProgress>? progress = null, string? holder = null)
    {
        var key = repository.CommonDirectory;
        var gate = _writes.GetOrAdd(key, static _ => new SemaphoreSlim(1, 1));
        if (progress != null && gate.CurrentCount == 0)
            progress.Report(new GitProgress(GitProgress.Waiting, null, null, null, CanCancel: true));
        _writeWaiters.AddOrUpdate(key, 1, static (_, count) => count + 1);
        try { await gate.WaitAsync(token).ConfigureAwait(false); }
        finally { _writeWaiters.AddOrUpdate(key, 0, static (_, count) => count - 1); }
        if (holder != null)
            _writeHolders[key] = holder;
        // Long-lived readers keep pack files and Git directories open; Windows cannot delete or move open
        // files, so a write (and the automatic maintenance it may start) never runs alongside them.
        ReleaseReaders(repository);
        try { await action().ConfigureAwait(false); }
        finally
        {
            if (holder != null)
                _writeHolders.TryRemove(key, out _);
            gate.Release();
        }
    }

    private readonly ConcurrentDictionary<string, int> _writeWaiters =
        new(OperatingSystem.IsWindows() ? StringComparer.OrdinalIgnoreCase : StringComparer.Ordinal);
    private readonly ConcurrentDictionary<string, string> _writeHolders =
        new(OperatingSystem.IsWindows() ? StringComparer.OrdinalIgnoreCase : StringComparer.Ordinal);

    /// <summary>
    /// How many writes to <paramref name="repository"/> (a commit, a stage…) wait for its write lock while a write started
    /// as <paramref name="holder"/> (for example <see cref="SpeedUpWrite"/>) holds it; 0 when that write does not hold it.
    /// </summary>
    public int WritesWaitingBehind(RepositoryLocation repository, string holder) =>
        _writeHolders.TryGetValue(repository.CommonDirectory, out var current) && current == holder
            ? Math.Max(0, _writeWaiters.GetValueOrDefault(repository.CommonDirectory))
            : 0;

    private static RepositoryStatus ParseStatus(string text, string? operation)
    {
        var changes = new List<Change>();
        var entries = text.Split('\0');
        string? head = null, branch = null, upstream = null;
        int ahead = 0, behind = 0;

        for (var index = 0; index < entries.Length; index++)
        {
            var entry = entries[index];
            if (entry.StartsWith("# branch.oid ", StringComparison.Ordinal))
                head = entry[13..] == "(initial)" ? null : entry[13..];
            else if (entry.StartsWith("# branch.head ", StringComparison.Ordinal))
                branch = entry[14..] == "(detached)" ? null : entry[14..];
            else if (entry.StartsWith("# branch.upstream ", StringComparison.Ordinal))
                upstream = entry[18..];
            else if (entry.StartsWith("# branch.ab ", StringComparison.Ordinal))
            {
                var values = entry[12..].Split(' ');
                if (values.Length == 2)
                {
                    int.TryParse(values[0], NumberStyles.Integer, CultureInfo.InvariantCulture, out ahead);
                    int.TryParse(values[1], NumberStyles.Integer, CultureInfo.InvariantCulture, out behind);
                    behind = Math.Abs(behind);
                }
            }
            else if (entry.StartsWith("? ", StringComparison.Ordinal))
                changes.Add(new Change(entry[2..], null, '?', '?', true, false));
            else if (entry.Length > 0 && entry[0] is '1' or '2' or 'u')
            {
                var count = entry[0] switch { '1' => 9, '2' => 10, _ => 11 };
                var fields = entry.Split(' ', count);
                if (fields.Length != count || fields[1].Length != 2)
                    throw new GitException("Git returned an unsupported status record.", -1);

                string? oldPath = entry[0] == '2' && index + 1 < entries.Length ? entries[++index] : null;
                // <sub>: "N..." for a file; "S<c><m><u>" for a submodule (commit moved, modified, untracked content).
                var submodule = fields[2] is ['S', var moved, var modified, var untracked] ? (Moved: moved, Modified: modified, Untracked: untracked) : default;
                var isSubmodule = fields[2].StartsWith('S');
                // "1 XY sub mH mI mW hH hI path": the commits HEAD and the index record (all zeros when absent).
                string? headObject = null, indexObject = null;
                if (isSubmodule && entry[0] == '1')
                {
                    headObject = ObjectOrNull(fields[6]);
                    indexObject = ObjectOrNull(fields[7]);
                }
                changes.Add(new Change(fields[^1], oldPath, fields[1][0], fields[1][1], false, entry[0] == 'u',
                    isSubmodule, submodule.Modified == 'M' || submodule.Untracked == 'U', submodule.Moved == 'C', headObject, indexObject));
            }
        }

        return new RepositoryStatus(head, branch, upstream, ahead, behind, changes, operation);
    }

    /// <summary>An object ID from a status record, or null for Git's all-zeros "none".</summary>
    private static string? ObjectOrNull(string id) => id.Length is 40 or 64 && id.Any(c => c != '0') ? id : null;

    private static string? Operation(string gitDirectory)
    {
        if (Directory.Exists(Path.Combine(gitDirectory, "rebase-merge")) ||
            Directory.Exists(Path.Combine(gitDirectory, "rebase-apply")))
            return "Rebase or patch application in progress";
        if (File.Exists(Path.Combine(gitDirectory, "MERGE_HEAD")))
            return "Merge in progress";
        if (File.Exists(Path.Combine(gitDirectory, "CHERRY_PICK_HEAD")))
            return CherryPickInProgress;
        if (File.Exists(Path.Combine(gitDirectory, "REVERT_HEAD")))
            return "Revert in progress";
        // A sequence that stopped without CHERRY_PICK_HEAD (Git could not start the next commit, or the resolution was
        // committed by hand) is still in progress: Git's own status says so and refuses a new cherry-pick.
        return SequencerCommand(gitDirectory) switch
        {
            "pick" => CherryPickInProgress,
            "revert" => "Revert in progress",
            _ => null
        };
    }

    private static string LinkedPath(Worktree worktree) =>
        !worktree.IsMain && !worktree.IsBare ? worktree.Path : throw new GitException("Choose a linked worktree.", -1);

    private static string RequireWorktree(RepositoryLocation repository) =>
        repository.WorktreePath ?? throw new GitException("Select a working checkout.", -1);

    private static string? ShortBranch(string? branch) =>
        branch?.StartsWith("refs/heads/", StringComparison.Ordinal) == true ? branch["refs/heads/".Length..] : branch;

    private static string[] Lines(string output) =>
        output.Split(["\r\n", "\n"], StringSplitOptions.RemoveEmptyEntries);
}
