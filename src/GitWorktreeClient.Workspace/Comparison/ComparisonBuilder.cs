using System.Buffers;
using System.Diagnostics;
using System.Text;
using GitWorktreeClient.Core;

namespace GitWorktreeClient.Workspace.Comparison;

/// <summary>
/// Turns the aligned row stream into display rows. Incremental port of R32's VisualDiffPage.FromAligned:
/// same pairing, block starts, unified ordering and intra-line differences, appended as rows arrive.
/// </summary>
public static class ComparisonBuilder
{
    public const int TabSize = 4;

    public static async Task BuildAsync(IAsyncEnumerable<PatchLine> patch, ComparisonDocument document,
        CancellationToken token)
    {
        var started = Stopwatch.GetTimestamp();
        var state = new State(document);
        try
        {
            await foreach (var row in DiffAlignment.ReadAsync(patch, token).ConfigureAwait(false))
            {
                state.Add(row);
                document.Publish(force: false);
            }
            state.FlushUnifiedRun();
            document.BuildMilliseconds = Stopwatch.GetElapsedTime(started).TotalMilliseconds;
            document.Finish(ComparisonStatus.Complete);
        }
        catch (ComparisonTooLargeException)
        {
            // Leaving the loop disposes the patch stream, which stops Git.
            document.BuildMilliseconds = Stopwatch.GetElapsedTime(started).TotalMilliseconds;
            document.Finish(ComparisonStatus.TooLarge);
        }
        catch (OperationCanceledException)
        {
            document.Finish(ComparisonStatus.Canceled);
            throw;
        }
        catch (Exception ex) when (ex is GitException or IOException or InvalidOperationException or ArgumentException)
        {
            document.Finish(ComparisonStatus.Failed, ex.Message);
        }
    }

    /// <summary>Synchronous build for tests and small in-memory patches.</summary>
    public static ComparisonDocument Build(IEnumerable<PatchLine> patch, ComparisonKey? key = null, DiffRequest? request = null,
        int? rowLimit = null)
    {
        var document = new ComparisonDocument(key ?? ComparisonKey.ForTest(), request ?? new DiffRequest(".", "file", null, DiffKind.Worktree))
        {
            RowLimit = rowLimit ?? ComparisonDocument.SourceRowLimit
        };
        BuildAsync(patch.AsAsync(), document, CancellationToken.None).GetAwaiter().GetResult();
        return document;
    }

    private sealed class State(ComparisonDocument document)
    {
        private readonly List<DiffRow> _unifiedBefore = [];
        private readonly List<DiffRow> _unifiedAfter = [];
        private bool _inRun;

