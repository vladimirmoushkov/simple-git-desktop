using System.Globalization;
using GitWorktreeClient.Core;

namespace GitWorktreeClient.Workspace.Workflow;

public enum FileStatusKind { Added, Modified, Deleted, Renamed, Untracked, Conflict }

/// <summary>A file row in Changes or a commit's file list. Built off the UI thread.</summary>
public sealed class FileItem
{
    private FileItem(string path, string? oldPath, char letter, string word, FileStatusKind kind, bool staged,
        Change? change, CommitFile? commitFile)
    {
        Path = path;
        OldPath = oldPath;
        Letter = letter.ToString();
        StatusWord = word;
        StatusKind = kind;
        Staged = staged;
        Change = change;
        CommitFile = commitFile;
        var slash = path.LastIndexOf('/');
        Name = slash < 0 ? path : path[(slash + 1)..];
        Directory = slash < 0 ? "" : path[..slash];
        Tooltip = oldPath != null && oldPath != path ? $"{StatusWord}: {oldPath} → {path}" : $"{StatusWord}: {path}";
    }

    public string Path { get; }
    public string? OldPath { get; }
    public string Name { get; }
    public string Directory { get; }
    public string Letter { get; }
    public string StatusWord { get; }
    public FileStatusKind StatusKind { get; }
    public bool Staged { get; }
    public Change? Change { get; }
    public CommitFile? CommitFile { get; }
    public string Tooltip { get; }
    public bool HasDirectory => Directory.Length > 0;

    // Flags for style classes (status letter colors).
    public bool IsAdded => StatusKind is FileStatusKind.Added or FileStatusKind.Untracked;
    public bool IsModified => StatusKind == FileStatusKind.Modified;
    public bool IsDeleted => StatusKind == FileStatusKind.Deleted;
    public bool IsRenamed => StatusKind == FileStatusKind.Renamed;
    public bool IsConflict => StatusKind == FileStatusKind.Conflict;

    public static FileItem FromChange(Change change, bool staged)
    {
        var code = staged ? change.IndexCode : change.WorktreeCode;
        var (letter, word, kind) = change.IsUnmerged ? ('!', "Conflict", FileStatusKind.Conflict)
            : change.IsUntracked ? ('U', "Untracked", FileStatusKind.Untracked)
            : Describe(code);
        return new FileItem(change.Path, change.OldPath, letter, word, kind, staged, change, null);
    }

    public static FileItem FromCommitFile(CommitFile file)
    {
        var (letter, word, kind) = Describe(file.Code);
        return new FileItem(file.Path, file.OldPath, letter, word, kind, false, null, file);
    }

    private static (char, string, FileStatusKind) Describe(char code) => code switch
    {
        'A' => ('A', "Added", FileStatusKind.Added),
        'D' => ('D', "Deleted", FileStatusKind.Deleted),
        'R' => ('R', "Renamed", FileStatusKind.Renamed),
        'C' => ('R', "Copied", FileStatusKind.Renamed),
        'T' => ('M', "Type changed", FileStatusKind.Modified),
        _ => ('M', "Modified", FileStatusKind.Modified)
    };
}

/// <summary>A commit row: subject, then short ID, author and relative date.</summary>
public sealed class CommitItem
{
    public CommitItem(Commit commit, DateTimeOffset now)
    {
        Commit = commit;
        Subject = commit.Subject.Length > 0 ? commit.Subject : "(no message)";
        var date = DateTimeOffset.TryParse(commit.Date, CultureInfo.InvariantCulture, DateTimeStyles.None, out var parsed)
            ? parsed : (DateTimeOffset?)null;
        RelativeDate = date is { } value ? Relative(now - value) : commit.Date;
        AbsoluteDate = date?.ToLocalTime().ToString("yyyy-MM-dd HH:mm", CultureInfo.CurrentCulture) ?? commit.Date;
        Meta = $"{commit.ShortId} · {commit.Author} · {RelativeDate}";
        Tooltip = $"{commit.Id}\n{commit.Author}\n{AbsoluteDate}";
    }

    public Commit Commit { get; }
    public string Subject { get; }
    public string RelativeDate { get; }
    public string AbsoluteDate { get; }
    public string Meta { get; }
    public string Tooltip { get; }
    public string ShortId => Commit.ShortId;
    public string Byline => $"  ·  {Commit.Author}  ·  {RelativeDate}";
    public string? FirstParent => Commit.Parents.Count > 0 ? Commit.Parents[0] : null;

    public static string Relative(TimeSpan age)
    {
        if (age < TimeSpan.Zero)
            age = TimeSpan.Zero;
        if (age.TotalMinutes < 1) return "just now";
        if (age.TotalHours < 1) return Plural((int)age.TotalMinutes, "minute");
        if (age.TotalDays < 1) return Plural((int)age.TotalHours, "hour");
        if (age.TotalDays < 30) return Plural((int)age.TotalDays, "day");
        if (age.TotalDays < 365) return Plural((int)(age.TotalDays / 30), "month");
        return Plural((int)(age.TotalDays / 365), "year");

        static string Plural(int value, string unit) => $"{value} {unit}{(value == 1 ? "" : "s")} ago";
    }
}
