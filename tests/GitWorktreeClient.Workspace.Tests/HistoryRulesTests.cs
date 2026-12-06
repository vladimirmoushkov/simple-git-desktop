using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Caching;
using GitWorktreeClient.Workspace.Comparison;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Workspace.Tests;

/// <summary>Undo and squash eligibility, unpushed marks, history order and page keys (pure).</summary>
public sealed class HistoryRulesTests
{
    private static string Id(int n) => n.ToString("x").PadLeft(40, '0');

    /// <summary>A linear chain 1 ← 2 ← … ← count; the tip is <paramref name="count"/>.</summary>
    private static Commit[] Linear(int count) =>
        Enumerable.Range(1, count).Reverse().Select(n => new Commit(Id(n), n == 1 ? [] : [Id(n - 1)], "A", "2026-01-01T00:00:00Z", $"c{n}")).ToArray();

    private static RepositoryStatus Status(string? head, string? branch = "main", string? upstream = null, int ahead = 0,
        string? operation = null) => new(head, branch, upstream, ahead, 0, [], operation);

    [Fact]
    public void Undo_is_offered_only_for_the_single_selected_tip()
    {
        var chain = Linear(4);
        var status = Status(Id(4));
        Assert.True(HistoryRules.CanUndo([chain[0]], status, isBare: false, isWriting: false).Allowed);
        Assert.Contains("latest commit", HistoryRules.CanUndo([chain[1]], status, false, false).Reason);
        Assert.False(HistoryRules.CanUndo([chain[0], chain[1]], status, false, false).Allowed);
        Assert.Contains("detached", HistoryRules.CanUndo([chain[0]], Status(Id(4), branch: null), false, false).Reason);
        Assert.Contains("rebase", HistoryRules.CanUndo([chain[0]], Status(Id(4), operation: "Rebase"), false, false).Reason);
        Assert.False(HistoryRules.CanUndo([chain[0]], status, isBare: true, isWriting: false).Allowed);
        Assert.Contains("Wait", HistoryRules.CanUndo([chain[0]], status, false, isWriting: true).Reason);
        // Inconsistency 5: the tooltip no longer promises that the changes are staged.
        Assert.DoesNotContain("stage", HistoryRules.CanUndo([chain[0]], status, false, false).Reason);
    }

    [Fact]
    public void Squash_needs_consecutive_non_merge_commits_on_the_first_parent_chain_to_the_tip()
    {
        var chain = Linear(6);
        var status = Status(Id(6));
        var (ok, plan) = HistoryRules.CanSquash([chain[0], chain[2], chain[1]], chain, status, false, false);
        Assert.True(ok.Allowed);
        Assert.Equal([Id(4), Id(5), Id(6)], plan!.Ids);
        Assert.Equal(Id(6), plan.ExpectedHead);
        Assert.Contains("(3 commits) on main", plan.RangeText);

        // Below the tip, with later commits replayed by Core (inconsistency 24: the chain to the tip is checked here).
        var (below, belowPlan) = HistoryRules.CanSquash([chain[2], chain[3], chain[4]], chain, status, false, false);
        Assert.True(below.Allowed);
        Assert.Equal([Id(2), Id(3), Id(4)], belowPlan!.Ids);

        // The root commit may be the oldest.
        Assert.True(HistoryRules.CanSquash([chain[4], chain[5]], chain, status, false, false).Eligibility.Allowed);

        Assert.Contains("consecutive", HistoryRules.CanSquash([chain[0], chain[2]], chain, status, false, false).Eligibility.Reason);
        Assert.Contains("two or more", HistoryRules.CanSquash([chain[0]], chain, status, false, false).Eligibility.Reason);
        Assert.Contains("detached", HistoryRules.CanSquash([chain[0], chain[1]], chain, Status(Id(6), branch: null), false, false).Eligibility.Reason);
        Assert.Contains("Wait", HistoryRules.CanSquash([chain[0], chain[1]], chain, status, false, true).Eligibility.Reason);
    }

