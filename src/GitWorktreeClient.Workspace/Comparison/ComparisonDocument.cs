using System.Diagnostics;
using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Syntax;

namespace GitWorktreeClient.Workspace.Comparison;

public enum ComparisonLayout { Unified, Split, Stacked }

public enum ComparisonStatus { Loading, Complete, Failed, Canceled }

public readonly record struct ChangedSpan(int Start, int Length);

/// <summary>One display row of one pane. Immutable once published.</summary>
public sealed class DiffRow
{
    internal DiffRow(string text, PatchLineKind kind, int oldLine, int newLine, int sourceIndex,
        ChangedSpan[]? inline = null, bool blockStart = false, bool isFiller = false, int hiddenLines = 0)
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
        IsAscii = IsPrintableAscii(text);
    }

    /// <summary>Code text without the patch marker, tabs expanded to 4-column stops.</summary>
    public string Text { get; }
    public PatchLineKind Kind { get; }
    /// <summary>Old-side line number, 0 when absent.</summary>
    public int OldLine { get; }
    /// <summary>New-side line number, 0 when absent.</summary>
    public int NewLine { get; }
    /// <summary>Index into <see cref="ComparisonDocument.Sources"/> for code rows; -1 for notes and filler.</summary>
    public int SourceIndex { get; }
    public ChangedSpan[]? Inline { get; }
    public bool BlockStart { get; }
    /// <summary>The empty side of an aligned change; drawn hatched.</summary>
    public bool IsFiller { get; }
    /// <summary>For collapsed-context notes: unchanged lines skipped between hunks.</summary>
    public int HiddenLines { get; }
    /// <summary>Printable ASCII only, so a monospace font gives every character the same advance.</summary>
    public bool IsAscii { get; }

    public bool IsChange => Kind is PatchLineKind.Added or PatchLineKind.Removed;
    public bool IsNote => SourceIndex < 0 && !IsFiller;

    internal DiffRow With(ChangedSpan[]? inline, bool blockStart) =>
        new(Text, Kind, OldLine, NewLine, SourceIndex, inline, blockStart, IsFiller, HiddenLines);

    internal static readonly DiffRow Filler = new("", PatchLineKind.Plain, 0, 0, -1, isFiller: true);

    private static bool IsPrintableAscii(string text)
    {
        foreach (var c in text)
            if (c is < ' ' or > '~')
                return false;
        return true;
    }
}

/// <summary>
/// A comparison built off the UI thread. Rows are appended while the patch streams, so the view can draw
/// the first lines before the rest arrives. Split panes (<see cref="Before"/>/<see cref="After"/>) are
/// aligned row for row; <see cref="Unified"/> lists removed lines before added lines per change block.
/// </summary>
public sealed class ComparisonDocument
{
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

    public int Additions { get; internal set; }
    public int Removals { get; internal set; }
    public int MaxColumns { get; internal set; }
    public int MaxLineNumber { get; internal set; }
    public string? Message { get; internal set; }
    public string? Error { get; internal set; }
    public long EstimatedBytes { get; internal set; }
    public ComparisonStatus Status => _status;
    public bool IsComplete => _status == ComparisonStatus.Complete;
    public double BuildMilliseconds { get; internal set; }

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
}
