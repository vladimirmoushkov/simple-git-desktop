using System.Text;

namespace GitWorktreeClient.Core;

/// <summary>
/// Git's patch text for one regular file, around hunks computed by libgit2 (whose xdiff produces the
/// same hunks; docs/perf/CORE.md, "Patch equivalence"). Git and libgit2 differ in two places that this
/// class reproduces from Git's source: the "index" line abbreviations (diff.c, object-name.c) and the
/// hunk header function context (xemit.c: the line is cut to 80 bytes first, then trailing white space
/// is removed; libgit2 trims first). Paths that Git would quote are left to Git.
/// </summary>
internal static class GitPatchFormat
{
    private const int FunctionLineBytes = 80;
    private static readonly UTF8Encoding Decoder = new(false);

    public enum Kind { Modified, Added, Deleted }

    public static bool NeedsQuoting(string path) => path.Any(c => c < 0x20 || c == '"' || c == '\\' || c == 0x7F);

    /// <summary>diff.c builtin_diff/fill_metainfo for a regular non-executable file without a mode change.</summary>
    public static string Header(string path, Kind kind, string oldAbbreviation, string newAbbreviation)
    {
        var tab = path.Contains(' ') ? "\t" : "";
        var text = new StringBuilder();
        text.Append("diff --git a/").Append(path).Append(" b/").Append(path).Append('\n');
        switch (kind)
        {
            case Kind.Added:
                text.Append("new file mode 100644\n");
                text.Append("index ").Append(oldAbbreviation).Append("..").Append(newAbbreviation).Append('\n');
                text.Append("--- /dev/null\n");
                text.Append("+++ b/").Append(path).Append(tab).Append('\n');
                break;
            case Kind.Deleted:
                text.Append("deleted file mode 100644\n");
                text.Append("index ").Append(oldAbbreviation).Append("..").Append(newAbbreviation).Append('\n');
                text.Append("--- a/").Append(path).Append(tab).Append('\n');
                text.Append("+++ /dev/null\n");
                break;
            default:
                text.Append("index ").Append(oldAbbreviation).Append("..").Append(newAbbreviation).Append(" 100644\n");
                text.Append("--- a/").Append(path).Append(tab).Append('\n');
                text.Append("+++ b/").Append(path).Append(tab).Append('\n');
                break;
        }
        return text.ToString();
    }

    /// <summary>
    /// Replaces libgit2's header with <paramref name="header"/> and every hunk header's function context
    /// with Git's, computed from the old side. Null when the text does not have the expected shape.
    /// </summary>
    public static string? Rebuild(string libgit2Patch, string header, ReadOnlySpan<byte> oldContent)
    {
        var first = libgit2Patch.StartsWith("@@ ", StringComparison.Ordinal) ? 0 : libgit2Patch.IndexOf("\n@@ ", StringComparison.Ordinal) + 1;
        if (first <= 0 && !libgit2Patch.StartsWith("@@ ", StringComparison.Ordinal))
            return null;

        var records = Records(oldContent);
        var result = new StringBuilder(libgit2Patch.Length + 64).Append(header);
        var previousStart = -1;
        string function = "";
        var position = first;
        while (position < libgit2Patch.Length)
        {
            var end = libgit2Patch.IndexOf('\n', position);
            var lineEnd = end < 0 ? libgit2Patch.Length : end;
            var line = libgit2Patch.AsSpan(position, lineEnd - position);
            if (line.StartsWith("@@ "))
            {
                if (ParseHunk(line) is not { } hunk)
                    return null;
                // xemit.c: s1 is the hunk's first old line (0-based); search from s1 - 1 back to the previous hunk's s1 - 1.
                var start = hunk.OldCount != 0 ? hunk.OldStart - 1 : hunk.OldStart;
                for (var candidate = start - 1; candidate > previousStart && candidate >= 0 && candidate < records.Count; candidate--)
                {
                    if (FunctionText(oldContent, records[candidate]) is { } found)
                    {
                        function = found;
                        break;
                    }
                }
                previousStart = start - 1;
                result.Append(hunk.Range);
                if (function.Length > 0)
                    result.Append(' ').Append(function);
                result.Append('\n');
            }
            else
            {
                result.Append(line);
                if (end >= 0)
                    result.Append('\n');
            }
            if (end < 0)
                break;
            position = end + 1;
        }
        return result.ToString();
    }

    private readonly record struct Hunk(string Range, int OldStart, int OldCount);

    private static Hunk? ParseHunk(ReadOnlySpan<char> line)
    {
        // "@@ -a[,b] +c[,d] @@[ context]"
        var close = line[3..].IndexOf(" @@");
        if (close < 0)
            return null;
        var range = line[..(3 + close + 3)];
        var ranges = line[3..(3 + close)].ToString().Split(' ');
        if (ranges.Length != 2 || !ranges[0].StartsWith('-') || !ranges[1].StartsWith('+'))
            return null;
        var old = ranges[0][1..].Split(',');
        if (!int.TryParse(old[0], out var oldStart) || old.Length > 2)
            return null;
        var oldCount = 1;
        if (old.Length == 2 && !int.TryParse(old[1], out oldCount))
            return null;
        return new Hunk(range.ToString(), oldStart, oldCount);
    }

    private static List<Range> Records(ReadOnlySpan<byte> content)
    {
        var records = new List<Range>();
        var start = 0;
        while (start < content.Length)
        {
            var newline = content[start..].IndexOf((byte)'\n');
            var end = newline < 0 ? content.Length : start + newline + 1;
            records.Add(new Range(start, end));
            start = end;
        }
        return records;
    }

    /// <summary>xemit.c/xdiff def_ff: a line starting with a letter, '_' or '$'; at most 80 bytes; trailing white space removed.</summary>
    private static string? FunctionText(ReadOnlySpan<byte> content, Range record)
    {
        var line = content[record];
        if (line.Length == 0 || !(char.IsAsciiLetter((char)line[0]) || line[0] == (byte)'_' || line[0] == (byte)'$'))
            return null;
        var length = Math.Min(line.Length, FunctionLineBytes);
        while (length > 0 && line[length - 1] is (byte)' ' or (byte)'\t' or (byte)'\n' or (byte)'\v' or (byte)'\f' or (byte)'\r')
            length--;
        // Git then drops a UTF-8 sequence cut by the 80-byte limit (spaces before it stay; measured on Git 2.46).
        var lead = length - 1;
        while (lead >= 0 && length - lead <= 4 && (line[lead] & 0xC0) == 0x80)
            lead--;
        if (lead >= 0 && line[lead] >= 0xC0)
        {
            var needed = line[lead] >= 0xF0 ? 4 : line[lead] >= 0xE0 ? 3 : 2;
            if (length - lead < needed)
                length = lead;
        }
        return Decoder.GetString(line[..length]);
    }
}
