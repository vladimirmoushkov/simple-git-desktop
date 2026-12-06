using System.Diagnostics;
using System.Globalization;
using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Syntax;

namespace GitWorktreeClient.Workspace.Comparison;

public enum ComparisonLayout { Unified, Split, Stacked }

public enum ComparisonStatus { Loading, Complete, Failed, Canceled, TooLarge }

public readonly record struct ChangedSpan(int Start, int Length);

/// <summary>One display row of one pane. Immutable once published.</summary>
public sealed class DiffRow
{
    internal DiffRow(string text, PatchLineKind kind, int oldLine, int newLine, int sourceIndex,
        ChangedSpan[]? inline = null, bool blockStart = false, bool isFiller = false, int hiddenLines = 0,
        bool carriageReturn = false)
    {
        Text = text;
        Kind = kind;
        OldLine = oldLine;
        NewLine = newLine;
        SourceIndex = sourceIndex;
        Inline = inline;
        BlockStart = blockStart;
        IsFiller = isFiller;
        HiddenLines = hiddenLines;
        CarriageReturn = carriageReturn;
        IsAscii = IsPrintableAscii(text);
        Columns = IsAscii ? text.Length : DisplayColumns(text);
    }

    /// <summary>Code text without the patch marker, tabs expanded to 4-column stops, line ending removed.</summary>
    public string Text { get; }
    public PatchLineKind Kind { get; }
    /// <summary>Old-side line number, 0 when absent.</summary>
    public int OldLine { get; }
    /// <summary>New-side line number, 0 when absent.</summary>
    public int NewLine { get; }
    /// <summary>Index into <see cref="ComparisonDocument.Sources"/> for code rows; -1 for notes and filler.</summary>
    public int SourceIndex { get; }
    public ChangedSpan[]? Inline { get; private set; }
    public bool BlockStart { get; }
    /// <summary>The empty side of an aligned change; drawn hatched.</summary>
    public bool IsFiller { get; }
    /// <summary>For collapsed-context notes: unchanged lines skipped between hunks.</summary>
    public int HiddenLines { get; }
    /// <summary>Printable ASCII only, so a monospace font gives every character the same advance.</summary>
    public bool IsAscii { get; }
    /// <summary>The line ended with CR LF (the CR is not part of <see cref="Text"/>).</summary>
    public bool CarriageReturn { get; }
    /// <summary>
    /// A change the text does not show, drawn as a tag at the end of the line: paired with a line of the other side whose
    /// shown text is identical, what differs instead ("CRLF → LF", "line ending", "tabs ⇄ spaces"); or, on a changed
    /// last line without a line terminator on this side, "No newline at end of file". Null otherwise.
    /// </summary>
    public string? InvisibleChange { get; private set; }

    public bool LineEndingChanged => InvisibleChange != null;
    /// <summary>Width in monospace columns (East Asian wide characters count two).</summary>
    public int Columns { get; }

    public bool IsChange => Kind is PatchLineKind.Added or PatchLineKind.Removed;
    public bool IsNote => SourceIndex < 0 && !IsFiller;

    internal void MarkInvisibleChange(string note)
    {
        InvisibleChange = note;
        Inline = [];
    }

    /// <summary>Tags a changed line that has no line terminator; its marked words stay.</summary>
    internal void MarkMissingNewline(string note) => InvisibleChange = note;

    internal static readonly DiffRow Filler = new("", PatchLineKind.Plain, 0, 0, -1, isFiller: true);

    private static bool IsPrintableAscii(string text)
    {
        foreach (var c in text)
            if (c is < ' ' or > '~')
                return false;
        return true;
    }

    /// <summary>Monospace columns: wide CJK, Hangul and fullwidth forms take two; surrogate pairs count once as wide.</summary>
    public static int DisplayColumns(string text)
    {
        var columns = 0;
        for (var index = 0; index < text.Length; index++)
        {
            var c = text[index];
            if (char.IsHighSurrogate(c))
            {
                columns += 2;
                index++;
                continue;
            }
            var category = char.GetUnicodeCategory(c);
            if (category is UnicodeCategory.NonSpacingMark or UnicodeCategory.EnclosingMark or UnicodeCategory.Format)
                continue;
            columns += IsWide(c) ? 2 : 1;
        }
        return columns;
    }

    public static bool IsWide(char c) => c is >= 'ᄀ' and <= 'ᅟ' or >= '⺀' and <= '꓏'
        or >= '가' and <= '힣' or >= '豈' and <= '﫿' or >= '︰' and <= '﹏' or >= '＀' and <= '｠'
        or >= '￠' and <= '￦';
}

