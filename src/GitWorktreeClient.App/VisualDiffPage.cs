using GitWorktreeClient.Core;

namespace GitWorktreeClient.App;

internal readonly record struct ChangedSpan(int Start, int Length);

internal sealed record DiffRow(string Text, PatchLineKind Kind, int? Before, int? After, int SourceIndex,
    IReadOnlyList<ChangedSpan>? Inline = null, bool BlockStart = false)
{
    public bool IsChange => Kind is PatchLineKind.Added or PatchLineKind.Removed;
}

internal sealed record VisualDiffPage(IReadOnlyList<DiffRow> Before, IReadOnlyList<DiffRow> After,
    IReadOnlyList<DiffRow> Unified, IReadOnlyList<PatchLine> SyntaxLines, string? Message)
{
    private static readonly DiffRow Blank = new("", PatchLineKind.Plain, null, null, -1);

    public static VisualDiffPage FromAligned(IReadOnlyList<AlignedDiffRow> rows, CancellationToken token)
    {
        var before = new List<DiffRow>(rows.Count);
        var after = new List<DiffRow>(rows.Count);
        var unified = new List<DiffRow>(rows.Count);
        var syntax = new List<PatchLine>(rows.Count);
        var unifiedBefore = new List<DiffRow>();
        var unifiedAfter = new List<DiffRow>();
        var inRun = false;
        string? message = null;
        foreach (var row in rows)
        {
            token.ThrowIfCancellationRequested();
            if (row.Message != null)
            {
                message ??= row.Message;
                continue;
            }

            if (row.Note != null)
            {
                FlushUnifiedRun();
                AddBoth(new DiffRow(row.Note, PatchLineKind.Hunk, null, null, -1));
                continue;
            }

            if (row.Before is { Kind: PatchLineKind.Context } context)
            {
                FlushUnifiedRun();
                AddBoth(Record(context));
                continue;
            }

            if (row.BlockStart)
                FlushUnifiedRun();
            var blockStart = !inRun;
            inRun = true;
            var oldRow = row.Before is { } old ? Record(old) : Blank;
            var newRow = row.After is { } added ? Record(added) : Blank;
            if (oldRow.IsChange && newRow.IsChange)
            {
                var (oldSpans, newSpans) = InlineDifference(oldRow.Text, newRow.Text);
                oldRow = oldRow with { Inline = oldSpans };
                newRow = newRow with { Inline = newSpans };
            }
            before.Add(oldRow with { BlockStart = blockStart });
            after.Add(newRow with { BlockStart = blockStart });
            if (oldRow.IsChange)
                unifiedBefore.Add(oldRow);
            if (newRow.IsChange)
                unifiedAfter.Add(newRow);
        }
        FlushUnifiedRun();

        return new VisualDiffPage(before, after, unified, syntax, message);

        DiffRow Record(PatchLine line)
        {
            var index = syntax.Count;
            syntax.Add(line);
            return new DiffRow(line.Text.Length > 0 ? line.Text[1..] : "", line.Kind, line.OldLine, line.NewLine, index);
        }

        void AddBoth(DiffRow line)
        {
            before.Add(line);
            after.Add(line);
            unified.Add(line);
        }

        void FlushUnifiedRun()
        {
            if (!inRun)
                return;
            if (unifiedBefore.Count > 0)
                unifiedBefore[0] = unifiedBefore[0] with { BlockStart = true };
            else if (unifiedAfter.Count > 0)
                unifiedAfter[0] = unifiedAfter[0] with { BlockStart = true };
            unified.AddRange(unifiedBefore);
            unified.AddRange(unifiedAfter);
            unifiedBefore.Clear();
            unifiedAfter.Clear();
            inRun = false;
        }
    }

    private static (ChangedSpan[] Before, ChangedSpan[] After) InlineDifference(string before, string after)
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

