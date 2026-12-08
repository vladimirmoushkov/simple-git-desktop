using System.Globalization;

namespace SimpleGit.Core;

/// <summary>
/// How <see cref="GitRepository.CherryPickAsync"/> applies commits: <c>-x</c> (<see cref="RecordOrigin"/>, on by default),
/// <c>-m &lt;parent&gt;</c> for merge commits (<see cref="Mainline"/>) and <c>--no-commit</c> (<see cref="NoCommit"/>).
/// </summary>
public sealed record CherryPickOptions(bool RecordOrigin = true, bool NoCommit = false, int? Mainline = null)
{
    public static CherryPickOptions Default { get; } = new();

    /// <summary>The options as Git's arguments, in the order the app shows them: <c>-x -m 1 --no-commit</c>.</summary>
    public IReadOnlyList<string> Arguments =>
    [
        .. RecordOrigin ? new[] { "-x" } : [],
        .. Mainline is { } parent ? new[] { "-m", parent.ToString(CultureInfo.InvariantCulture) } : [],
        .. NoCommit ? new[] { "--no-commit" } : []
    ];
}

/// <summary>One line of <c>sequencer/todo</c>: the commit as Git wrote it (usually abbreviated) and its subject.</summary>
public sealed record SequencerStep(string Id, string Subject);

/// <summary>Why a cherry-pick stopped before it finished.</summary>
public enum CherryPickStop
{
    /// <summary>Stopped on a commit whose changes conflict (<see cref="CherryPickResult.ConflictedPaths"/>).</summary>
    Conflicts,
    /// <summary>Stopped on a commit that became empty: its change is already on the branch. Git suggests <c>--skip</c>.</summary>
    Empty,
    /// <summary>Stopped for another reason (Git could not start the next commit, a hook refused the commit).</summary>
    Other
}

/// <summary>
/// A cherry-pick in progress, read from Git's state files (<c>CHERRY_PICK_HEAD</c>, <c>sequencer/todo</c>,
/// <c>sequencer/head</c>, <c>sequencer/opts</c>, <c>MERGE_MSG</c>) and, for the commits, from Git.
/// </summary>
/// <param name="PickHead">The commit Git stopped on (<c>CHERRY_PICK_HEAD</c>); null when a sequence stopped without one
/// (Git could not start the next commit, or the resolution was committed by hand).</param>
/// <param name="Current">The commit being picked: <c>CHERRY_PICK_HEAD</c>'s, else the first line of the todo list.</param>
/// <param name="Remaining">The commits after <paramref name="Current"/> still to pick (todo order).</param>
/// <param name="Applied">The commits made since the sequence started (<c>sequencer/head..HEAD</c>), oldest first.</param>
/// <param name="OriginalHead">Where the branch was before the sequence (<c>sequencer/head</c>): <c>--abort</c> returns there.
/// Null for a single commit, which Git picks without a sequencer.</param>
/// <param name="RecordOrigin">The message will end with "(cherry picked from commit …)" (<c>-x</c>).</param>
public sealed record CherryPickState(string? PickHead, Commit? Current, IReadOnlyList<SequencerStep> Remaining,
    IReadOnlyList<Commit> Applied, string? OriginalHead, bool RecordOrigin, int? Mainline, bool NoCommit)
{
    /// <summary>A sequence of several commits (Git keeps <c>.git/sequencer</c>).</summary>
    public bool IsSequence => OriginalHead != null;

    /// <summary>The position of <see cref="Current"/>, counting the commits applied so far (skipped ones are not counted).</summary>
    public int Position => Applied.Count + 1;

    public int Total => Applied.Count + 1 + Remaining.Count;
}

/// <summary>
/// The outcome of a cherry-pick write. <see cref="Completed"/>: every commit was applied and nothing is in progress.
/// Otherwise Git stopped and left <see cref="State"/>; <see cref="Message"/> is what Git said.
/// </summary>
public sealed record CherryPickResult(CherryPickState? State, CherryPickStop? Stop, IReadOnlyList<string> ConflictedPaths, string Message)
{
    public bool Completed => State == null;

    /// <summary>The commits a completed run made, oldest first (for a continue or skip, since the sequence began).</summary>
    public IReadOnlyList<string> Created { get; init; } = [];

    public static CherryPickResult Done(string message, IReadOnlyList<string> created) => new(null, null, [], message) { Created = created };
}

/// <summary>A local or remote-tracking branch and the commit it points at (the History-of selector).</summary>
public sealed record BranchTip(string Name, string Reference, string Tip, bool IsRemote, string? WorktreePath);