    [Fact]
    public void Squash_rejects_merges_in_the_selection_and_between_the_selection_and_the_tip()
    {
        // 1 ← 2 ← M(2, x) ← 4 ← 5
        var x = new Commit(Id(99), [Id(1)], "A", "d", "side");
        var c1 = new Commit(Id(1), [], "A", "d", "c1");
        var c2 = new Commit(Id(2), [Id(1)], "A", "d", "c2");
        var merge = new Commit(Id(3), [Id(2), Id(99)], "A", "d", "merge");
        var c4 = new Commit(Id(4), [Id(3)], "A", "d", "c4");
        var c5 = new Commit(Id(5), [Id(4)], "A", "d", "c5");
        var chain = HistoryRules.FirstParentChain(Id(5), [c5, c4, merge, x, c2, c1]);
        Assert.Equal([Id(5), Id(4), Id(3), Id(2), Id(1)], chain.Select(c => c.Id));
        var status = Status(Id(5));

        Assert.Contains("merge", HistoryRules.CanSquash([merge, c4], chain, status, false, false).Eligibility.Reason);
        Assert.Contains("between the selection and the tip",
            HistoryRules.CanSquash([c1, c2], chain, status, false, false).Eligibility.Reason);
        Assert.True(HistoryRules.CanSquash([c4, c5], chain, status, false, false).Eligibility.Allowed);
        // A side-branch commit is not on the first-parent chain.
        Assert.Contains("first-parent", HistoryRules.CanSquash([x, c1], chain, status, false, false).Eligibility.Reason);
    }

    [Fact]
    public void Squash_explains_when_the_chain_to_the_tip_is_not_loaded()
    {
        var all = Linear(10);
        var loaded = all.Take(4).ToArray(); // the chain stops before the root: later pages are not read
        var (result, plan) = HistoryRules.CanSquash([all[7], all[8]], loaded, Status(Id(10)), false, false);
        Assert.False(result.Allowed);
        Assert.Null(plan);
        Assert.Contains("loaded", result.Reason);
        // Search results without the tip page: the chain does not start at HEAD.
        Assert.Contains("clear the search", HistoryRules.CanSquash([all[0], all[1]], [], Status(Id(10)), false, false).Eligibility.Reason);
    }

    [Fact]
    public void Unpushed_marks_follow_the_first_parent_chain_and_stop_at_a_merge()
    {
        var chain = Linear(5);
        Assert.Equal([Id(4), Id(5)], HistoryRules.Unpushed(chain, Status(Id(5), upstream: "origin/main", ahead: 2)).Order());
        Assert.Empty(HistoryRules.Unpushed(chain, Status(Id(5), upstream: null, ahead: 3)));
        var merge = new Commit(Id(5), [Id(4), Id(77)], "A", "d", "merge");
        var withMerge = new[] { merge }.Concat(chain.Skip(1)).ToArray();
        // "ahead" counts the merge's side commits too: the walk stops at the merge rather than mark pushed commits.
        Assert.Equal([Id(5)], HistoryRules.Unpushed(withMerge, Status(Id(5), upstream: "origin/main", ahead: 3)).Order());
    }

    [Fact]
    public void Copy_order_is_history_order_not_selection_order()
    {
        var list = new[] { "a", "b", "c", "d" };
        Assert.Equal(["a", "c", "d"], HistoryRules.InListOrder(["d", "a", "c"], list));
    }

    [Fact]
    public void Terminal_needs_a_full_object_id()
    {
        Assert.True(HistoryRules.IsFullObjectId(Id(5)));
        Assert.True(HistoryRules.IsFullObjectId(new string('a', 64)));
        Assert.False(HistoryRules.IsFullObjectId("abc123"));
        Assert.False(HistoryRules.IsFullObjectId(new string('g', 40)));
    }

    [Fact]
    public void Page_keys_include_the_tip_so_a_moved_tip_misses_and_the_cache_evicts_least_recent()
    {
        var cache = new LruCache<HistoryPageKey, string>(2);
        var a = new HistoryPageKey("repo", Id(1), null, 0);
        cache.Set(a, "page a");
        Assert.False(cache.TryGet(a with { Tip = Id(2) }, out _));
        Assert.False(cache.TryGet(a with { Query = "fix" }, out _));
        Assert.False(cache.TryGet(a with { Number = 1 }, out _));
        cache.Set(a with { Number = 1 }, "page b");
        Assert.True(cache.TryGet(a, out _)); // a is now the most recent
        cache.Set(a with { Number = 2 }, "page c");
        Assert.True(cache.TryGet(a, out _));
        Assert.False(cache.TryGet(a with { Number = 1 }, out _));
    }
}

/// <summary>Header states, invisible changes, the memory bound and display columns (pure, through the builder).</summary>
public sealed class ComparisonStateTests
{
    private static PatchLine Header(string text) => new(text, PatchLineKind.Header);
    private static PatchLine Hunk(string text) => new(text, PatchLineKind.Hunk);
    private static PatchLine Removed(string text, int old) => new("-" + text, PatchLineKind.Removed, old);
    private static PatchLine Added(string text, int @new) => new("+" + text, PatchLineKind.Added, NewLine: @new);