/// <summary>What the patch header says about the file (modes, rename, binary, submodule, added or deleted).</summary>
public sealed class FileHeader
{
    public string? OldMode { get; internal set; }
    public string? NewMode { get; internal set; }
    public bool IsNew { get; internal set; }
    public bool IsDeleted { get; internal set; }
    public bool IsBinary { get; internal set; }
    public string? RenamedFrom { get; internal set; }
    public string? RenamedTo { get; internal set; }
    public int? Similarity { get; internal set; }
    public string? OldObject { get; internal set; }
    public string? NewObject { get; internal set; }
    public bool IsSubmodule { get; internal set; }

    /// <summary>A symbolic link (mode 120000): its "text" is the link target, which never ends in a line terminator.</summary>
    public bool IsSymlink { get; internal set; }

    public bool IsRename => RenamedFrom != null;
    public bool ModeChanged => OldMode != null && NewMode != null && OldMode != NewMode;

    internal void Apply(string line)
    {
        if (line.EndsWith(" 120000", StringComparison.Ordinal) &&
            (line.StartsWith("index ", StringComparison.Ordinal) || line.Contains(" mode ", StringComparison.Ordinal)))
            IsSymlink = true;
        if (line.StartsWith("old mode ", StringComparison.Ordinal))
            OldMode = line[9..].Trim();
        else if (line.StartsWith("new mode ", StringComparison.Ordinal))
            NewMode = line[9..].Trim();
        else if (line.StartsWith("new file mode ", StringComparison.Ordinal))
        {
            IsNew = true;
            NewMode = line[14..].Trim();
            IsSubmodule |= NewMode == "160000";
        }
        else if (line.StartsWith("deleted file mode ", StringComparison.Ordinal))
        {
            IsDeleted = true;
            OldMode = line[18..].Trim();
            IsSubmodule |= OldMode == "160000";
        }
        else if (line.StartsWith("rename from ", StringComparison.Ordinal) || line.StartsWith("copy from ", StringComparison.Ordinal))
            RenamedFrom = line[(line.IndexOf(" from ", StringComparison.Ordinal) + 6)..];
        else if (line.StartsWith("rename to ", StringComparison.Ordinal) || line.StartsWith("copy to ", StringComparison.Ordinal))
            RenamedTo = line[(line.IndexOf(" to ", StringComparison.Ordinal) + 4)..];
        else if (line.StartsWith("similarity index ", StringComparison.Ordinal) &&
                 int.TryParse(line.AsSpan(17).TrimEnd('%'), NumberStyles.None, CultureInfo.InvariantCulture, out var similarity))
            Similarity = similarity;
        else if (line.StartsWith("index ", StringComparison.Ordinal))
        {
            // "index abc123..def456 100644" (the mode is present when it did not change).
            var fields = line[6..].Split(' ', StringSplitOptions.RemoveEmptyEntries);
            var range = fields.Length > 0 ? fields[0].Split("..") : [];
            if (range.Length == 2)
            {
                OldObject = range[0];
                NewObject = range[1];
            }
            if (fields.Length > 1 && fields[1] == "160000")
                IsSubmodule = true;
        }
        else if (line == "GIT binary patch" || line.StartsWith("Binary files ", StringComparison.Ordinal))
            IsBinary = true;
    }
}

/// <summary>
/// A comparison built off the UI thread. Rows are appended while the patch streams, so the view can draw
/// the first lines before the rest arrives. Split panes (<see cref="Before"/>/<see cref="After"/>) are
/// aligned row for row; <see cref="Unified"/> lists removed lines before added lines per change block.
/// Memory is bounded: past <see cref="MaxSourceRows"/> lines or <see cref="MaxEstimatedBytes"/> the read stops
/// and the status becomes <see cref="ComparisonStatus.TooLarge"/>.
/// </summary>
public sealed class ComparisonDocument
{
    /// <summary>Code lines kept for one comparison (about 130 MB at typical line lengths).</summary>
    public const int MaxSourceRows = 500_000;

    /// <summary>The bound in force (<see cref="MaxSourceRows"/>; tests and renders lower it to reach the state quickly).</summary>
    public static int SourceRowLimit { get; set; } = MaxSourceRows;

    /// <summary>Estimated memory for one comparison's rows.</summary>
    public const long MaxEstimatedBytes = 192L * 1024 * 1024;

    private volatile ComparisonStatus _status = ComparisonStatus.Loading;
    private long _lastPublish;
    private bool _publishedFirst;

    public ComparisonDocument(ComparisonKey key, DiffRequest request)
    {
        Key = key;
        Request = request;
        Tokens = new SyntaxTokens(this);
    }

    public ComparisonKey Key { get; }
    public DiffRequest Request { get; }

    /// <summary>The row bound for this comparison (taken from <see cref="SourceRowLimit"/> when it is created).</summary>
    public int RowLimit { get; init; } = SourceRowLimit;

