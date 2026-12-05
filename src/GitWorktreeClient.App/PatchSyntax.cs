using System.Diagnostics;
using System.IO;
using GitWorktreeClient.Core;
using TextMateSharp.Grammars;
using TextMateSharp.Registry;

namespace GitWorktreeClient.App;

internal readonly record struct SyntaxSpan(int Start, int End, string Brush);
internal sealed record PatchSyntaxResult(IReadOnlyDictionary<int, IReadOnlyList<SyntaxSpan>> Colors, bool UsesVisibleContext);

internal static class PatchSyntax
{
    private static readonly Lazy<RegistryOptions> Options = new(() => new RegistryOptions(ThemeName.LightPlus));
    private static readonly Lazy<Registry> Grammars = new(() => new Registry(Options.Value));
    private static readonly SemaphoreSlim Tokenizer = new(1, 1);

    internal static string? ScopeForPath(string path)
    {
        var extension = Path.GetExtension(path);
        return extension.Length == 0 ? null : Options.Value.GetScopeByExtension(extension);
    }

    internal static async Task<PatchSyntaxResult> ColorizeAsync(
        DiffRequest request, IReadOnlyList<PatchLine> lines, (string? Old, string? New) source, CancellationToken token)
    {
        await Tokenizer.WaitAsync(token).ConfigureAwait(false);
        try
        {
            return await Task.Run(() =>
            {
                var result = new Dictionary<int, IReadOnlyList<SyntaxSpan>>();
                var limitedOld = ColorSide(request.OldPath ?? request.Path, source.Old, lines, result, oldSide: true, token);
                var limitedNew = ColorSide(request.Path, source.New, lines, result, oldSide: false, token);
                return new PatchSyntaxResult(result, limitedOld || limitedNew);
            }, token).ConfigureAwait(false);
        }
        finally { Tokenizer.Release(); }
    }

    private static bool ColorSide(string path, string? source, IReadOnlyList<PatchLine> patch,
        Dictionary<int, IReadOnlyList<SyntaxSpan>> result, bool oldSide, CancellationToken cancellation)
    {
        var scope = ScopeForPath(path);
        if (scope == null || Grammars.Value.LoadGrammar(scope) is not { } grammar)
            return false;

        var byLine = new SortedDictionary<int, int>();
        for (var index = 0; index < patch.Count; index++)
        {
            var item = patch[index];
            var sourceLine = oldSide ? item.OldLine : item.NewLine;
            if (sourceLine is > 0 && item.Text.Length != 0)
                byLine[sourceLine.Value] = index;
        }

        if (byLine.Count == 0)
            return false;

        var contextual = new HashSet<int>();
        IStateStack? state = null;
        if (source != null)
        {
            var lastLine = byLine.Keys.Max();
            using var reader = new StringReader(source);
            var contextClock = Stopwatch.StartNew();
            for (var number = 1; number <= lastLine && reader.ReadLine() is { } line; number++)
            {
                cancellation.ThrowIfCancellationRequested();
                if (line.Length > 8000 || contextClock.ElapsedMilliseconds > 750)
                    break;

                var tokens = grammar.TokenizeLine(line, state, TimeSpan.FromMilliseconds(number == 1 ? 300 : 25));
                state = tokens.RuleStack;
                if (byLine.TryGetValue(number, out var index) && patch[index].Text.AsSpan(1).SequenceEqual(line.AsSpan()))
                {
                    contextual.Add(index);
                    AddColors(index, line.Length, tokens.Tokens);
                }
            }
        }

        if (contextual.Count == byLine.Count)
            return false;

        // A large blob or a late hunk can exceed the full-context budget. The visible
        // snippets can still be highlighted without consuming the entire file.
        state = null;
        var previous = -2;
        var snippetClock = Stopwatch.StartNew();
        foreach (var (number, index) in byLine)
        {
            cancellation.ThrowIfCancellationRequested();
            if (contextual.Contains(index))
                continue;
            if (snippetClock.ElapsedMilliseconds > 1000)
                break;
            var code = patch[index].Text.AsSpan(1);
            var line = code[..Math.Min(code.Length, 8000)].ToString();
            if (number != previous + 1)
                state = null;
            var tokens = grammar.TokenizeLine(line, state, TimeSpan.FromMilliseconds(previous == -2 ? 300 : 25));
            state = tokens.RuleStack;
            previous = number;
            AddColors(index, line.Length, tokens.Tokens);
        }
        return true;

        void AddColors(int index, int length, IEnumerable<IToken> tokens)
        {
            var colors = new List<SyntaxSpan>();
            foreach (var token in tokens)
            {
                var brush = Categorize(token.Scopes);
                var end = Math.Min(token.EndIndex, length);
                if (brush != null && token.StartIndex < end)
                    colors.Add(new SyntaxSpan(token.StartIndex + 1, end + 1, brush));
            }
            if (colors.Count > 0)
                result[index] = colors;
        }
    }

    private static string? Categorize(IList<string> scopes)
    {
        for (var index = scopes.Count - 1; index >= 0; index--)
        {
            var scope = scopes[index];
            if (scope.StartsWith("comment.", StringComparison.Ordinal))
                return "CodeComment";
            if (scope.StartsWith("string.", StringComparison.Ordinal))
                return "CodeString";
            if (scope.StartsWith("keyword.", StringComparison.Ordinal) || scope.StartsWith("storage.", StringComparison.Ordinal))
                return "CodeKeyword";
            if (scope.StartsWith("constant.", StringComparison.Ordinal))
                return "CodeConstant";
            if (scope.StartsWith("entity.name.", StringComparison.Ordinal) ||
                scope.StartsWith("support.type.", StringComparison.Ordinal))
                return "CodeType";
        }
        return null;
    }
}