    [Fact]
    public void A_rename_without_changes_has_a_notice_and_no_rows()
    {
        var document = ComparisonBuilder.Build(
        [
            Header("diff --git a/old.md b/new.md"), Header("similarity index 100%"), Header("rename from old.md"),
            Header("rename to new.md")
        ]);
        Assert.Equal("File renamed without changes", document.Notice);
        Assert.True(document.Header.IsRename);
        Assert.Equal(100, document.Header.Similarity);
        Assert.Equal("old.md", document.Header.RenamedFrom);
    }

    [Fact]
    public void A_rename_with_changes_shows_rows_and_no_notice()
    {
        var document = ComparisonBuilder.Build(
        [
            Header("diff --git a/old.cs b/new.cs"), Header("similarity index 90%"), Header("rename from old.cs"),
            Header("rename to new.cs"), Hunk("@@ -1 +1 @@"), Removed("a", 1), Added("b", 1)
        ]);
        Assert.Null(document.Notice);
        Assert.Equal(1, document.Before.Count);
        Assert.Equal(90, document.Header.Similarity);
    }

    [Fact]
    public void Mode_submodule_binary_and_empty_files_have_their_own_notices()
    {
        Assert.Equal("File mode changed from 100644 to 100755",
            ComparisonBuilder.Build([Header("diff --git a/s b/s"), Header("old mode 100644"), Header("new mode 100755")]).Notice);
        var submodule = ComparisonBuilder.Build(
        [
            Header("diff --git a/lib b/lib"), Header("index 1111111111..2222222222 160000"), Hunk("@@ -1 +1 @@"),
            Removed("Subproject commit 1111111111", 1), Added("Subproject commit 2222222222", 1)
        ]);
        Assert.Equal("Submodule changed · 11111111 → 22222222", submodule.Notice);
        Assert.Equal("Binary file added",
            ComparisonBuilder.Build([Header("diff --git a/i.png b/i.png"), Header("new file mode 100644"),
                Header("Binary files /dev/null and b/i.png differ")]).Notice);
        Assert.Equal("Empty file added",
            ComparisonBuilder.Build([Header("diff --git a/e b/e"), Header("new file mode 100644"), Header("index 0000000..e69de29")]).Notice);
        Assert.Equal("Empty file deleted",
            ComparisonBuilder.Build([Header("diff --git a/e b/e"), Header("deleted file mode 100644")]).Notice);
    }

    [Fact]
    public void Line_ending_and_tab_changes_get_a_tag_instead_of_an_empty_highlight()
    {
        var crlf = ComparisonBuilder.Build([Hunk("@@ -1 +1 @@"), Removed("same\r", 1), Added("same", 1)]);
        Assert.Equal("CRLF → LF", crlf.Before[0].InvisibleChange);
        Assert.Equal("same", crlf.Before[0].Text);
        Assert.True(crlf.Before[0].CarriageReturn);
        Assert.Empty(crlf.After[0].Inline!);

        var unknown = ComparisonBuilder.Build([Hunk("@@ -1 +1 @@"), Removed("same", 1), Added("same", 1)]);
        Assert.Equal("line ending", unknown.After[0].InvisibleChange);

        var tabs = ComparisonBuilder.Build([Hunk("@@ -1 +1 @@"), Removed("\tx", 1), Added("    x", 1)]);
        Assert.Equal("tabs ⇄ spaces", tabs.After[0].InvisibleChange);
    }

    [Fact]
    public void A_comparison_past_the_row_bound_stops_as_too_large_and_releases_its_rows()
    {
        // The production bound is 500,000 lines; this document gets 100 (no shared state, tests run in parallel).
        Assert.Equal(500_000, ComparisonDocument.MaxSourceRows);
        {
            var lines = new List<PatchLine> { Hunk("@@ -1,300 +1,300 @@") };
            for (var index = 1; index <= 300; index++)
                lines.Add(Removed($"old {index}", index));
            for (var index = 1; index <= 300; index++)
                lines.Add(Added($"new {index}", index));
            var document = ComparisonBuilder.Build(lines, rowLimit: 100);
            Assert.Equal(ComparisonStatus.TooLarge, document.Status);
            Assert.True(document.Sources.Count <= 100);
            document.ReleaseRows();
            Assert.Empty(document.Before);
            Assert.Empty(document.Sources);
            Assert.Equal(0, document.EstimatedBytes);
        }
    }