/// <summary>Commits of a tip that HEAD lacks (<see cref="GitRepository.ListMissingCommitsAsync"/>).</summary>
/// <param name="Complete">False when the list stopped at its limit: commits not in <paramref name="Missing"/> are then unknown.</param>
public sealed record MissingCommits(string Head, string Tip, IReadOnlySet<string> Missing, bool Complete);

/// <summary>
/// Cherry-pick: start (oldest first, with <c>-x</c> unless the caller turns it off), continue, skip and abort through
/// Git, and the state Git leaves when it stops. Every write is <c>git cherry-pick</c> itself, so the repository ends
/// exactly as the same command line would leave it, with one exception: a start Git refuses before it applies anything
/// (local changes in the way, a merge commit without a parent) leaves no sequencer state behind (<c>--quit</c>), so the
/// checkout is as it was. Older Git (2.39) prints the same messages; the outcome is decided from the state files, not
/// from the text.
/// </summary>
public sealed partial class GitRepository
{
    /// <summary>The <see cref="RepositoryStatus.Operation"/> text of a cherry-pick (a stop on a commit or a paused sequence).</summary>
    public const string CherryPickInProgress = "Cherry-pick in progress";

    /// <summary>The most commits <see cref="ListMissingCommitsAsync"/> collects before it reports an incomplete answer.</summary>
    public const int MissingCommitsLimit = 50_000;

    /// <summary>
    /// <c>git cherry-pick [-x] [-m n] [--no-commit] &lt;commits…&gt;</c> in the order given (oldest first). Runs to completion
    /// once started; <paramref name="token"/> applies only while waiting for another write to the repository.
    /// </summary>
    public Task<CherryPickResult> CherryPickAsync(RepositoryLocation repository, IReadOnlyList<string> commits, CherryPickOptions options,
        IProgress<GitProgress>? progress = null, CancellationToken token = default)
    {
        ArgumentNullException.ThrowIfNull(commits);
        ArgumentNullException.ThrowIfNull(options);
        if (commits.Count == 0)
            throw new ArgumentException("Choose at least one commit to cherry-pick.", nameof(commits));
        foreach (var commit in commits)
            EnsureObjectId(commit);
        if (options.Mainline is < 1)
            throw new ArgumentException("A merge commit's parent is numbered from 1.", nameof(options));
        return InWriteLockAsync(repository, async () =>
        {
            var directory = RequireWorktree(repository);
            if (Operation(repository.GitDirectory) is { } operation)
                throw new GitException($"{operation}. Finish it first.", -1);
            var head = await ResolveTipAsync(repository, CancellationToken.None).ConfigureAwait(false);
            var result = await RunLocalAsync(directory, ["cherry-pick", .. options.Arguments, .. commits], progress).ConfigureAwait(false);
            if (result.ExitCode == 0)
                return CherryPickResult.Done(Combined(result), await CreatedSinceAsync(directory, head).ConfigureAwait(false));
            var state = await ReadCherryPickStateAsync(repository, CancellationToken.None).ConfigureAwait(false);
            if (state is { PickHead: null, Applied.Count: 0 } && state.OriginalHead == head &&
                await ResolveTipAsync(repository, CancellationToken.None).ConfigureAwait(false) == head)
            {
                // Refused before the first commit (local changes or an untracked file in the way, a merge without a
                // parent): Git leaves an empty sequence behind; --quit removes only that, so the checkout is as it was.
                await _git.RunAsync(directory, ["cherry-pick", "--quit"], CancellationToken.None, readOnly: false).ConfigureAwait(false);
                state = null;
            }
            if (state == null)
                result.EnsureSuccess();
            return await StoppedAsync(repository, state!, result).ConfigureAwait(false);
        }, token, progress);
    }

    /// <summary>
    /// <c>git cherry-pick --continue</c>: commits the resolved commit (with its original message, without opening an
    /// editor) and picks the rest. Stops again on the next conflict.
    /// </summary>
    public Task<CherryPickResult> ContinueCherryPickAsync(RepositoryLocation repository, IProgress<GitProgress>? progress = null,
        CancellationToken token = default) => SequencerStepAsync(repository, "--continue", progress, token);

    /// <summary><c>git cherry-pick --skip</c> (Git 2.23+): drops the commit Git stopped on and picks the rest.</summary>
    public Task<CherryPickResult> SkipCherryPickAsync(RepositoryLocation repository, IProgress<GitProgress>? progress = null,
        CancellationToken token = default) => SequencerStepAsync(repository, "--skip", progress, token);