        public void Add(AlignedDiffRow row)
        {
            if (row.HeaderLine != null)
                document.Header.Apply(row.HeaderLine);
            if (row.Message != null)
                document.Message ??= row.Message;
            if (row.HeaderLine != null || row.Message != null)
                return;

            if (row.Note != null)
            {
                FlushUnifiedRun();
                var text = row.HiddenLines > 0
                    ? $"{row.HiddenLines:N0} unchanged line{(row.HiddenLines == 1 ? "" : "s")}"
                    : row.Note;
                AddBoth(new DiffRow(text, PatchLineKind.Hunk, 0, 0, -1, hiddenLines: row.HiddenLines));
                return;
            }

            if (row.Before is { Kind: PatchLineKind.Context } context)
            {
                FlushUnifiedRun();
                var (contextText, contextCr) = Expand(context.Text);
                AddBoth(Record(context, contextText, contextCr, null));
                return;
            }

            if (row.BlockStart)
                FlushUnifiedRun();
            var blockStart = !_inRun;
            _inRun = true;
            // One row object per line, shared by the split and unified lists (block starts are kept
            // in SplitBlocks/UnifiedBlocks), so a large patch allocates as little as possible.
            var (oldText, oldCr) = row.Before is { } old ? Expand(old.Text) : ("", false);
            var (newText, newCr) = row.After is { } added ? Expand(added.Text) : ("", false);
            ChangedSpan[]? oldSpans = null, newSpans = null;
            var paired = row.Before is { Kind: PatchLineKind.Removed } && row.After is { Kind: PatchLineKind.Added };
            if (paired)
                (oldSpans, newSpans) = InlineDifference(oldText, newText);
            var oldRow = row.Before is { } before ? Record(before, oldText, oldCr, oldSpans) : DiffRow.Filler;
            var newRow = row.After is { } after ? Record(after, newText, newCr, newSpans) : DiffRow.Filler;
            if (paired && string.Equals(oldText, newText, StringComparison.Ordinal))
            {
                // The shown text is identical: only the line ending (or tabs versus spaces) differs. Say which.
                var note = !string.Equals(row.Before!.Text.AsSpan(1).TrimEnd('\r').ToString(), row.After!.Text.AsSpan(1).TrimEnd('\r').ToString(),
                        StringComparison.Ordinal) ? "tabs ⇄ spaces"
                    : oldCr != newCr ? (newCr ? "LF → CRLF" : "CRLF → LF")
                    : "line ending";
                oldRow.MarkInvisibleChange(note);
                newRow.MarkInvisibleChange(note);
            }

            document.Before.Add(oldRow);
            document.After.Add(newRow);
            if (blockStart)
                document.SplitBlocks.Add(document.Before.Count - 1);
            if (oldRow.IsChange)
            {
                _unifiedBefore.Add(oldRow);
                document.Removals++;
            }
            if (newRow.IsChange)
            {
                _unifiedAfter.Add(newRow);
                document.Additions++;
            }
        }

        private DiffRow Record(PatchLine line, string text, bool carriageReturn, ChangedSpan[]? inline)
        {
            var index = document.Sources.Count;
            if (index >= document.RowLimit || document.EstimatedBytes > ComparisonDocument.MaxEstimatedBytes)
                throw new ComparisonTooLargeException();
            var row = new DiffRow(text, line.Kind, line.OldLine ?? 0, line.NewLine ?? 0, index, inline, carriageReturn: carriageReturn);
            document.Sources.Add(row);
            document.OldPosition.Add(row.OldLine > 0 ? document.OldSide.Count : -1);
            if (row.OldLine > 0)
                document.OldSide.Add(index);
            document.NewPosition.Add(row.NewLine > 0 ? document.NewSide.Count : -1);
            if (row.NewLine > 0)
                document.NewSide.Add(index);
            if (row.Columns > document.MaxColumns)
                document.MaxColumns = row.Columns;
            var number = Math.Max(row.OldLine, row.NewLine);
            if (number > document.MaxLineNumber)
                document.MaxLineNumber = number;
            document.EstimatedBytes += 120 + text.Length * 2L;
            return row;
        }

        private void AddBoth(DiffRow line)
        {
            document.Before.Add(line);
            document.After.Add(line);
            document.Unified.Add(line);
            document.EstimatedBytes += 48;
        }

        public void FlushUnifiedRun()
        {
            if (!_inRun)
                return;

            if (_unifiedBefore.Count + _unifiedAfter.Count > 0)
                document.UnifiedBlocks.Add(document.Unified.Count);
            foreach (var row in _unifiedBefore)
                document.Unified.Add(row);
            foreach (var row in _unifiedAfter)
                document.Unified.Add(row);
            document.EstimatedBytes += 32L * (_unifiedBefore.Count + _unifiedAfter.Count);
            _unifiedBefore.Clear();
            _unifiedAfter.Clear();
            _inRun = false;
        }
    }

    /// <summary>
    /// Drops the patch marker and a trailing CR (CRLF files), and expands tabs to fixed stops so columns are uniform.
    /// </summary>
    internal static (string Text, bool CarriageReturn) Expand(string patchText)
    {
        if (patchText.Length <= 1)
            return ("", false);
        var body = patchText.AsSpan(1);
        var carriageReturn = body.Length > 0 && body[^1] == '\r';
        if (carriageReturn)
            body = body[..^1];
        return (ExpandTabs(body), carriageReturn);
    }