    [Fact]
    public void Wide_characters_count_two_columns()
    {
        Assert.Equal(6, DiffRow.DisplayColumns("東京a"[..2] + "ab"));
        Assert.Equal(3, DiffRow.DisplayColumns("éab")); // combining accent takes no column
        var document = ComparisonBuilder.Build([Hunk("@@ -0,0 +1 @@"), Added(new string('東', 10_000), 1)]);
        Assert.Equal(20_000, document.MaxColumns);
        Assert.Equal(10_000, document.After[0].Text.Length);
    }

    [Fact]
    public void Intra_line_marks_are_ordered_and_leave_the_same_text_on_both_sides()
    {
        var random = new Random(7);
        string[] words = ["alpha", "beta", "attempt", "attempts", "x", "0", "30", "(", ")", ";", " ", "  ", "=", ".", "TryWater", "東京", "é"];
        string Line() => string.Concat(Enumerable.Range(0, random.Next(0, 30)).Select(_ => words[random.Next(words.Length)]));
        for (var round = 0; round < 5_000; round++)
        {
            var before = Line();
            var after = random.Next(4) == 0 ? before : Line();
            // No similarity cutoff: every pair is marked, so what is left unmarked must be the same text.
            var (beforeSpans, afterSpans) = ComparisonBuilder.InlineDifference(before, after, minimumSimilarity: 0);
            Assert.Equal(Unmarked(before, beforeSpans), Unmarked(after, afterSpans));
            if (before == after)
            {
                Assert.Empty(beforeSpans);
                Assert.Empty(afterSpans);
            }
        }

        // The text outside the marks, without blanks (a mark may take in the blanks between two changes).
        static string Unmarked(string text, ChangedSpan[] spans)
        {
            var builder = new System.Text.StringBuilder();
            var position = 0;
            foreach (var span in spans)
            {
                Assert.True(span.Length > 0 && span.Start >= position && span.Start + span.Length <= text.Length);
                // A mark never splits a surrogate pair or separates a combining mark from its letter.
                Assert.False(span.Start < text.Length && (char.IsLowSurrogate(text[span.Start]) || text[span.Start] == '́'));
                var end = span.Start + span.Length;
                Assert.False(end < text.Length && (char.IsLowSurrogate(text[end]) || text[end] == '́'));
                builder.Append(text, position, span.Start - position);
                position = end;
            }
            builder.Append(text, position, text.Length - position);
            return string.Concat(builder.ToString().Where(c => !char.IsWhiteSpace(c)));
        }
    }

    [Theory]
    // A changed word is marked whole on both sides.
    [InlineData("for (var attempt = 0;", "for (var attempts = 0;", "attempt", "attempts")]
    [InlineData("return FromSeconds(5);", "return FromSeconds(30);", "5", "30")]
    // An insertion inside a line marks only what was inserted.
    [InlineData("// Water every tree.", "// Water every tree, then wait.", "", ", then wait")]
    [InlineData("    indent", "        indent", "", "    ")]
    // Changes separated only by blanks read as one mark.
    [InlineData("call(one two, x);", "call(three four, x);", "one two", "three four")]
    // A long word that mostly stays keeps the common part unmarked.
    [InlineData("ReadSettingsAsync(path)", "ReadSettings2Async(path, token)", "", "2|, token")]
    [InlineData("var x = LoadRepositoryState();", "var x = LoadWorktreeState();", "LoadRepositoryState", "LoadWorktreeState")]
    [InlineData("var x = LoadRepositoryStateAsync();", "var x = LoadWorktreeStateAsync();", "Repository", "Worktree")]
    // Lines with almost nothing in common are not marked at all.
    [InlineData("    TryWater();", "    for (var attempt = 0; attempt < 3; attempt++)", "", "")]
    [InlineData("alpha beta", "gamma delta", "", "")]
    public void Intra_line_marks_follow_words(string before, string after, string beforeMarks, string afterMarks)
    {
        var (beforeSpans, afterSpans) = ComparisonBuilder.InlineDifference(before, after);
        Assert.Equal(beforeMarks, string.Join('|', beforeSpans.Select(span => before.Substring(span.Start, span.Length))));
        Assert.Equal(afterMarks, string.Join('|', afterSpans.Select(span => after.Substring(span.Start, span.Length))));
    }

    [Fact]
    public void A_ten_thousand_character_line_aligns_and_diffs_without_the_lcs_budget()
    {
        var before = new string('a', 12_000);
        var after = before[..6_000] + "b" + before[6_001..];
        var document = ComparisonBuilder.Build([Hunk("@@ -1 +1 @@"), Removed(before, 1), Added(after, 1)]);
        Assert.Equal([new ChangedSpan(6_000, 1)], document.After[0].Inline!);
        Assert.Equal(12_000, document.MaxColumns);
    }
}