    /// <summary><c>git cherry-pick --abort</c>: returns the branch, the index and the working tree to where they were.</summary>
    public Task AbortCherryPickAsync(RepositoryLocation repository, IProgress<GitProgress>? progress = null, CancellationToken token = default) =>
        InWriteLockAsync(repository, async () =>
        {
            var directory = RequireWorktree(repository);
            var result = await RunLocalAsync(directory, ["cherry-pick", "--abort"], progress).ConfigureAwait(false);
            result.EnsureSuccess();
        }, token, progress);

    private Task<CherryPickResult> SequencerStepAsync(RepositoryLocation repository, string step, IProgress<GitProgress>? progress,
        CancellationToken token) =>
        InWriteLockAsync(repository, async () =>
        {
            var directory = RequireWorktree(repository);
            if (ReadSequencerFiles(repository.GitDirectory) is not { } before)
                throw new GitException("No cherry-pick is in progress.", -1);
            var head = await ResolveTipAsync(repository, CancellationToken.None).ConfigureAwait(false);
            var result = await RunLocalAsync(directory, ["cherry-pick", step], progress).ConfigureAwait(false);
            var state = await ReadCherryPickStateAsync(repository, CancellationToken.None).ConfigureAwait(false);
            if (result.ExitCode == 0 && state == null)
                return CherryPickResult.Done(Combined(result), await CreatedSinceAsync(directory, before.Head ?? head).ConfigureAwait(false));
            // Nothing moved (conflicts left, nothing to commit): Git's refusal is the answer, the stop stays as it was.
            if (state == null || result.ExitCode != 0 && state.PickHead == before.PickHead &&
                await ResolveTipAsync(repository, CancellationToken.None).ConfigureAwait(false) == head)
                result.EnsureSuccess();
            return await StoppedAsync(repository, state!, result).ConfigureAwait(false);
        }, token, progress);

    private async Task<CherryPickResult> StoppedAsync(RepositoryLocation repository, CherryPickState state, GitResult result)
    {
        var directory = RequireWorktree(repository);
        if (state.PickHead == null)
            return new CherryPickResult(state, CherryPickStop.Other, [], Combined(result));
        var unmerged = await _git.RunAsync(directory, ["ls-files", "--unmerged", "-z"], CancellationToken.None).ConfigureAwait(false);
        unmerged.EnsureSuccess();
        // "<mode> <object> <stage>\t<path>" per stage: each conflicted path once.
        var paths = unmerged.Output.Split('\0', StringSplitOptions.RemoveEmptyEntries)
            .Select(entry => entry[(entry.IndexOf('\t') + 1)..]).Distinct(StringComparer.Ordinal).ToArray();
        if (paths.Length > 0)
            return new CherryPickResult(state, CherryPickStop.Conflicts, paths, Combined(result));
        var staged = await _git.RunAsync(directory, ["diff-index", "--cached", "--quiet", "HEAD", "--"], CancellationToken.None)
            .ConfigureAwait(false);
        staged.EnsureSuccess(1);
        return new CherryPickResult(state, staged.ExitCode == 0 ? CherryPickStop.Empty : CherryPickStop.Other, [], Combined(result));
    }

    /// <summary>A local write that runs to completion (Git's progress on standard error goes to <paramref name="progress"/>).</summary>
    private async Task<GitResult> RunLocalAsync(string directory, IReadOnlyList<string> args, IProgress<GitProgress>? progress)
    {
        // --continue commits through "git commit": never wait for an editor (Git also skips it when stdin is not a terminal).
        var environment = new Dictionary<string, string>(StringComparer.Ordinal) { ["GIT_EDITOR"] = "true" };
        var result = await _git.RunTrackedAsync(directory, args, new ProgressTracker(TrackedOperation.Local, progress),
            CancellationToken.None, interactive: false, environment).ConfigureAwait(false);
        return result ?? throw new OperationCanceledException();
    }

    /// <summary>The commits HEAD has that <paramref name="since"/> has not, oldest first (all of HEAD's when null).</summary>
    private async Task<IReadOnlyList<string>> CreatedSinceAsync(string directory, string? since)
    {
        var result = await _git.RunAsync(directory, ["rev-list", "--reverse", since == null ? "HEAD" : $"{since}..HEAD", "--"],
            CancellationToken.None).ConfigureAwait(false);
        return result.ExitCode == 0 ? Lines(result.Output) : [];
    }

    private static string Combined(GitResult result) =>
        GitProcess.SafeError(string.Join("\n", new[] { result.Error.Trim(), result.Output.Trim() }.Where(text => text.Length > 0)));

