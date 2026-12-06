using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Comparison;

namespace GitWorktreeClient.Workspace.Tests;

public sealed class ComparisonAlignmentTests
{
    private static PatchLine Header(string text) => new(text, PatchLineKind.Header);
    private static PatchLine Hunk(string text) => new(text, PatchLineKind.Hunk);
    private static PatchLine Context(string text, int old, int @new) => new(" " + text, PatchLineKind.Context, old, @new);
    private static PatchLine Removed(string text, int old) => new("-" + text, PatchLineKind.Removed, old);
    private static PatchLine Added(string text, int @new) => new("+" + text, PatchLineKind.Added, NewLine: @new);
    private static readonly PatchLine NoNewline = new("\\ No newline at end of file", PatchLineKind.Plain);

    [Fact]
    public void Replacement_pairs_removed_and_added_lines_on_the_same_split_row()
    {
        var document = ComparisonBuilder.Build(
        [
            Header("diff --git a/f b/f"), Hunk("@@ -1,3 +1,3 @@"),
            Context("a", 1, 1), Removed("value = 1", 2), Added("value = 2", 2), Context("c", 3, 3)
        ]);

        Assert.Equal(3, document.Before.Count);
        Assert.Equal(document.Before.Count, document.After.Count);
        Assert.Equal("value = 1", document.Before[1].Text);
        Assert.Equal("value = 2", document.After[1].Text);
        Assert.Equal(PatchLineKind.Removed, document.Before[1].Kind);
        Assert.Equal(PatchLineKind.Added, document.After[1].Kind);
        // Only the changed character is highlighted.
        Assert.Equal([new ChangedSpan(8, 1)], document.Before[1].Inline!);
        Assert.Equal([new ChangedSpan(8, 1)], document.After[1].Inline!);
        Assert.Equal([1], document.SplitBlocks);
        Assert.Equal(1, document.Additions);
        Assert.Equal(1, document.Removals);
        Assert.True(document.IsComplete);
    }

    [Fact]
    public void Unbalanced_change_gets_hatched_filler_on_the_shorter_side()
    {
        var document = ComparisonBuilder.Build(
        [
            Hunk("@@ -1,2 +1,4 @@"), Context("a", 1, 1), Removed("old", 2),
            Added("new 1", 2), Added("new 2", 3), Added("new 3", 4)
        ]);

        Assert.Equal(4, document.Before.Count);
        Assert.Equal(4, document.After.Count);
        Assert.False(document.Before[1].IsFiller);
        Assert.True(document.Before[2].IsFiller);
        Assert.True(document.Before[3].IsFiller);
        Assert.All(document.After.Skip(1), row => Assert.Equal(PatchLineKind.Added, row.Kind));
        // Inline spans only where a removed line is paired with an added one.
        Assert.NotNull(document.After[1].Inline!);
        Assert.Null(document.After[2].Inline);
    }

    [Fact]
    public void Unified_lists_removed_lines_before_added_lines_per_block()
    {
        var document = ComparisonBuilder.Build(
        [
            Hunk("@@ -1,3 +1,3 @@"), Context("a", 1, 1), Removed("b1", 2), Removed("b2", 3),
            Added("c1", 2), Added("c2", 3)
        ]);

        Assert.Equal(["a", "b1", "b2", "c1", "c2"], document.Unified.Select(row => row.Text));
        Assert.Equal([1], document.UnifiedBlocks);
        // Removed lines come first in Git's patch but pair row for row in the split view.
        Assert.Equal(["a", "b1", "b2"], document.Before.Select(row => row.Text));
        Assert.Equal(["a", "c1", "c2"], document.After.Select(row => row.Text));
    }

    [Fact]
    public void Hunk_gap_becomes_a_note_with_the_hidden_line_count()
    {
        var document = ComparisonBuilder.Build(
        [
            Hunk("@@ -1,2 +1,2 @@"), Context("a", 1, 1), Removed("b", 2), Added("B", 2),
            Hunk("@@ -20,2 +20,2 @@"), Removed("x", 20), Added("X", 20), Context("y", 21, 21)
        ]);

        var note = Assert.Single(document.Before, row => row.IsNote);
        Assert.Equal(17, note.HiddenLines);
        Assert.Equal("17 unchanged lines", note.Text);
        Assert.Same(note, document.After[document.Before.ToList().IndexOf(note)]);
        Assert.Equal(2, document.SplitBlocks.Count);
    }

