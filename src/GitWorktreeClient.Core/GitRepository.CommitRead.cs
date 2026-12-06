using LibGit2Sharp;
using CultureInfo = System.Globalization.CultureInfo;

namespace GitWorktreeClient.Core;

public sealed partial class GitRepository
{
    /// <summary>Commits read in-process before `git log --skip` takes over; above the first page (200) so it needs no process.</summary>
    private const int RecentHistoryLimit = 256;
    private sealed record RecentHistory(IReadOnlyList<Commit> Commits, bool Complete);

    internal object? TryReadRecentHistoryForTests(RepositoryLocation checkout, string tip) => TryReadRecentHistory(checkout, tip, CancellationToken.None);

    internal Commit? TryReadCommitByIdForTests(RepositoryLocation checkout, string search) => TryReadCommitById(checkout, search, CancellationToken.None);

    /// <summary>
    /// The History search for a commit ID, in-process: what `git rev-parse --verify --quiet &lt;search&gt;^{commit}` followed by
    /// `git log --max-count=1 &lt;id&gt;` returns, without starting either process. libgit2's revparse resolves refs before
    /// abbreviated object names, as Git does. Null (the caller uses Git) when the native read is not provably the same
    /// (same guards as <see cref="TryReadRecentHistory"/>), when the name is ambiguous (Git may disambiguate by type for
    /// <c>^{commit}</c>) or when nothing matches (Git then searches the messages).
    /// </summary>
    private Commit? TryReadCommitById(RepositoryLocation checkout, string search, CancellationToken token)
    {
        try
        {
            if (_git.StandardAttributeFiles() == null || _git.Locations.Current?.GitVersion is not { } gitVersion)
                return null;
            bool? zulu = gitVersion >= new System.Version(2, 46) ? true : gitVersion < new System.Version(2, 44) ? false : null;
            using var lease = _handles.Open(ObjectDirectory(checkout), checkout);
            var repo = lease.Repository;
            if (!CanReadCommitObjects(repo, checkout) || repo.Config.GetValueOrDefault("log.showSignature", false))
                return null;
            token.ThrowIfCancellationRequested();
            var commit = repo.Lookup<LibGit2Sharp.Commit>(search + "^{commit}");
            if (commit == null ||
                !string.IsNullOrEmpty(commit.Encoding) && !string.Equals(commit.Encoding, "UTF-8", StringComparison.OrdinalIgnoreCase) ||
                zulu == null && commit.Author.When.Offset == TimeSpan.Zero)
                return null;
            var author = commit.Author;
            return new Commit(commit.Sha, commit.Parents.Select(parent => parent.Sha).ToArray(), author.Name,
                GitStrictIsoDate(author.When, zulu == true), GitSubject(commit.Message));
        }
        catch (Exception ex) when (IsNativeWorkspaceReadError(ex))
        {
            return null;
        }
    }

    /// <summary>The History search treats this text as a commit ID first (<see cref="HistoryArgumentsAsync"/>).</summary>
    private static bool LooksLikeCommitId(string search) =>
        search.Length is >= 4 and <= 64 && search.All(Uri.IsHexDigit) && (search.Length >= 7 || search.Any(char.IsAsciiLetter));

    private RecentHistory? TryReadRecentHistory(RepositoryLocation checkout, string tip, CancellationToken token)
    {
        try
        {
            if (_git.StandardAttributeFiles() == null)
                return null;

            // %aI prints UTC as "+00:00" up to Git 2.43 and as "Z" from (at least) 2.46; 2.44 and 2.45 are not verified.
            if (_git.Locations.Current?.GitVersion is not { } gitVersion)
                return null;
            bool? zulu = gitVersion >= new System.Version(2, 46) ? true : gitVersion < new System.Version(2, 44) ? false : null;

            using var lease = _handles.Open(ObjectDirectory(checkout), checkout);
            var repo = lease.Repository;
            if (!CanReadCommitObjects(repo, checkout) || repo.Config.GetValueOrDefault("log.showSignature", false))
                return null;

            // Git's default `git log <tip>` order (revision.c, no limiting options): pop the newest commit from a list
            // sorted by committer date, where a parent is inserted after every queued commit with the same or a newer
            // date; parents are queued once. `git log --skip=N` continues the same walk.
            var commits = new List<Commit>(RecentHistoryLimit);
            var first = repo.Lookup<LibGit2Sharp.Commit>(tip);
            if (first == null)
                return null;
            var queue = new LinkedList<(LibGit2Sharp.Commit Commit, long Date)>();
            queue.AddFirst((first, first.Committer.When.ToUnixTimeSeconds()));
            var seen = new HashSet<string>(StringComparer.Ordinal) { first.Sha };
            while (queue.First is { } next && commits.Count < RecentHistoryLimit)
            {
                token.ThrowIfCancellationRequested();
                var current = next.Value.Commit;
                if (!string.IsNullOrEmpty(current.Encoding) &&
                    !string.Equals(current.Encoding, "UTF-8", StringComparison.OrdinalIgnoreCase) ||
                    zulu == null && current.Author.When.Offset == TimeSpan.Zero)
                    break;
                queue.RemoveFirst();

                var parents = current.Parents.ToArray();
                var author = current.Author;
                commits.Add(new Commit(current.Sha, parents.Select(parent => parent.Sha).ToArray(), author.Name,
                    GitStrictIsoDate(author.When, zulu == true), GitSubject(current.Message)));

                foreach (var parent in parents)
                {
                    if (!seen.Add(parent.Sha))
                        continue;
                    var date = parent.Committer.When.ToUnixTimeSeconds();
                    var position = queue.First;
                    while (position != null && position.Value.Date >= date)
                        position = position.Next;
                    if (position == null)
                        queue.AddLast((parent, date));
                    else
                        queue.AddBefore(position, (parent, date));
                }
            }

            if (queue.Count == 0 && commits.Count > 0)
                return new RecentHistory(commits, Complete: true);            return commits.Count > 0 ? new RecentHistory(commits, Complete: false) : null;
        }
        catch (Exception ex) when (IsNativeWorkspaceReadError(ex))
        {
            return null;
        }
    }