    /// <summary>
    /// The cherry-pick in progress in this checkout, or null. Reads the state files on a worker and the commits with at most
    /// two Git processes. A revert sequence is not a cherry-pick.
    /// </summary>
    public async Task<CherryPickState?> ReadCherryPickStateAsync(RepositoryLocation repository, CancellationToken token = default)
    {
        if (repository.WorktreePath == null)
            return null;
        var files = await Task.Run(() => ReadSequencerFiles(repository.GitDirectory), token).ConfigureAwait(false);
        if (files == null)
            return null;
        var directory = repository.CommandDirectory;
        var currentId = files.PickHead ?? files.Todo.FirstOrDefault()?.Id;
        Commit? current = null;
        if (currentId != null)
        {
            var read = await _git.RunAsync(directory, ["log", "--no-walk", "-z", "--no-notes", "--format=%H%x00%P%x00%an%x00%aI%x00%s",
                "--encoding=UTF-8", currentId, "--"], token).ConfigureAwait(false);
            if (read.ExitCode == 0)
                current = ParseCommits(read.Output).FirstOrDefault();
        }
        var remaining = files.Todo.Count > 0 && current != null && current.Id.StartsWith(files.Todo[0].Id, StringComparison.OrdinalIgnoreCase)
            ? files.Todo.Skip(1).ToArray()
            : files.PickHead == null ? files.Todo.Skip(1).ToArray() : files.Todo.ToArray();
        IReadOnlyList<Commit> applied = [];
        if (files.Head is { } original && IsObjectId(original))
        {
            var log = await _git.RunAsync(directory, ["log", "--reverse", "-z", "--no-notes", "--format=%H%x00%P%x00%an%x00%aI%x00%s",
                "--encoding=UTF-8", $"{original}..HEAD", "--"], token).ConfigureAwait(false);
            if (log.ExitCode == 0)
                applied = ParseCommits(log.Output);
        }
        var record = files.Options.TryGetValue("record-origin", out var origin) ? IsTrue(origin)
            : files.Message?.Contains("(cherry picked from commit ", StringComparison.Ordinal) == true;
        int? mainline = files.Options.TryGetValue("mainline", out var parent) &&
                        int.TryParse(parent, NumberStyles.Integer, CultureInfo.InvariantCulture, out var number) ? number : null;
        var noCommit = files.Options.TryGetValue("no-commit", out var value) && IsTrue(value);
        return new CherryPickState(files.PickHead, current, remaining, applied, files.Head, record, mainline, noCommit);

        static bool IsTrue(string text) => text.Trim().ToLowerInvariant() is "true" or "yes" or "on" or "1";
    }

    private static IReadOnlyList<Commit> ParseCommits(string output)
    {
        var fields = output.Split('\0');
        var commits = new List<Commit>();
        for (var index = 0; index + 4 < fields.Length; index += 5)
        {
            var id = fields[index].TrimStart('\n');
            if (id.Length == 0)
                break;
            commits.Add(new Commit(id, fields[index + 1].Split(' ', StringSplitOptions.RemoveEmptyEntries), fields[index + 2],
                fields[index + 3], fields[index + 4]));
        }
        return commits;
    }

    private static bool IsObjectId(string value) => value.Length is 40 or 64 && value.All(Uri.IsHexDigit);

    /// <summary>The state files of a cherry-pick, as Git left them.</summary>
    internal sealed record SequencerFiles(string? PickHead, IReadOnlyList<SequencerStep> Todo, string? Head,
        IReadOnlyDictionary<string, string> Options, string? Message);

    /// <summary>
    /// Reads <c>CHERRY_PICK_HEAD</c> and the sequencer folder of <paramref name="gitDirectory"/> (per worktree). Null when
    /// no cherry-pick is in progress: neither file exists, or the sequence is a revert.
    /// </summary>
    internal static SequencerFiles? ReadSequencerFiles(string gitDirectory)
    {
        var pickHead = FirstLine(Path.Combine(gitDirectory, "CHERRY_PICK_HEAD"));
        var sequencer = Path.Combine(gitDirectory, "sequencer");
        var todoText = ReadText(Path.Combine(sequencer, "todo"));
        var todo = new List<SequencerStep>();
        var reverting = false;
        foreach (var line in (todoText ?? "").Split('\n'))
        {
            var text = line.Trim();
            if (text.Length == 0 || text[0] == '#')
                continue;
            var parts = text.Split(' ', 3, StringSplitOptions.RemoveEmptyEntries);
            if (parts[0] is "revert" or "r")
                reverting = true;
            if (parts.Length >= 2)
                todo.Add(new SequencerStep(parts[1], parts.Length > 2 ? parts[2] : ""));
        }
        // The sequencer also runs reverts: a revert sequence is not a cherry-pick.
        if (reverting)
            todo.Clear();
        if (pickHead == null && todo.Count == 0)
            return null;
        var options = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        foreach (var line in (ReadText(Path.Combine(sequencer, "opts")) ?? "").Split('\n'))
        {
            var separator = line.IndexOf('=');
            if (separator > 0 && !line.TrimStart().StartsWith('['))
                options[line[..separator].Trim()] = line[(separator + 1)..].Trim();
        }
        var head = todoText == null ? null : FirstLine(Path.Combine(sequencer, "head"));
        return new SequencerFiles(pickHead is { } id && IsObjectId(id) ? id : pickHead, todo, head, options,
            ReadText(Path.Combine(gitDirectory, "MERGE_MSG")));

        static string? ReadText(string path)
        {
            try { return File.Exists(path) ? File.ReadAllText(path).ReplaceLineEndings("\n") : null; }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { return null; }
        }

        static string? FirstLine(string path) => ReadText(path)?.Split('\n')[0].Trim() is { Length: > 0 } line ? line : null;
    }

