using System.Runtime.CompilerServices;
using System.Text;
using GitWorktreeClient.Core;

namespace GitWorktreeClient.Workspace.Comparison;

/// <summary>One aligned row: a removed and/or added line, a context line (Before == After), or a note.</summary>
/// <remarks>Ported from the R32 WPF client (DiffAlignment.cs). <see cref="HiddenLines"/> is new: the number of
/// unchanged new-side lines a hunk gap skips, so the collapsed band can show a count. <see cref="BeforeNoNewline"/> and
/// <see cref="AfterNoNewline"/> are new too: Git's "\ No newline at end of file" marker after a changed line becomes a
/// flag on that side's line instead of a separate note row (an unchanged last line without one is not marked).</remarks>
public sealed record AlignedDiffRow(PatchLine? Before = null, PatchLine? After = null,
    bool BlockStart = false, string? Note = null, string? Message = null, int HiddenLines = 0, string? HeaderLine = null,
    bool BeforeNoNewline = false, bool AfterNoNewline = false);

public static class DiffAlignment
{
    public static async IAsyncEnumerable<AlignedDiffRow> ReadAsync(IAsyncEnumerable<PatchLine> patch,
        [EnumeratorCancellation] CancellationToken token = default)
    {
        using var removed = new RemovedLines();
        var inRun = false;
        var adding = false;
        var blockStart = false;
        var hasCode = false;
        var lastNewLine = 0;
        // The old side's last line when it has no line terminator (only one line per file can lack one).
        int? oldWithoutNewline = null;

        await foreach (var (line, noNewline) in WithEndMarks(patch, token).ConfigureAwait(false))
        {
            if (line.Kind is PatchLineKind.Added or PatchLineKind.Removed)
            {
                if (line.Kind == PatchLineKind.Removed && adding)
                    foreach (var row in FinishRun()) yield return row;

                if (!inRun)
                    inRun = blockStart = true;
                if (line.Kind == PatchLineKind.Removed)
                {
                    if (noNewline)
                        oldWithoutNewline = line.OldLine;
                    removed.Add(line);
                }
                else
                {
                    adding = true;
                    hasCode = true;
                    lastNewLine = line.NewLine ?? lastNewLine;
                    var before = removed.Take();
                    yield return new AlignedDiffRow(before, line, blockStart, BeforeNoNewline: LacksNewline(before),
                        AfterNoNewline: noNewline);
                    blockStart = false;
                }
                continue;
            }

            foreach (var row in FinishRun()) yield return row;
            switch (line.Kind)
            {
                case PatchLineKind.Context:
                    hasCode = true;
                    lastNewLine = line.NewLine ?? lastNewLine;
                    yield return new AlignedDiffRow(line, line);
                    break;
                case PatchLineKind.Hunk when hasCode:
                    var hidden = HunkNewStart(line.Text) is { } start && start > lastNewLine + 1 ? start - lastNewLine - 1 : 0;
                    yield return new AlignedDiffRow(Note: "… unchanged lines …", HiddenLines: hidden);
                    break;
                case PatchLineKind.Header:
                    var message = line.Text switch
                    {
                        "GIT binary patch" => "Binary file changed",
                        var text when text.StartsWith("Binary files ", StringComparison.Ordinal) => "Binary file changed",
                        var text when text.StartsWith("rename from ", StringComparison.Ordinal) => "File renamed",
                        var text when text.StartsWith("old mode ", StringComparison.Ordinal) => "File permissions changed",
                        _ => null
                    };
                    // Every header line goes to the builder (modes, renames, submodules); the message keeps R32's text.
                    yield return new AlignedDiffRow(Message: message, HeaderLine: line.Text);
                    break;
            }
        }

        foreach (var row in FinishRun()) yield return row;

        IEnumerable<AlignedDiffRow> FinishRun()
        {
            if (!inRun)
                yield break;
            while (removed.Take() is { } line)
            {
                token.ThrowIfCancellationRequested();
                hasCode = true;
                yield return new AlignedDiffRow(line, BlockStart: blockStart, BeforeNoNewline: LacksNewline(line));
                blockStart = false;
            }
            inRun = adding = false;
        }

        bool LacksNewline(PatchLine? before) => before != null && oldWithoutNewline is { } number && before.OldLine == number;
    }