    /// <summary>
    /// pretty.c format_subject for %s: skip blank lines, then join the lines of the first paragraph with one
    /// space, each without trailing white space.
    /// </summary>
    internal static string GitStrictIsoDate(DateTimeOffset when, bool zulu) =>
        when.ToString("yyyy-MM-dd'T'HH:mm:ss", CultureInfo.InvariantCulture) +
        (zulu && when.Offset == TimeSpan.Zero ? "Z" : when.ToString("zzz", CultureInfo.InvariantCulture));

    internal static string GitSubject(string message)
    {
        var lines = message.Split('\n');
        var index = 0;
        while (index < lines.Length && lines[index].Trim(' ', '\t', '\r', '\v', '\f').Length == 0)
            index++;
        var subject = new System.Text.StringBuilder();
        for (; index < lines.Length; index++)
        {
            var line = lines[index].TrimEnd(' ', '\t', '\r', '\v', '\f');
            if (line.Length == 0)
                break;
            if (subject.Length > 0)
                subject.Append(' ');
            subject.Append(line);
        }
        return subject.ToString();
    }

    private IReadOnlyList<CommitFile>? TryListPlainCommitFiles(RepositoryLocation checkout, string id, string? parent,
        CancellationToken token)
    {
        try
        {
            if (_git.StandardAttributeFiles() == null)
                return null;

            using var lease = _handles.Open(ObjectDirectory(checkout), checkout);
            var repo = lease.Repository;
            if (!CanReadCommitObjects(repo, checkout) || repo.Config.Get<string>("diff.orderFile") != null ||
                repo.Config.GetValueOrDefault("diff.relative", false) || !TryGetCommitTrees(repo, id, parent, out var before, out var after))
                return null;

            token.ThrowIfCancellationRequested();
            using var changes = repo.Diff.Compare<TreeChanges>(before, after, new CompareOptions { Similarity = SimilarityOptions.None });
            // Git supplies rename pairing, type changes and submodule metadata for these cases.
            if (changes.Added.Any() && changes.Deleted.Any())
                return null;

            var files = new List<CommitFile>(changes.Count);
            foreach (var change in changes)
            {
                token.ThrowIfCancellationRequested();
                if (change.Mode == Mode.GitLink || change.OldMode == Mode.GitLink)
                    return null;

                var code = change.Status switch
                {
                    ChangeKind.Added => 'A', ChangeKind.Modified => 'M', ChangeKind.Deleted => 'D', _ => '\0'
                };
                if (code == '\0')
                    return null;
                files.Add(new CommitFile(change.Path, null, code));
            }
            return files;
        }
        catch (Exception ex) when (IsNativeWorkspaceReadError(ex))
        {
            return null;
        }
    }