    /// <summary>Tabs to 4-column stops (the same expansion the rows use, for syntax sources).</summary>
    public static string ExpandTabs(ReadOnlySpan<char> body)
    {
        if (body.IndexOf('\t') < 0)
            return body.ToString();
        var builder = new StringBuilder(body.Length + 16);
        foreach (var c in body)
        {
            if (c == '\t')
                builder.Append(' ', TabSize - builder.Length % TabSize);
            else
                builder.Append(c);
        }
        return builder.ToString();
    }

    /// <summary>R32's intra-line difference: common prefix/suffix, then an LCS over the middle when small.</summary>
    public static (ChangedSpan[] Before, ChangedSpan[] After) InlineDifference(string before, string after)
    {
        var prefix = 0;
        while (prefix < before.Length && prefix < after.Length && before[prefix] == after[prefix])
            prefix++;

        var beforeEnd = before.Length;
        var afterEnd = after.Length;
        while (beforeEnd > prefix && afterEnd > prefix && before[beforeEnd - 1] == after[afterEnd - 1])
        {
            beforeEnd--;
            afterEnd--;
        }
        var n = beforeEnd - prefix;
        var m = afterEnd - prefix;
        if (n == 0 || m == 0 || (long)n * m > 16_384)
            return (n == 0 ? [] : [new ChangedSpan(prefix, n)], m == 0 ? [] : [new ChangedSpan(prefix, m)]);

        // The table and flags come from the shared pool: a 60,000-line rewrite pairs 30,000 lines, and a fresh table per
        // pair (up to 64 KB) was most of the build's allocation and the GC pauses it caused on the UI thread.
        var width = m + 1;
        var cells = (n + 1) * width;
        var lcs = ArrayPool<int>.Shared.Rent(cells);
        var flags = ArrayPool<bool>.Shared.Rent(n + m);
        try
        {
            Array.Clear(lcs, n * width, width);
            for (var i = n - 1; i >= 0; i--)
            {
                var row = i * width;
                var below = row + width;
                lcs[row + m] = 0;
                var c = before[prefix + i];
                for (var j = m - 1; j >= 0; j--)
                    lcs[row + j] = c == after[prefix + j]
                        ? lcs[below + j + 1] + 1 : Math.Max(lcs[below + j], lcs[row + j + 1]);
            }

            var unchangedBefore = flags.AsSpan(0, n);
            var unchangedAfter = flags.AsSpan(n, m);
            unchangedBefore.Clear();
            unchangedAfter.Clear();
            var a = 0;
            var b = 0;
            while (a < n && b < m)
            {
                if (before[prefix + a] == after[prefix + b])
                {
                    unchangedBefore[a++] = true;
                    unchangedAfter[b++] = true;
                }
                else if (lcs[(a + 1) * width + b] >= lcs[a * width + b + 1]) a++;
                else b++;
            }
            return (ToSpans(unchangedBefore, prefix), ToSpans(unchangedAfter, prefix));
        }
        finally
        {
            ArrayPool<int>.Shared.Return(lcs);
            ArrayPool<bool>.Shared.Return(flags);
        }
    }

    private static ChangedSpan[] ToSpans(ReadOnlySpan<bool> unchanged, int prefix)
    {
        var count = 0;
        for (var index = 0; index < unchanged.Length;)
        {
            if (unchanged[index++])
                continue;
            count++;
            while (index < unchanged.Length && !unchanged[index]) index++;
        }
        if (count == 0)
            return [];
        var spans = new ChangedSpan[count];
        count = 0;
        for (var index = 0; index < unchanged.Length;)
        {
            if (unchanged[index])
            {
                index++;
                continue;
            }
            var start = index;
            while (index < unchanged.Length && !unchanged[index]) index++;
            spans[count++] = new ChangedSpan(prefix + start, index - start);
        }
        return spans;
    }
}

internal static class AsyncEnumerableExtensions
{
    public static async IAsyncEnumerable<T> AsAsync<T>(this IEnumerable<T> source)
    {
        foreach (var item in source)
            yield return item;
        await Task.CompletedTask.ConfigureAwait(false);
    }
}
