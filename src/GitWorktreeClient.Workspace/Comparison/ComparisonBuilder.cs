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

    /// <summary>The tag on a changed last line that has no line terminator on its side (Git's own wording).</summary>
    public const string NoNewlineNote = "No newline at end of file";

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
            // A symbolic link's target never ends in a line terminator: saying so on every retarget is noise (QA Linux D6).
            if (document.Header.IsSymlink)
                row = row with { BeforeNoNewline = false, AfterNoNewline = false };
            if (paired && string.Equals(oldText, newText, StringComparison.Ordinal))
            {
                // The shown text is identical: only the line ending (or tabs versus spaces) differs. Say which. A line
                // that lost or gained its terminator says so on the side without one (PARITY §8), not "CRLF → LF".
                if (row.BeforeNoNewline != row.AfterNoNewline)
                    (row.BeforeNoNewline ? oldRow : newRow).MarkInvisibleChange(NoNewlineNote);
                else
                {
                    var note = !string.Equals(row.Before!.Text.AsSpan(1).TrimEnd('\r').ToString(), row.After!.Text.AsSpan(1).TrimEnd('\r').ToString(),
                            StringComparison.Ordinal) ? "tabs ⇄ spaces"
                        : oldCr != newCr ? (newCr ? "LF → CRLF" : "CRLF → LF")
                        : "line ending";
                    oldRow.MarkInvisibleChange(note);
                    newRow.MarkInvisibleChange(note);
                }
            }
            // A changed last line without a terminator carries the note on its side, beside any marked words.
            if (row.BeforeNoNewline && row.Before != null && oldRow.InvisibleChange == null)
                oldRow.MarkMissingNewline(NoNewlineNote);
            if (row.AfterNoNewline && row.After != null && newRow.InvisibleChange == null)
                newRow.MarkMissingNewline(NoNewlineNote);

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

    /// <summary>The share of a line's words and symbols that must be unchanged for its changes to be marked.</summary>
    public const double InlineSimilarity = 0.3;

    [ThreadStatic] private static List<ChangedSpan>? _spansBefore;
    [ThreadStatic] private static List<ChangedSpan>? _spansAfter;

    /// <summary>
    /// The changed parts of a replaced line, in whole words: "attempt" → "attempts" marks both words, never a
    /// single letter. Lines that share less than <paramref name="minimumSimilarity"/> of their text get no
    /// marks at all: the row tint already says the line was rewritten, and scattered marks on chance matches
    /// (a bracket, a semicolon) only add noise. A pure insertion or deletion inside a line is always marked.
    /// </summary>
    public static (ChangedSpan[] Before, ChangedSpan[] After) InlineDifference(string before, string after,
        double minimumSimilarity = InlineSimilarity)
    {
        var prefix = 0;
        var shorter = Math.Min(before.Length, after.Length);
        while (prefix < shorter && before[prefix] == after[prefix])
            prefix++;

        var beforeEnd = before.Length;
        var afterEnd = after.Length;
        while (beforeEnd > prefix && afterEnd > prefix && before[beforeEnd - 1] == after[afterEnd - 1])
        {
            beforeEnd--;
            afterEnd--;
        }
        if (beforeEnd == prefix && afterEnd == prefix)
            return ([], []);

        // Move both cuts outward to word boundaries so a mark never starts or ends inside a word.
        if (prefix > 0 && IsWord(before[prefix - 1]) &&
            (prefix < before.Length && IsWord(before[prefix]) || prefix < after.Length && IsWord(after[prefix])))
        {
            while (prefix > 0 && IsWord(before[prefix - 1]))
                prefix--;
        }
        if (beforeEnd < before.Length && IsWord(before[beforeEnd]) &&
            (beforeEnd > prefix && IsWord(before[beforeEnd - 1]) || afterEnd > prefix && IsWord(after[afterEnd - 1])))
        {
            while (beforeEnd < before.Length && IsWord(before[beforeEnd]))
            {
                beforeEnd++;
                afterEnd++;
            }
        }

        var n = beforeEnd - prefix;
        var m = afterEnd - prefix;
        if (n == 0 || m == 0)
            return (n == 0 ? [] : [new ChangedSpan(prefix, n)], m == 0 ? [] : [new ChangedSpan(prefix, m)]);

        var beforeMiddle = before.AsSpan(prefix, n);
        var afterMiddle = after.AsSpan(prefix, m);
        // Similarity counts words and symbols, not characters: one long name replaced in an otherwise unchanged
        // line is still the same line.
        var shared = Solid(before.AsSpan(0, prefix)) + Solid(before.AsSpan(beforeEnd));
        var longest = shared + Math.Max(Solid(beforeMiddle), Solid(afterMiddle));

        var beforeStarts = ArrayPool<int>.Shared.Rent(n + 1);
        var afterStarts = ArrayPool<int>.Shared.Rent(m + 1);
        int[]? lcs = null;
        var beforeSpans = _spansBefore ??= [];
        var afterSpans = _spansAfter ??= [];
        beforeSpans.Clear();
        afterSpans.Clear();
        try
        {
            var beforeCount = Tokenize(beforeMiddle, beforeStarts);
            var afterCount = Tokenize(afterMiddle, afterStarts);
            if ((long)beforeCount * afterCount > 16_384)
            {
                // Too many words to align cheaply: the whole middle is one change.
                beforeSpans.Add(new ChangedSpan(prefix, n));
                afterSpans.Add(new ChangedSpan(prefix, m));
            }
            else
            {
                // The table comes from the shared pool: a 60,000-line rewrite pairs 30,000 lines, and a fresh table
                // per pair was most of the build's allocation and the GC pauses it caused.
                var width = afterCount + 1;
                lcs = ArrayPool<int>.Shared.Rent((beforeCount + 1) * width);
                Array.Clear(lcs, beforeCount * width, width);
                for (var i = beforeCount - 1; i >= 0; i--)
                {
                    var row = i * width;
                    var below = row + width;
                    lcs[row + afterCount] = 0;
                    var token = beforeMiddle[beforeStarts[i]..beforeStarts[i + 1]];
                    for (var j = afterCount - 1; j >= 0; j--)
                        lcs[row + j] = token.SequenceEqual(afterMiddle[afterStarts[j]..afterStarts[j + 1]])
                            ? lcs[below + j + 1] + 1 : Math.Max(lcs[below + j], lcs[row + j + 1]);
                }

                var a = 0;
                var b = 0;
                while (a < beforeCount || b < afterCount)
                {
                    var a0 = a;
                    var b0 = b;
                    while (a < beforeCount && b < afterCount && !Same(a, b, beforeMiddle, afterMiddle))
                    {
                        if (lcs[(a + 1) * width + b] >= lcs[a * width + b + 1]) a++;
                        else b++;
                    }
                    if (a == beforeCount || b == afterCount)
                    {
                        a = beforeCount;
                        b = afterCount;
                    }
                    shared += AddChange(before, after, prefix, beforeStarts, afterStarts, a0, a, b0, b, beforeSpans, afterSpans);
                    while (a < beforeCount && b < afterCount && Same(a, b, beforeMiddle, afterMiddle))
                    {
                        if (!char.IsWhiteSpace(beforeMiddle[beforeStarts[a]]))
                            shared++;
                        a++;
                        b++;
                    }
                }
            }

            if (longest > 0 && shared < minimumSimilarity * longest)
                return ([], []);
            return (beforeSpans.ToArray(), afterSpans.ToArray());
        }
        finally
        {
            ArrayPool<int>.Shared.Return(beforeStarts);
            ArrayPool<int>.Shared.Return(afterStarts);
            if (lcs != null)
                ArrayPool<int>.Shared.Return(lcs);
        }

        bool Same(int a, int b, ReadOnlySpan<char> left, ReadOnlySpan<char> right) =>
            left[beforeStarts[a]..beforeStarts[a + 1]].SequenceEqual(right[afterStarts[b]..afterStarts[b + 1]]);
    }

    /// <summary>
    /// One replaced stretch: token ranges [a0, a1) before and [b0, b1) after, added as character spans.
    /// Returns 1 when the two sides still share part of a word inside it, else 0.
    /// </summary>
    private static int AddChange(string before, string after, int prefix, int[] beforeStarts, int[] afterStarts,
        int a0, int a1, int b0, int b1, List<ChangedSpan> beforeSpans, List<ChangedSpan> afterSpans)
    {
        var beforeFrom = prefix + beforeStarts[a0];
        var beforeTo = prefix + beforeStarts[a1];
        var afterFrom = prefix + afterStarts[b0];
        var afterTo = prefix + afterStarts[b1];
        var kept = 0;
        // One long word replaced by one long word that is mostly the same ("ReadSettingsAsync" → "ReadSettings2Async"):
        // mark only the part that differs.
        if (a1 - a0 == 1 && b1 - b0 == 1)
        {
            var left = before.AsSpan(beforeFrom, beforeTo - beforeFrom);
            var right = after.AsSpan(afterFrom, afterTo - afterFrom);
            var least = Math.Min(left.Length, right.Length);
            if (least >= 8)
            {
                var head = left.CommonPrefixLength(right);
                var tail = 0;
                while (tail < least - head && left[^(tail + 1)] == right[^(tail + 1)])
                    tail++;
                if ((head + tail) * 10 >= least * 6 &&
                    !SplitsPair(left, head, tail) && !SplitsPair(right, head, tail))
                {
                    beforeFrom += head;
                    beforeTo -= tail;
                    afterFrom += head;
                    afterTo -= tail;
                    kept = 1;
                }
            }
        }
        Append(beforeSpans, before, beforeFrom, beforeTo);
        Append(afterSpans, after, afterFrom, afterTo);
        return kept;
    }

    /// <summary>Trimming <paramref name="head"/> and <paramref name="tail"/> characters would cut a surrogate pair or a combining sequence.</summary>
    private static bool SplitsPair(ReadOnlySpan<char> word, int head, int tail)
    {
        static bool Joins(char c) => char.IsLowSurrogate(c) || c > 0x2FF && !char.IsLetterOrDigit(c);
        return head > 0 && head < word.Length && Joins(word[head]) || tail > 0 && tail < word.Length && Joins(word[^tail]);
    }

    /// <summary>Adds [from, to), joining it to the previous span when only blanks lie between them.</summary>
    private static void Append(List<ChangedSpan> spans, string text, int from, int to)
    {
        if (to <= from)
            return;
        if (spans.Count > 0)
        {
            var last = spans[^1];
            var gap = text.AsSpan(last.Start + last.Length, from - last.Start - last.Length);
            if (gap.IsWhiteSpace())
            {
                spans[^1] = new ChangedSpan(last.Start, to - last.Start);
                return;
            }
        }
        spans.Add(new ChangedSpan(from, to - from));
    }

    /// <summary>Splits into words (letters, digits, underscore, and anything that must stay attached) and single other characters.</summary>
    private static int Tokenize(ReadOnlySpan<char> text, Span<int> starts)
    {
        var count = 0;
        for (var index = 0; index < text.Length;)
        {
            starts[count++] = index;
            if (!IsWord(text[index++]))
                continue;
            while (index < text.Length && IsWord(text[index]))
                index++;
        }
        starts[count] = text.Length;
        return count;
    }

    /// <summary>Part of a word. Surrogates, combining marks and joiners count, so a mark never splits a character.</summary>
    private static bool IsWord(char c)
    {
        if (c < 0x80)
            return c is >= 'a' and <= 'z' or >= 'A' and <= 'Z' or >= '0' and <= '9' or '_';
        return char.IsLetterOrDigit(c) || char.IsSurrogate(c) || char.GetUnicodeCategory(c) is
            System.Globalization.UnicodeCategory.NonSpacingMark or System.Globalization.UnicodeCategory.SpacingCombiningMark or
            System.Globalization.UnicodeCategory.EnclosingMark or System.Globalization.UnicodeCategory.Format;
    }

    /// <summary>The number of words and symbols (blanks do not count).</summary>
    private static int Solid(ReadOnlySpan<char> text)
    {
        var count = 0;
        for (var index = 0; index < text.Length;)
        {
            var c = text[index++];
            if (IsWord(c))
            {
                count++;
                while (index < text.Length && IsWord(text[index]))
                    index++;
            }
            else if (c != ' ' && !char.IsWhiteSpace(c))
                count++;
        }
        return count;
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
