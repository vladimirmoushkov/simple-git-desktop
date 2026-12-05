using Avalonia;
using Avalonia.Media;

namespace GitWorktreeClient.Desktop.Controls;

/// <summary>
/// The bundled monospace font and its metrics. Simple text (every character has a glyph in the font, no
/// surrogates or combining marks) is turned into glyph runs directly, without the text shaper, which is
/// what lets very long lines shape only the part near the viewport.
/// </summary>
internal sealed class CodeFont
{
    public const double Size = 12.5;
    public const double LineHeight = 20;
    public static readonly FontFamily Family = new("avares://GitWorktreeClient.Desktop/Assets/Fonts#JetBrains Mono");

    private static CodeFont? _shared;
    private readonly ushort[] _ascii = new ushort[128];

    private CodeFont()
    {
        Typeface = new Typeface(Family);
        Glyphs = Typeface.GlyphTypeface;
        var em = Glyphs.Metrics.DesignEmHeight;
        var scale = Size / em;
        for (var c = 32; c < 127; c++)
            _ascii[c] = Glyphs.CharacterToGlyphMap[c];
        Glyphs.TryGetHorizontalGlyphAdvance(_ascii['0'], out var advance);
        CharWidth = advance * scale;
        var ascent = Math.Abs(Glyphs.Metrics.Ascent) * scale;
        var descent = Math.Abs(Glyphs.Metrics.Descent) * scale;
        Baseline = Math.Round((LineHeight - (ascent + descent)) / 2 + ascent);
    }

    public static CodeFont Shared => _shared ??= new CodeFont();

    public Typeface Typeface { get; }
    public GlyphTypeface Glyphs { get; }
    public double CharWidth { get; }
    /// <summary>Baseline offset from the top of a 20 px line.</summary>
    public double Baseline { get; }

    /// <summary>True when every character maps to a single fixed-advance glyph of this font.</summary>
    public bool IsSimple(string text)
    {
        foreach (var c in text)
        {
            if (c < 128)
            {
                if (c < 32 || c == 127)
                    return false;
                continue;
            }
            if (char.IsSurrogate(c) || char.GetUnicodeCategory(c) is System.Globalization.UnicodeCategory.NonSpacingMark
                    or System.Globalization.UnicodeCategory.EnclosingMark or System.Globalization.UnicodeCategory.Format ||
                Glyphs.CharacterToGlyphMap[c] == 0 || IsWide(c))
                return false;
        }
        return true;
    }

    private static bool IsWide(char c) => c is >= 'ᄀ' and <= 'ᅟ' or >= '⺀' and <= '꓏'
        or >= '가' and <= '힣' or >= '豈' and <= '﫿' or >= '︰' and <= '﹏' or >= '＀' and <= '｠'
        or >= '￠' and <= '￦';

    /// <summary>Glyph run for text[start..start+length) with its origin at the line's top-left.</summary>
    public GlyphRun? CreateRun(string text, int start, int length)
    {
        if (length <= 0)
            return null;
        var glyphs = new ushort[length];
        for (var index = 0; index < length; index++)
        {
            var c = text[start + index];
            glyphs[index] = c < 128 ? _ascii[c] : Glyphs.CharacterToGlyphMap[c];
        }
        return new GlyphRun(Glyphs, Size, text.AsMemory(start, length), glyphs, new Point(0, Baseline));
    }
}