    internal string? TryReadSmallCommitPatch(RepositoryLocation checkout, DiffRequest request, CancellationToken token)
    {
        try
        {
            EnsureObjectId(request.Commit!);
            if (request.Parent != null)
                EnsureObjectId(request.Parent);

            if (_git.StandardAttributeFiles() is not { } systemFiles ||
                _indexes.Read(Path.Combine(checkout.GitDirectory, "index")) is not { } index)
                return null;

            using var lease = _handles.Open(ObjectDirectory(checkout), checkout);
            var repo = lease.Repository;
            if (!CanReadCommitObjects(repo, checkout) || repo.Config.Get<string>("core.attributesfile") != null ||
                repo.Config.Get<int>("diff.interhunkcontext")?.Value > 0 || repo.Config.Get<string>("core.bigfilethreshold") != null ||
                repo.Config.Get<string>("core.abbrev") != null || GitPatchFormat.NeedsQuoting(request.Path) ||
                GitAbbreviation.Cached(checkout.CommonDirectory) is not { } abbreviation ||
                !TryGetCommitTrees(repo, request.Commit!, request.Parent, out var before, out var after))
                return null;

            var path = Path.GetFullPath(Path.Combine(request.Directory, request.Path));
            var oldEntry = before?[request.Path];
            var newEntry = after[request.Path];
            if (Path.GetRelativePath(request.Directory, path).Replace('\\', '/') != request.Path ||
                !HasSimpleAttributes(index, repo, checkout, new FileInfo(path), systemFiles) ||
                !IsPlainCommitText(oldEntry, out var oldContent) || !IsPlainCommitText(newEntry, out _) ||
                oldEntry == null && newEntry == null)
                return null;

            token.ThrowIfCancellationRequested();
            using var patch = repo.Diff.Compare<Patch>(before, after, [request.Path],
                new ExplicitPathsOptions { ShouldFailOnUnmatchedPath = false }, new CompareOptions
                {
                    IndentHeuristic = repo.Config.GetValueOrDefault("diff.indentheuristic", true),
                    Similarity = SimilarityOptions.None
                });
            token.ThrowIfCancellationRequested();
            if (patch.LinesAdded + patch.LinesDeleted == 0)
                return null;
            var kind = oldEntry == null ? GitPatchFormat.Kind.Added : newEntry == null ? GitPatchFormat.Kind.Deleted : GitPatchFormat.Kind.Modified;
            var oldId = oldEntry?.Target.Sha ?? new string('0', 40);
            var newId = newEntry?.Target.Sha ?? new string('0', 40);
            if (GitAbbreviation.Abbreviate(checkout.CommonDirectory, abbreviation.Packs, oldId, abbreviation.MinimumLength) is not { } oldName ||
                GitAbbreviation.Abbreviate(checkout.CommonDirectory, abbreviation.Packs, newId, abbreviation.MinimumLength) is not { } newName)
                return null;
            return GitPatchFormat.Rebuild(patch.Content, GitPatchFormat.Header(request.Path, kind, oldName, newName), oldContent);
        }
        catch (Exception ex) when (IsNativeWorkspaceReadError(ex))
        {
            return null;
        }
    }

    /// <summary>
    /// Where commit, object and reference reads open libgit2: the common directory of a linked worktree
    /// (a handle on the worktree lacks the repository configuration), otherwise the checkout or Git directory.
    /// </summary>
    private static string ObjectDirectory(RepositoryLocation checkout) =>
        PathText.Same(checkout.CommonDirectory, checkout.GitDirectory, PathText.Default) ? checkout.CommandDirectory : checkout.CommonDirectory;

    private static bool CanReadCommitObjects(Repository repo, RepositoryLocation checkout) =>
        (PathText.Same(repo.Info.Path, checkout.GitDirectory, PathText.For(repo)) && repo.Info.IsBare == checkout.IsBare ||
         PathText.Same(repo.Info.Path, checkout.CommonDirectory, PathText.For(repo)) && !PathText.Same(checkout.CommonDirectory, checkout.GitDirectory, PathText.Default)) &&
        !repo.Info.IsShallow && !File.Exists(Path.Combine(checkout.CommonDirectory, "info", "grafts")) &&
        !repo.Refs.FromGlob("refs/replace/*").Any();

    private static bool TryGetCommitTrees(Repository repo, string id, string? parent, out Tree? before, out Tree after)
    {
        before = parent == null ? null : repo.Lookup<LibGit2Sharp.Commit>(parent)?.Tree;
        after = repo.Lookup<LibGit2Sharp.Commit>(id)?.Tree!;
        return after != null && (parent == null || before != null);
    }

    /// <summary>A regular file whose content Git and libgit2 both treat as plain text (or no file).</summary>
    private bool IsPlainCommitText(TreeEntry? entry, out byte[] content)
    {
        content = [];
        if (entry == null)
            return true;
        return entry is { Mode: Mode.NonExecutableFile, Target: Blob { IsBinary: false } blob } && blob.Size <= ReadOptions.NativePatchByteLimit &&
               ReadPlainText(blob.GetContentStream(), ReadOptions.NativePatchByteLimit) is { } bytes && (content = bytes) != null;
    }
}
