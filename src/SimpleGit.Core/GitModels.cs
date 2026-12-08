namespace SimpleGit.Core;

public sealed record RepositoryLocation(
    string CommonDirectory, string GitDirectory, string? WorktreePath, bool IsBare)
{
    public string CommandDirectory => WorktreePath ?? GitDirectory;
}

public sealed record Worktree(
    string Path, string? Head, string? Branch, bool IsMain, bool IsBare, bool IsDetached,
    bool IsLocked, string? LockReason, bool IsPrunable, string? PruneReason)
{
    public string Name => System.IO.Path.GetFileName(Path.TrimEnd('/', '\\')) is { Length: > 0 } name
        ? name
        : Path;

    public string Caption => $"{Name}  ·  {Reference}{(IsPrunable ? "  ·  Missing" : IsLocked ? "  ·  Locked" : "")}";

    public string Reference => Branch ?? (IsBare ? "Bare repository" : Head is { Length: >= 8 }
        ? $"Detached at {Head[..8]}" : "No branch");

    public string State => IsPrunable ? "Missing" : IsLocked ? "Locked" : IsMain ? "Main" : "Linked";
}

/// <param name="IsSubmodule">The path is a submodule (a gitlink in the index or HEAD).</param>
/// <param name="ChangedInside">A submodule whose own checkout has modified or untracked files (Git's "modified content"
/// or "untracked content"), as opposed to a submodule whose recorded commit moved.</param>
/// <param name="CommitMoved">A submodule whose checked-out commit differs from the one the index records (porcelain v2's
/// "SC.."): the unstaged change Git can stage. A submodule listed only for <paramref name="ChangedInside"/> has nothing
/// to stage in the superproject.</param>
/// <param name="HeadObject">For a submodule: the commit HEAD records (null when HEAD has none).</param>
/// <param name="IndexObject">For a submodule: the commit the index records (null when the index has none).</param>
public sealed record Change(
    string Path, string? OldPath, char IndexCode, char WorktreeCode, bool IsUntracked, bool IsUnmerged,
    bool IsSubmodule = false, bool ChangedInside = false, bool CommitMoved = false, string? HeadObject = null,
    string? IndexObject = null)
{
    /// <summary>
    /// The unstaged side is something <c>git add</c> records: anything but a submodule whose only change is inside its
    /// own checkout (modified or untracked files there are committed in the submodule, not staged here).
    /// </summary>
    public bool CanStage => IsUntracked || IsUnmerged || !IsSubmodule || WorktreeCode != 'M' || CommitMoved;

    public bool IsStaged => !IsUntracked && (IndexCode != '.' || IsUnmerged);
    public bool IsUnstaged => IsUntracked || WorktreeCode != '.' || IsUnmerged;

    public string WorktreeStatus => IsUntracked ? "Untracked" : IsUnmerged ? "Conflict" : Describe(WorktreeCode);
    public string IndexStatus => IsUnmerged ? "Conflict" : Describe(IndexCode);

    public string State => IsUnmerged ? "Conflicted" : IsUntracked ? "Untracked"
        : IsStaged && IsUnstaged ? "Staged + modified"
        : IsStaged ? "Staged" : "Modified";

    private static string Describe(char code) => code switch
    {
        'A' => "Added", 'D' => "Deleted", 'R' => "Renamed", 'C' => "Copied",
        'T' => "Type changed", _ => "Modified"
    };
}

/// <param name="SubmoduleContent">
/// The read looked inside the submodules' checkouts, so a submodule with modified or untracked files is in
/// <see cref="Changes"/> (<see cref="Change.ChangedInside"/>). False for the workspace status, which leaves that to
/// <see cref="GitRepository.HasChangesInsideAsync"/>: a submodule is then listed only when its recorded commit moved.
/// </param>
public sealed record RepositoryStatus(
    string? Head, string? Branch, string? Upstream, int Ahead, int Behind,
    IReadOnlyList<Change> Changes, string? Operation, bool SubmoduleContent = true);

public sealed record BranchReference(string Name, string? WorktreePath);

public sealed record RemoteRewrite(string Branch, string LocalCommit, string Remote, string RemoteRef, string ExpectedRemoteCommit,
    string PushUrl);

public sealed record Commit(string Id, IReadOnlyList<string> Parents, string Author, string Date, string Subject)
{
    public string ShortId => Id[..Math.Min(Id.Length, 8)];
}

public sealed record CommitFile(string Path, string? OldPath, char Code)
{
    public string State => Code switch
    {
        'A' => "Added", 'D' => "Deleted", 'R' => "Renamed",
        'C' => "Copied", 'T' => "Type changed", _ => "Modified"
    };
}

public enum DiffKind
{
    Worktree, Index, Untracked, Commit,
    /// <summary>An unmerged path: this side (HEAD, "ours") against the working file, as <c>git diff HEAD -- path</c>.</summary>
    Conflict
}

public sealed record DiffRequest(
    string Directory, string Path, string? OldPath, DiffKind Kind,
    string? Commit = null, string? Parent = null, bool IgnoreWhitespace = false, bool FullContext = false);

/// <summary>
/// How patch lines are delivered. <see cref="LineLimit"/>: characters kept per line; longer lines are cut and end
/// with "  [line shortened]". <see cref="KeepCarriageReturn"/>: keep the "\r" of a CRLF line at the end of
/// <see cref="PatchLine.Text"/> (otherwise removed, as before), so a CRLF/LF-only change stays visible with its direction.
/// </summary>
public sealed record PatchReadOptions(int LineLimit = PatchReadOptions.DefaultLineLimit, bool KeepCarriageReturn = false)
{
    /// <summary>The limit of every overload without options (and of R32).</summary>
    public const int DefaultLineLimit = 8192;

    /// <summary>One mebibyte of characters per line: complete lines for the fixtures' 10k-20k-character lines and beyond.</summary>
    public const int CompleteLineLimit = 1024 * 1024;

    public static PatchReadOptions Default { get; } = new();

    /// <summary>Complete lines (up to <see cref="CompleteLineLimit"/>) with carriage returns kept.</summary>
    public static PatchReadOptions Complete { get; } = new(CompleteLineLimit, KeepCarriageReturn: true);
}

public enum PatchLineKind
{
    Plain, Header, Hunk, Added, Removed, Context
}

public sealed record PatchLine(string Text, PatchLineKind Kind, int? OldLine = null, int? NewLine = null);

public sealed record StreamPage<T>(int Number, IReadOnlyList<T> Items, bool HasNext);

public sealed class GitException(string message, int exitCode) : Exception(message)
{
    public int ExitCode { get; } = exitCode;
}
