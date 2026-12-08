using System.Globalization;
using SimpleGit.Core;

namespace SimpleGit.Workspace.Workflow;

public enum FileStatusKind { Added, Modified, Deleted, Renamed, Untracked, Conflict }

/// <summary>A file row in Changes or a commit's file list. Built off the UI thread.</summary>
public sealed class FileItem
{
    private FileItem(string path, string? oldPath, char letter, string word, FileStatusKind kind, bool staged,
        Change? change, CommitFile? commitFile, ConflictKind? conflict = null)
    {
        Conflict = conflict;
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
        if (ChangedInside)
            Tooltip += "\n" + ChangedInsideTooltip;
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
    /// <summary>For a conflicted file: Git's unmerged state ("both modified", "deleted on the other side"); else null.</summary>
    public ConflictKind? Conflict { get; }
    public bool HasDirectory => Directory.Length > 0;

    /// <summary>A submodule with modified or untracked files in its own checkout: the row's "changed inside" caption.</summary>
    public bool ChangedInside => Change?.ChangedInside == true;

    /// <summary>The caption's words (also read aloud with the row).</summary>
    public const string ChangedInsideCaption = "changed inside";

    /// <summary>The row's tooltip adds what the caption means.</summary>
    public const string ChangedInsideTooltip = "The submodule has modified or untracked files in its own checkout.";

    /// <summary>
    /// What a screen reader says for the row: "README.md in docs, Modified, staged"; a rename names both paths
    /// ("new.md in docs, Renamed from old/old.md").
    /// </summary>
    public string AccessibleName => (HasDirectory ? $"{Name} in {Directory}, {SpokenStatus}" : $"{Name}, {SpokenStatus}") +
                                    (HasOldPath ? $" from {OldPath}" : "") +
                                    (ChangedInside ? $", {ChangedInsideCaption}" : "") +
                                    (Change == null ? "" : Staged ? ", staged" : "");

    /// <summary>Automation peers fall back to the item's text; never the type name.</summary>
    public override string ToString() => AccessibleName;

    /// <summary>The status word as read aloud: "Conflict, both modified" rather than the tag's middle dot.</summary>
    private string SpokenStatus => StatusWord.Replace(" · ", ", ", StringComparison.Ordinal);

    /// <summary>Accessible name of the row's stage or unstage button ("Stage README.md").</summary>
    public string StageActionName => Staged ? $"Unstage {Name}" : $"Stage {Name}";

    /// <summary>A rename or copy with a different source path: rows show "old → new".</summary>
    public bool HasOldPath => OldPath != null && OldPath != Path;

    /// <summary>"old/path → new/path" for renames, else the path.</summary>
    public string RenameText => HasOldPath ? $"{OldPath} → {Path}" : Path;

    /// <summary>Same file in the same state (a refresh can keep the row object).</summary>
    public bool SameAs(FileItem other) =>
        Staged == other.Staged && Equals(Change, other.Change) && Equals(CommitFile, other.CommitFile);

    // Flags for style classes (status letter colors).
    public bool IsAdded => StatusKind is FileStatusKind.Added or FileStatusKind.Untracked;
    public bool IsModified => StatusKind == FileStatusKind.Modified;
    public bool IsDeleted => StatusKind == FileStatusKind.Deleted;
    public bool IsRenamed => StatusKind == FileStatusKind.Renamed;
    public bool IsConflict => StatusKind == FileStatusKind.Conflict;

    public static FileItem FromChange(Change change, bool staged)
    {
        var code = staged ? change.IndexCode : change.WorktreeCode;
        var conflict = change.IsUnmerged ? ConflictKind.For(change.IndexCode, change.WorktreeCode) : null;
        var (letter, word, kind) = conflict != null ? ('!', conflict.Label, FileStatusKind.Conflict)
            : change.IsUntracked ? ('U', "Untracked", FileStatusKind.Untracked)
            : Describe(code);
        return new FileItem(change.Path, change.OldPath, letter, word, kind, staged, change, null, conflict);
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
public sealed class CommitItem : Threading.ObservableObject
{
    private bool _isUnpushed;
    private bool _isMissing;
    private bool _isPresent;
    private bool _canUndo;

    public CommitItem(Commit commit, DateTimeOffset now)
    {
        Commit = commit;
        Subject = commit.Subject.Length > 0 ? commit.Subject : "(no message)";
        var date = DateTimeOffset.TryParse(commit.Date, CultureInfo.InvariantCulture, DateTimeStyles.None, out var parsed)
            ? parsed : (DateTimeOffset?)null;
        When = date;
        RelativeDate = date is { } value ? Relative(now - value) : commit.Date;
        AbsoluteDate = date is { } local ? Formatting.RelativeTimeFormatter.Absolute(local, CultureInfo.CurrentCulture) : commit.Date;
        Meta = $"{commit.ShortId} · {commit.Author} · {RelativeDate}";
        Tooltip = $"{commit.Id}\n{commit.Author}\n{AbsoluteDate}";
    }

    public Commit Commit { get; }
    public string Subject { get; }
    /// <summary>The commit date, for the relative-date control (its tooltip shows the absolute local date).</summary>
    public DateTimeOffset? When { get; }
    public string RelativeDate { get; }
    public string AbsoluteDate { get; }
    public string Meta { get; }
    public string Tooltip { get; }
    public string ShortId => Commit.ShortId;
    public string Byline => $"  ·  {Commit.Author}  ·  {RelativeDate}";
    public string Author => Commit.Author;
    /// <summary>"  ·  Author  ·  " between the short ID and the relative date.</summary>
    public string AuthorPart => $"  ·  {Commit.Author}  ·  ";
    public string? FirstParent => Commit.Parents.Count > 0 ? Commit.Parents[0] : null;
    public bool IsMerge => Commit.Parents.Count > 1;
    public bool IsRoot => Commit.Parents.Count == 0;

    /// <summary>The commit is on this branch but not on its upstream (History shows a mark).</summary>
    public bool IsUnpushed
    {
        get => _isUnpushed;
        set
        {
            if (Set(ref _isUnpushed, value))
                Raise(nameof(AccessibleName));
        }
    }

    /// <summary>
    /// History shows another branch and the checked-out branch lacks this commit (●): it can be cherry-picked. Commits
    /// whose change it already has (an earlier copy) are not missing.
    /// </summary>
    public bool IsMissing
    {
        get => _isMissing;
        set
        {
            if (Set(ref _isMissing, value))
                Raise(nameof(AccessibleName));
        }
    }

    /// <summary>History shows another branch and the checked-out branch has this commit or its change: the row is muted.</summary>
    public bool IsPresent
    {
        get => _isPresent;
        set
        {
            if (Set(ref _isPresent, value))
                Raise(nameof(AccessibleName));
        }
    }

    /// <summary>
    /// What a screen reader says for the row: "Subject, 1f970a32, Author, 5 days ago[, not pushed]" (", not on the
    /// checked-out branch" or ", already on the checked-out branch" while another branch is shown).
    /// </summary>
    public string AccessibleName => $"{Subject}, {Commit.ShortId}, {Commit.Author}, {RelativeDate}" + (IsUnpushed ? ", not pushed" : "") +
                                    (IsMissing ? ", not on the checked-out branch" : IsPresent ? ", already on the checked-out branch" : "");

    /// <summary>Automation peers fall back to the item's text; never the type name.</summary>
    public override string ToString() => AccessibleName;

    /// <summary>The row offers Undo (the current tip, eligible right now).</summary>
    public bool CanUndo { get => _canUndo; set => Set(ref _canUndo, value); }

    public static string Relative(TimeSpan age) => Formatting.RelativeTimeFormatter.Relative(age);
}