    public ChunkedList<DiffRow> Before { get; } = new();
    public ChunkedList<DiffRow> After { get; } = new();
    public ChunkedList<DiffRow> Unified { get; } = new();
    /// <summary>Every code row once, in patch order (context rows are shared by both panes).</summary>
    public ChunkedList<DiffRow> Sources { get; } = new();
    /// <summary>Source indexes of rows with an old-side line, in old-file order.</summary>
    public ChunkedList<int> OldSide { get; } = new();
    /// <summary>Source indexes of rows with a new-side line, in new-file order.</summary>
    public ChunkedList<int> NewSide { get; } = new();
    internal ChunkedList<int> OldPosition { get; } = new();
    internal ChunkedList<int> NewPosition { get; } = new();
    /// <summary>Split-pane row indexes where a change block starts.</summary>
    public ChunkedList<int> SplitBlocks { get; } = new();
    /// <summary>Unified row indexes where a change block starts.</summary>
    public ChunkedList<int> UnifiedBlocks { get; } = new();

    public SyntaxTokens Tokens { get; }
    public FileHeader Header { get; } = new();

    public int Additions { get; internal set; }
    public int Removals { get; internal set; }
    /// <summary>Widest row in monospace columns.</summary>
    public int MaxColumns { get; internal set; }
    public int MaxLineNumber { get; internal set; }
    /// <summary>R32's header message ("Binary file changed", "File renamed", "File permissions changed").</summary>
    public string? Message { get; internal set; }
    public string? Error { get; internal set; }
    public long EstimatedBytes { get; internal set; }
    public ComparisonStatus Status => _status;
    public bool IsComplete => _status == ComparisonStatus.Complete;
    public double BuildMilliseconds { get; internal set; }

    /// <summary>
    /// The centered message shown instead of rows: binary files, submodules, and changes with no text rows (a rename
    /// without edits, a mode change, an empty file added or deleted). Null when the rows are the content.
    /// </summary>
    public string? Notice
    {
        get
        {
            var header = Header;
            if (header.IsSubmodule)
                return header.IsNew ? header.NewObject is { } added ? $"Submodule added · {Short(added)}" : "Submodule added"
                    : header.IsDeleted ? header.OldObject is { } removed ? $"Submodule removed · {Short(removed)}" : "Submodule removed"
                    : header is { OldObject: { } from, NewObject: { } to } ? $"Submodule changed · {Short(from)} → {Short(to)}"
                    : "Submodule changed";
            if (header.IsBinary || Message == "Binary file changed")
                return header.IsNew ? "Binary file added" : header.IsDeleted ? "Binary file deleted" : "Binary file changed";
            if (Before.Count > 0 || _status == ComparisonStatus.Loading)
                return null;
            if (header.IsRename)
                return header.ModeChanged
                    ? $"File renamed and its mode changed from {header.OldMode} to {header.NewMode}"
                    : "File renamed without changes";
            if (header.ModeChanged)
                return $"File mode changed from {header.OldMode} to {header.NewMode}";
            if (header.IsNew)
                return "Empty file added";
            if (header.IsDeleted)
                return "Empty file deleted";
            return Message;
        }

    }

    private static string Short(string id) => id.Length > 8 ? id[..8] : id;

    /// <summary>Raised on a worker thread as rows arrive (throttled) and once when the read ends.</summary>
    public event Action<ComparisonDocument>? Changed;

    internal void Publish(bool force)
    {
        var now = Stopwatch.GetTimestamp();
        if (!force)
        {
            // First screenful as soon as it exists, then at most every 50 ms.
            if (!_publishedFirst)
            {
                if (Before.Count < 60 && Stopwatch.GetElapsedTime(_lastPublish == 0 ? now : _lastPublish, now).TotalMilliseconds < 30)
                {
                    if (_lastPublish == 0)
                        _lastPublish = now;
                    return;
                }
                _publishedFirst = true;
            }
            else if (Stopwatch.GetElapsedTime(_lastPublish, now).TotalMilliseconds < 50)
                return;
        }
        _lastPublish = now;
        Changed?.Invoke(this);
    }

    internal void Finish(ComparisonStatus status, string? error = null)
    {
        Error = error;
        _status = status;
        Changed?.Invoke(this);
    }

    /// <summary>
    /// Drops the rows of a comparison that stopped at the memory bound (UI thread, after the read ended), so only the
    /// message remains. The view must not hold row references across this call.
    /// </summary>
    public void ReleaseRows()
    {
        if (_status == ComparisonStatus.Loading)
            throw new InvalidOperationException("The comparison is still being read.");
        Before.Clear();
        After.Clear();
        Unified.Clear();
        Sources.Clear();
        OldSide.Clear();
        NewSide.Clear();
        OldPosition.Clear();
        NewPosition.Clear();
        SplitBlocks.Clear();
        UnifiedBlocks.Clear();
        EstimatedBytes = 0;
    }
}

/// <summary>Thrown by the builder when a comparison passes the memory bound.</summary>
internal sealed class ComparisonTooLargeException() : Exception("The comparison is too large to show.");
