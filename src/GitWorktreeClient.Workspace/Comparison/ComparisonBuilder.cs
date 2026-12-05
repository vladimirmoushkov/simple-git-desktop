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
    public static ComparisonDocument Build(IEnumerable<PatchLine> patch, ComparisonKey? key = null, DiffRequest? request = null)
    {
        var document = new ComparisonDocument(key ?? ComparisonKey.ForTest(), request ?? new DiffRequest(".", "file", null, DiffKind.Worktree));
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
            if (row.Message != null)
            {
                document.Message ??= row.Message;
                return;
            }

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
                AddBoth(Record(context, Expand(context.Text), null));
                return;
            }

            if (row.BlockStart)
                FlushUnifiedRun();
            var blockStart = !_inRun;
            _inRun = true;
            // One row object per line, shared by the split and unified lists (block starts are kept
            // in SplitBlocks/UnifiedBlocks), so a large patch allocates as little as possible.
            var oldText = row.Before is { } old ? Expand(old.Text) : null;
            var newText = row.After is { } added ? Expand(added.Text) : null;
            ChangedSpan[]? oldSpans = null, newSpans = null;
            if (row.Before is { Kind: PatchLineKind.Removed } && row.After is { Kind: PatchLineKind.Added })
                (oldSpans, newSpans) = InlineDifference(oldText!, newText!);
            var oldRow = row.Before is { } before ? Record(before, oldText!, oldSpans) : DiffRow.Filler;
            var newRow = row.After is { } after ? Record(after, newText!, newSpans) : DiffRow.Filler;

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

        private DiffRow Record(PatchLine line, string text, ChangedSpan[]? inline)
        {
            var index = document.Sources.Count;
            var row = new DiffRow(text, line.Kind, line.OldLine ?? 0, line.NewLine ?? 0, index, inline);
            document.Sources.Add(row);
            document.OldPosition.Add(row.OldLine > 0 ? document.OldSide.Count : -1);
            if (row.OldLine > 0)
                document.OldSide.Add(index);
            document.NewPosition.Add(row.NewLine > 0 ? document.NewSide.Count : -1);
            if (row.NewLine > 0)
                document.NewSide.Add(index);
            if (text.Length > document.MaxColumns)
                document.MaxColumns = text.Length;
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

    /// <summary>Drops the patch marker and expands tabs to fixed stops so columns are uniform.</summary>
    internal static string Expand(string patchText)
    {
        if (patchText.Length <= 1)
            return "";
        var body = patchText.AsSpan(1);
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

        var lcs = new int[n + 1, m + 1];
        for (var i = n - 1; i >= 0; i--)
            for (var j = m - 1; j >= 0; j--)
                lcs[i, j] = before[prefix + i] == after[prefix + j]
                    ? lcs[i + 1, j + 1] + 1 : Math.Max(lcs[i + 1, j], lcs[i, j + 1]);

        var unchangedBefore = new bool[n];
        var unchangedAfter = new bool[m];
        var a = 0;
        var b = 0;
        while (a < n && b < m)
        {
            if (before[prefix + a] == after[prefix + b])
            {
                unchangedBefore[a++] = true;
                unchangedAfter[b++] = true;
            }
            else if (lcs[a + 1, b] >= lcs[a, b + 1]) a++;
            else b++;
        }
        return (ToSpans(unchangedBefore, prefix), ToSpans(unchangedAfter, prefix));
    }

    private static ChangedSpan[] ToSpans(bool[] unchanged, int prefix)
    {
        var spans = new List<ChangedSpan>();
        for (var index = 0; index < unchanged.Length;)
        {
            if (unchanged[index])
            {
                index++;
                continue;
            }
            var start = index;
            while (index < unchanged.Length && !unchanged[index]) index++;
            spans.Add(new ChangedSpan(prefix + start, index - start));
        }
        return spans.ToArray();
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
