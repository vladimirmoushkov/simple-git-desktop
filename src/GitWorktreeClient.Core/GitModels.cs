namespace GitWorktreeClient.Core;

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

public sealed record Change(
    string Path, string? OldPath, char IndexCode, char WorktreeCode, bool IsUntracked, bool IsUnmerged)
{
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

public sealed record RepositoryStatus(
    string? Head, string? Branch, string? Upstream, int Ahead, int Behind,
    IReadOnlyList<Change> Changes, string? Operation);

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
    Worktree, Index, Untracked, Commit
}

public sealed record DiffRequest(
    string Directory, string Path, string? OldPath, DiffKind Kind,
    string? Commit = null, string? Parent = null, bool IgnoreWhitespace = false, bool FullContext = false);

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