    [Fact]
    public void Missing_newline_marker_tags_the_line_it_follows_instead_of_adding_a_row()
    {
        // Git puts the marker between the removed and added sides of one edit: the old side's last line has none.
        var document = ComparisonBuilder.Build(
        [
            Hunk("@@ -1 +1 @@"), Removed("a", 1), NoNewline, Added("b", 1)
        ]);

        Assert.Single(document.Before);
        Assert.Equal(ComparisonBuilder.NoNewlineNote, document.Before[0].InvisibleChange);
        Assert.Null(document.After[0].InvisibleChange);
        Assert.DoesNotContain(document.Before, row => row.IsNote);

        // CRLF → no terminator: the new side says so, not "CRLF → LF".
        var crlf = ComparisonBuilder.Build(
        [
            Hunk("@@ -1,2 +1,2 @@"), Context("keep\r", 1, 1), Removed("last\r", 2), Added("last", 2), NoNewline
        ]);
        Assert.Null(crlf.Before[1].InvisibleChange);
        Assert.Equal(ComparisonBuilder.NoNewlineNote, crlf.After[1].InvisibleChange);

        // An unchanged last line without a terminator on both sides shows nothing.
        var unchanged = ComparisonBuilder.Build(
        [
            Hunk("@@ -1,2 +1,2 @@"), Removed("first", 1), Added("changed", 1), Context("last", 2, 2),
            NoNewline
        ]);
        Assert.Equal(2, unchanged.Before.Count);
        Assert.All(unchanged.Before.Concat(unchanged.After), row => Assert.Null(row.InvisibleChange));
        Assert.DoesNotContain(unchanged.Unified, row => row.IsNote);
    }

    [Fact]
    public void Binary_patch_sets_the_message_without_rows()
    {
        var document = ComparisonBuilder.Build(
        [
            Header("diff --git a/img.png b/img.png"), Header("Binary files a/img.png and b/img.png differ")
        ]);

        Assert.Equal("Binary file changed", document.Message);
        Assert.Empty(document.Before);
    }

    [Fact]
    public void Tabs_expand_to_four_column_stops_and_ascii_is_detected()
    {
        var document = ComparisonBuilder.Build([Hunk("@@ -1 +1 @@"), Removed("\tx", 1), Added("ab\ty", 1)]);

        Assert.Equal("    x", document.Before[0].Text);
        Assert.Equal("ab  y", document.After[0].Text);
        Assert.True(document.After[0].IsAscii);
    }

    [Fact]
    public void Context_rows_are_shared_by_both_panes_and_recorded_once_as_sources()
    {
        var document = ComparisonBuilder.Build([Hunk("@@ -1,2 +1,2 @@"), Context("a", 1, 1), Removed("b", 2), Added("c", 2)]);

        Assert.Same(document.Before[0], document.After[0]);
        Assert.Equal(3, document.Sources.Count);
        Assert.Equal([0, 1], document.OldSide);
        Assert.Equal([0, 2], document.NewSide);
    }

    [Fact]
    public void Large_replacement_run_spills_and_still_aligns()
    {
        const int count = 2000;
        var lines = new List<PatchLine> { Hunk($"@@ -1,{count} +1,{count} @@") };
        for (var index = 1; index <= count; index++)
            lines.Add(Removed($"old {index}", index));
        for (var index = 1; index <= count; index++)
            lines.Add(Added($"new {index}", index));

        var document = ComparisonBuilder.Build(lines);

        Assert.Equal(count, document.Before.Count);
        Assert.Equal("old 1500", document.Before[1499].Text);
        Assert.Equal("new 1500", document.After[1499].Text);
        Assert.Equal(2 * count, document.Unified.Count);
    }

    [Fact]
    public void Inline_difference_marks_an_inserted_argument()
    {
        var (before, after) = ComparisonBuilder.InlineDifference("var total = sum(a, b);", "var total = sum(a, c, b);");
        Assert.Empty(before);
        Assert.Equal([new ChangedSpan(19, 3)], after);
    }
}