    /// <summary>
    /// The first command of <c>sequencer/todo</c> ("pick" or "revert"): a sequence that stopped without
    /// <c>CHERRY_PICK_HEAD</c> or <c>REVERT_HEAD</c> is still in progress (Git's own status says so).
    /// </summary>
    private static string? SequencerCommand(string gitDirectory)
    {
        var path = Path.Combine(gitDirectory, "sequencer", "todo");
        try
        {
            if (!File.Exists(path))
                return null;
            foreach (var line in File.ReadLines(path))
            {
                var text = line.Trim();
                if (text.Length == 0 || text[0] == '#')
                    continue;
                var command = text.Split(' ', 2)[0];
                return command is "revert" or "r" ? "revert" : "pick";
            }
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { }
        return null;
    }

    /// <summary>
    /// The commits of <paramref name="tip"/> that <paramref name="head"/> lacks:
    /// <c>git rev-list --cherry-mark --right-only head...tip</c>, keeping the "+" lines. A commit whose change HEAD already
    /// has (the same patch ID, for example an earlier cherry-pick) counts as present, as do the commits both reach. Without a
    /// HEAD every commit of the tip is missing. Stops after <see cref="MissingCommitsLimit"/> commits.
    /// </summary>
    public async Task<MissingCommits> ListMissingCommitsAsync(RepositoryLocation repository, string? head, string tip,
        CancellationToken token = default)
    {
        EnsureObjectId(tip);
        if (head != null)
            EnsureObjectId(head);
        IReadOnlyList<string> args = head == null
            ? ["rev-list", tip, "--"]
            : ["rev-list", "--cherry-mark", "--right-only", $"{head}...{tip}", "--"];
        var missing = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var complete = true;
        await foreach (var line in _git.StreamAsync(repository.CommandDirectory, args, '\n', 256, token: token).ConfigureAwait(false))
        {
            var text = line.Trim();
            if (text.Length == 0)
                continue;
            if (head == null)
                missing.Add(text);
            else if (text[0] == '+')
                missing.Add(text[1..]);
            if (missing.Count >= MissingCommitsLimit)
            {
                complete = false;
                break;
            }
        }
        return new MissingCommits(head ?? "", tip, missing, complete);
    }

    /// <summary>Local and remote-tracking branches with their tips (<c>git for-each-ref</c>), locals first, each sorted by name.</summary>
    public async Task<IReadOnlyList<BranchTip>> ListBranchTipsAsync(RepositoryLocation repository, CancellationToken token = default)
    {
        var result = await _git.RunAsync(repository.CommandDirectory,
            ["for-each-ref", "--sort=refname", "--format=%(refname)%00%(objectname)%00%(worktreepath)%00%(symref)",
                "refs/heads/", "refs/remotes/"], token).ConfigureAwait(false);
        result.EnsureSuccess();
        var branches = new List<BranchTip>();
        foreach (var line in Lines(result.Output))
        {
            var fields = line.Split('\0');
            if (fields.Length < 4 || fields[3].Length > 0 || !IsObjectId(fields[1]))
                continue; // origin/HEAD and other symbolic references
            var reference = fields[0];
            var remote = reference.StartsWith("refs/remotes/", StringComparison.Ordinal);
            var name = remote ? reference["refs/remotes/".Length..] : reference.StartsWith("refs/heads/", StringComparison.Ordinal)
                ? reference["refs/heads/".Length..] : null;
            if (name == null)
                continue;
            branches.Add(new BranchTip(name, reference, fields[1], remote, fields[2].Length > 0 ? Path.GetFullPath(fields[2]) : null));
        }
        return branches.OrderBy(branch => branch.IsRemote).ToArray();
    }
}