    /// <summary>
    /// The patch lines without Git's "\ No newline at end of file" markers, each paired with whether such a marker
    /// followed it (the line it follows has no line terminator). Git can put the marker between the removed and added
    /// sides of one edit, so the flag travels with the line rather than as a row of its own.
    /// </summary>
    private static async IAsyncEnumerable<(PatchLine Line, bool NoNewline)> WithEndMarks(IAsyncEnumerable<PatchLine> patch,
        [EnumeratorCancellation] CancellationToken token)
    {
        PatchLine? pending = null;
        await foreach (var line in patch.WithCancellation(token).ConfigureAwait(false))
        {
            if (IsNoNewlineMarker(line))
            {
                if (pending != null)
                    yield return (pending, true);
                pending = null;
                continue;
            }
            if (pending != null)
                yield return (pending, false);
            pending = line;
        }
        if (pending != null)
            yield return (pending, false);
    }

    /// <summary>"\ No newline at end of file" (the text after the backslash is Git's, unlocalized).</summary>
    internal static bool IsNoNewlineMarker(PatchLine line) =>
        line.Kind is PatchLineKind.Plain && line.Text.StartsWith("\\ ", StringComparison.Ordinal);

    internal static int? HunkNewStart(string header)
    {
        // "@@ -a,b +c,d @@"
        var plus = header.IndexOf(" +", StringComparison.Ordinal);
        if (plus < 0)
            return null;
        var start = plus + 2;
        var end = start;
        while (end < header.Length && char.IsAsciiDigit(header[end]))
            end++;
        return end > start && int.TryParse(header.AsSpan(start, end - start), out var value) ? value : null;
    }

    // Git sends the deleted side of an edit before its additions. Spill large runs to disk
    // so the display can pair both sides without holding an entire replacement in memory.
    private sealed class RemovedLines : IDisposable
    {
        private const int MemoryRows = 512;
        private readonly Queue<PatchLine> _memory = new();
        private FileStream? _file;
        private BinaryWriter? _writer;
        private BinaryReader? _reader;
        private int _spooled;

        public void Add(PatchLine line)
        {
            if (_file == null && _memory.Count < MemoryRows)
            {
                _memory.Enqueue(line);
                return;
            }

            if (_file == null)
            {
                var name = Path.Combine(Path.GetTempPath(), $"GitWorktreeClient-{Guid.NewGuid():N}.diff");
                _file = new FileStream(name, FileMode.CreateNew, FileAccess.ReadWrite, FileShare.None, 64 * 1024,
                    FileOptions.DeleteOnClose | FileOptions.SequentialScan);
                _writer = new BinaryWriter(_file, Encoding.UTF8, leaveOpen: true);
            }

            _writer!.Write(line.Text);
            _writer.Write(line.OldLine ?? 0);
            _spooled++;
        }

        public PatchLine? Take()
        {
            if (_memory.TryDequeue(out var line))
                return line;
            if (_spooled == 0)
                return null;

            if (_reader == null)
            {
                _writer!.Dispose();
                _writer = null;
                _file!.Position = 0;
                _reader = new BinaryReader(_file, Encoding.UTF8, leaveOpen: true);
            }
            var text = _reader.ReadString();
            var oldLine = _reader.ReadInt32();
            if (--_spooled == 0)
                CloseFile();
            return new PatchLine(text, PatchLineKind.Removed, oldLine == 0 ? null : oldLine);
        }

        private void CloseFile()
        {
            _writer?.Dispose();
            _reader?.Dispose();
            _file?.Dispose();
            _writer = null;
            _reader = null;
            _file = null;
        }

        public void Dispose() => CloseFile();
    }
}
