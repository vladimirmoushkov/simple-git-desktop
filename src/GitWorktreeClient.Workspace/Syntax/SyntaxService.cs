using System.Diagnostics;
using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Comparison;
using TextMateSharp.Grammars;
using TextMateSharp.Registry;

namespace GitWorktreeClient.Workspace.Syntax;

public enum SyntaxClass : byte { None, Comment, String, Keyword, Number, Type, Function, Tag }

public readonly record struct SyntaxSpan(int Start, int Length, SyntaxClass Class);

/// <summary>Where full-file sources for context tokenization stand.</summary>
public enum SyntaxContextState { NotRequested, Loading, Ready }

/// <summary>
/// One side's full file (tabs expanded, line endings removed) and the forward tokenizer over it: tokens carry the real
/// state of every line above (a string or comment opened before the hunk), unlike tokenizing patch text alone.
/// </summary>
internal sealed class ContextSource(string[] lines)
{
    public string[] Lines { get; } = lines;
    public IStateStack? State;
    /// <summary>Index of the next file line to tokenize.</summary>
    public int Next;
    /// <summary>Position in the document's side list of the first row not yet colored from context.</summary>
    public int Cursor;
}

/// <summary>Per-document token cache filled lazily by <see cref="SyntaxService"/>. One writer (the worker).</summary>
public sealed class SyntaxTokens
{
    private readonly ComparisonDocument _document;
    internal readonly SparseArray<SyntaxSpan[]> Spans = new();
    /// <summary>Rows whose colors will not change any more (from full-file context, or patch text when no context exists).</summary>
    internal readonly SparseArray<object> Final = new();
    internal readonly SparseArray<IStateStack> OldStates = new();
    internal readonly SparseArray<IStateStack> NewStates = new();
    internal readonly SparseArray<object> OldDone = new();
    internal readonly SparseArray<object> NewDone = new();
    private int _version;
    private int _context;

    internal SyntaxTokens(ComparisonDocument document) => _document = document;

    /// <summary>Spans for a source row, or null when not tokenized yet (draw plain text).</summary>
    public SyntaxSpan[]? Get(int sourceIndex) => sourceIndex < 0 ? null : Spans.Get(sourceIndex);

    /// <summary>The row's colors are final (the view stops asking for it).</summary>
    public bool IsFinal(int sourceIndex) => sourceIndex < 0 || Final.Get(sourceIndex) != null;

    public int Version => Volatile.Read(ref _version);

    /// <summary>False when no grammar matches the file; the view then never waits for colors.</summary>
    public bool? Supported { get; internal set; }

    public SyntaxContextState Context => (SyntaxContextState)Volatile.Read(ref _context);

    internal ContextSource? OldSource { get; private set; }
    internal ContextSource? NewSource { get; private set; }

    /// <summary>Claims the one-time load of full-file sources; false when already claimed.</summary>
    public bool BeginContextLoad() => Interlocked.CompareExchange(ref _context, (int)SyntaxContextState.Loading, 0) == 0;

    /// <summary>
    /// Installs the full files (null for a side that has none or is over the limits) and wakes the tokenizer. Any
    /// thread; the worker reads the sources only after <see cref="Context"/> is Ready.
    /// </summary>
    public void SetContext(string? oldText, string? newText)
    {
        OldSource = oldText is null ? null : new ContextSource(SplitLines(oldText));
        NewSource = newText is null ? null : new ContextSource(SplitLines(newText));
        Volatile.Write(ref _context, (int)SyntaxContextState.Ready);
        Publish();
    }

    /// <summary>
    /// Drops the full files when the comparison is no longer shown (so only shown comparisons hold up to 2 × 2 MB of
    /// source); rows already colored keep their colors, and showing it again reloads the sources.
    /// </summary>
    public void ReleaseContext()
    {
        if (Interlocked.CompareExchange(ref _context, (int)SyntaxContextState.NotRequested, (int)SyntaxContextState.Ready) !=
            (int)SyntaxContextState.Ready)
            return;
        OldSource = null;
        NewSource = null;
    }

    /// <summary>Maximum lines per side for context tokenization; larger files use patch text only.</summary>
    public const int MaxContextLines = 200_000;

    private static string[] SplitLines(string text)
    {
        var lines = text.Split('\n');
        if (lines.Length > MaxContextLines)
            return [];
        for (var index = 0; index < lines.Length; index++)
        {
            var line = lines[index];
            if (line.Length > 0 && line[^1] == '\r')
                line = line[..^1];
            lines[index] = ComparisonBuilder.ExpandTabs(line);
        }
        return lines;
    }

    /// <summary>Raised on the syntax worker after a batch of lines was colored.</summary>
    public event Action<ComparisonDocument>? Updated;

    internal void Publish()
    {
        Interlocked.Increment(ref _version);
        Updated?.Invoke(_document);
    }
}

/// <summary>
/// TextMate tokenization on one background thread. Requests carry the visible source range plus lookahead; the latest
/// request wins. Each request first colors the range from patch text (fast, tokenizer state kept per side line so
/// scrolling resumes from a checkpoint), then, where the full files are available, recolors it from full-file context
/// by advancing a forward tokenizer over the file up to the last needed line, in slices that yield to newer requests.
/// </summary>
public sealed class SyntaxService : IDisposable
{
    public static SyntaxService Shared { get; } = new();

    private const int MaxLineLength = 8000;
    private const int WalkBack = 200;
    private readonly object _gate = new();
    private readonly Thread _worker;
    private readonly SemaphoreSlim _signal = new(0);
    private readonly Dictionary<string, IGrammar?> _grammars = new(StringComparer.Ordinal);
    private (ComparisonDocument Document, int First, int Last)? _pending;
    private RegistryOptions? _options;
    private Registry? _registry;
    private bool _warm;
    private volatile bool _disposed;

    private SyntaxService()
    {
        _worker = new Thread(Run) { IsBackground = true, Name = "Syntax tokenizer", Priority = ThreadPriority.BelowNormal };
        _worker.Start();
    }

    /// <summary>Loads the grammar registry ahead of the first request.</summary>
    public void Prewarm() => Request(null, 0, -1);

    public void Request(ComparisonDocument? document, int firstSource, int lastSource)
    {
        lock (_gate)
            _pending = document == null ? (null!, 0, -1) : (document, firstSource, lastSource);
        _signal.Release();
    }

    /// <summary>True when a grammar exists for the path's extension (any thread; loads the registry options once).</summary>
    public bool HasGrammar(string path)
    {
        var extension = Path.GetExtension(path);
        if (extension.Length == 0)
            return false;
        RegistryOptions options;
        lock (_gate)
            options = _options ??= new RegistryOptions(ThemeName.LightPlus);
        lock (options)
            return options.GetScopeByExtension(extension) != null;
    }

    private bool HasNewerRequest
    {
        get { lock (_gate) return _pending != null; }
    }

    private void Run()
    {
        while (!_disposed)
        {
            _signal.Wait();
            (ComparisonDocument Document, int First, int Last)? work;
            lock (_gate)
            {
                work = _pending;
                _pending = null;
            }
            if (work is not { } request)
                continue;
            try
            {
                EnsureRegistry();
                if (request.Document != null)
                    Tokenize(request.Document, request.First, request.Last);
            }
            catch (Exception ex) when (ex is not OutOfMemoryException)
            {
                // Colors are optional; plain text stays visible.
                Debug.WriteLine(ex);
            }
        }
    }

    private void EnsureRegistry()
    {
        if (_registry != null)
            return;
        lock (_gate)
            _options ??= new RegistryOptions(ThemeName.LightPlus);
        _registry = new Registry(_options);
    }

    private IGrammar? Grammar(string path)
    {
        var extension = Path.GetExtension(path);
        if (extension.Length == 0)
            return null;
        string? scope;
        lock (_options!)
            scope = _options.GetScopeByExtension(extension);
        if (scope == null)
            return null;
        if (!_grammars.TryGetValue(scope, out var grammar))
            _grammars[scope] = grammar = _registry!.LoadGrammar(scope);
        return grammar;
    }

    private void Tokenize(ComparisonDocument document, int first, int last)
    {
        var tokens = document.Tokens;
        var newGrammar = Grammar(document.Request.Path);
        var oldGrammar = document.Request.OldPath is { } oldPath && oldPath != document.Request.Path ? Grammar(oldPath) : newGrammar;
        tokens.Supported = newGrammar != null || oldGrammar != null;
        if (tokens.Supported != true)
            return;

        last = Math.Min(last, document.Sources.Count - 1);
        first = Math.Max(0, first);
        if (first > last)
            return;

        // 1. Patch text: fast colors for the range (final where no full-file context will come).
        var changed = false;
        if (newGrammar != null)
            changed |= TokenizeSide(document, newGrammar, oldSide: false, first, last);
        if (oldGrammar != null && !HasNewerRequest)
            changed |= TokenizeSide(document, oldGrammar, oldSide: true, first, last);
        if (changed)
            tokens.Publish();

        // 2. Full-file context: recolor the range with the state of every line above it.
        if (tokens.Context != SyntaxContextState.Ready || HasNewerRequest)
            return;
        if (newGrammar != null && tokens.NewSource is { Lines.Length: > 0 } newSource)
            AdvanceContext(document, newGrammar, newSource, oldSide: false, first, last);
        if (oldGrammar != null && tokens.OldSource is { Lines.Length: > 0 } oldSource && !HasNewerRequest)
            AdvanceContext(document, oldGrammar, oldSource, oldSide: true, first, last);
    }

    private static bool OwnsColors(DiffRow row, bool oldSide) => oldSide ? row.Kind == PatchLineKind.Removed : row.NewLine > 0;

    /// <summary>Patch-text colors for a row are final when its side has no usable full-file source.</summary>
    private static bool ContextWillCome(ComparisonDocument document, bool oldSide)
    {
        var tokens = document.Tokens;
        if (tokens.Context != SyntaxContextState.Ready)
            return tokens.Context == SyntaxContextState.Loading;
        var source = oldSide ? tokens.OldSource : tokens.NewSource;
        return source is { Lines.Length: > 0 };
    }

    private bool TokenizeSide(ComparisonDocument document, IGrammar grammar, bool oldSide, int first, int last)
    {
        var positions = oldSide ? document.OldPosition : document.NewPosition;
        var side = oldSide ? document.OldSide : document.NewSide;
        var states = oldSide ? document.Tokens.OldStates : document.Tokens.NewStates;
        var done = oldSide ? document.Tokens.OldDone : document.Tokens.NewDone;
        var tokens = document.Tokens;
        var contextWillCome = ContextWillCome(document, oldSide);
        var minPosition = int.MaxValue;
        var maxPosition = -1;
        for (var source = first; source <= last; source++)
        {
            var position = positions[source];
            if (position < 0)
                continue;
            minPosition = Math.Min(minPosition, position);
            maxPosition = Math.Max(maxPosition, position);
        }
        if (maxPosition < 0)
            return false;

        // Resume from the nearest tokenized line above, or restart a bounded distance above the range.
        var start = minPosition;
        IStateStack? state = null;
        var probe = minPosition - 1;
        while (probe >= 0 && probe >= minPosition - WalkBack && done.Get(probe) == null)
            probe--;
        if (probe >= 0 && done.Get(probe) != null)
        {
            start = probe + 1;
            state = states.Get(probe);
        }
        else
            start = Math.Max(0, minPosition - WalkBack);

        var changed = false;
        var previousLine = start > 0 ? LineOf(document.Sources[side[start - 1]], oldSide) : -1;
        for (var position = start; position <= maxPosition; position++)
        {
            var row = document.Sources[side[position]];
            if (done.Get(position) != null)
            {
                state = states.Get(position);
                previousLine = LineOf(row, oldSide);
                // Sources arrived after this row was colored from patch text: nothing better will come for it.
                if (!contextWillCome && OwnsColors(row, oldSide) && !tokens.IsFinal(row.SourceIndex))
                {
                    tokens.Final.Set(row.SourceIndex, Boxed);
                    changed = true;
                }
                continue;
            }
            if ((position - start) % 64 == 63 && HasNewerRequest)
                break;

            var line = LineOf(row, oldSide);
            if (line != previousLine + 1)
                state = null;
            previousLine = line;

            SyntaxSpan[] spans;
            if (row.Text.Length > MaxLineLength)
            {
                spans = [];
                state = null;
            }
            else
            {
                var result = grammar.TokenizeLine(row.Text, state, TimeSpan.FromMilliseconds(_warm ? 25 : 300));
                _warm = true;
                state = result.RuleStack;
                spans = Convert(result.Tokens, row.Text.Length);
            }
            // Context rows take the new side's colors; the old side stores only removed lines. Context colors win.
            if (OwnsColors(row, oldSide) && !tokens.IsFinal(row.SourceIndex))
            {
                tokens.Spans.Set(row.SourceIndex, spans);
                if (!contextWillCome || row.Text.Length > MaxLineLength)
                    tokens.Final.Set(row.SourceIndex, Boxed);
            }
            if (state != null)
                states.Set(position, state);
            done.Set(position, Boxed);
            changed = true;
        }
        return changed;
    }

    /// <summary>
    /// Advances the side's forward tokenizer to the last line the range needs and colors every row on the way whose
    /// line it reaches. Yields to a newer request every 64 lines; the next request resumes where this one stopped.
    /// </summary>
    private void AdvanceContext(ComparisonDocument document, IGrammar grammar, ContextSource source, bool oldSide, int first, int last)
    {
        var tokens = document.Tokens;
        var side = oldSide ? document.OldSide : document.NewSide;
        var target = 0;
        for (var index = first; index <= last; index++)
        {
            var row = document.Sources[index];
            if (OwnsColors(row, oldSide) && !tokens.IsFinal(index))
                target = Math.Max(target, LineOf(row, oldSide));
        }
        if (target == 0)
            return;
        target = Math.Min(target, source.Lines.Length);
        var colored = 0;
        while (source.Next < target)
        {
            if (colored % 64 == 63 && HasNewerRequest)
                break;
            var lineIndex = source.Next;
            var text = source.Lines[lineIndex];
            SyntaxSpan[] spans;
            IStateStack? before = source.State;
            if (text.Length > MaxLineLength)
            {
                spans = [];
                source.State = null;
            }
            else
            {
                var result = grammar.TokenizeLine(text, source.State, TimeSpan.FromMilliseconds(_warm ? 25 : 300));
                _warm = true;
                source.State = result.RuleStack;
                spans = Convert(result.Tokens, text.Length);
            }
            source.Next++;
            var lineNumber = lineIndex + 1;

            // Rows of this side are in line order: color every row on this line.
            while (source.Cursor < side.Count)
            {
                var row = document.Sources[side[source.Cursor]];
                var rowLine = LineOf(row, oldSide);
                if (rowLine > lineNumber)
                    break;
                source.Cursor++;
                if (rowLine < lineNumber || !OwnsColors(row, oldSide))
                    continue;
                var rowSpans = spans;
                if (!string.Equals(row.Text, text, StringComparison.Ordinal) && row.Text.Length <= MaxLineLength)
                {
                    // The file on disk moved on (a worktree edit): color the row's own text with the state above it.
                    var own = grammar.TokenizeLine(row.Text, before, TimeSpan.FromMilliseconds(25));
                    rowSpans = Convert(own.Tokens, row.Text.Length);
                }
                tokens.Spans.Set(row.SourceIndex, rowSpans);
                tokens.Final.Set(row.SourceIndex, Boxed);
            }
            if (++colored % 256 == 0)
                tokens.Publish();
        }
        // Rows past the end of the file (it changed on disk since the patch was read): color their own text.
        if (source.Next >= source.Lines.Length)
            while (source.Cursor < side.Count)
            {
                var row = document.Sources[side[source.Cursor++]];
                if (!OwnsColors(row, oldSide))
                    continue;
                var own = row.Text.Length <= MaxLineLength
                    ? Convert(grammar.TokenizeLine(row.Text, source.State, TimeSpan.FromMilliseconds(25)).Tokens, row.Text.Length)
                    : [];
                tokens.Spans.Set(row.SourceIndex, own);
                tokens.Final.Set(row.SourceIndex, Boxed);
                colored++;
            }
        if (colored > 0)
            tokens.Publish();
    }

    private static readonly object Boxed = new();

    private static int LineOf(DiffRow row, bool oldSide) => oldSide ? row.OldLine : row.NewLine;

    private static SyntaxSpan[] Convert(IToken[] tokens, int length)
    {
        var spans = new List<SyntaxSpan>(tokens.Length);
        foreach (var token in tokens)
        {
            var kind = Categorize(token.Scopes);
            var end = Math.Min(token.EndIndex, length);
            if (kind == SyntaxClass.None || token.StartIndex >= end)
                continue;
            if (spans.Count > 0 && spans[^1] is var previous && previous.Class == kind &&
                previous.Start + previous.Length == token.StartIndex)
                spans[^1] = previous with { Length = end - previous.Start };
            else
                spans.Add(new SyntaxSpan(token.StartIndex, end - token.StartIndex, kind));
        }
        return spans.ToArray();
    }

    /// <summary>R32's scope categories, with functions, tags and numbers split out to match the palette.</summary>
    public static SyntaxClass Categorize(IList<string> scopes)
    {
        for (var index = scopes.Count - 1; index >= 0; index--)
        {
            var scope = scopes[index];
            if (scope.StartsWith("comment.", StringComparison.Ordinal))
                return SyntaxClass.Comment;
            if (scope.StartsWith("string.", StringComparison.Ordinal))
                return SyntaxClass.String;
            if (scope.StartsWith("keyword.", StringComparison.Ordinal) || scope.StartsWith("storage.", StringComparison.Ordinal))
                return SyntaxClass.Keyword;
            if (scope.StartsWith("constant.", StringComparison.Ordinal))
                return SyntaxClass.Number;
            if (scope.StartsWith("entity.name.function", StringComparison.Ordinal) ||
                scope.StartsWith("support.function", StringComparison.Ordinal))
                return SyntaxClass.Function;
            if (scope.StartsWith("entity.name.tag", StringComparison.Ordinal))
                return SyntaxClass.Tag;
            if (scope.StartsWith("entity.name.", StringComparison.Ordinal) ||
                scope.StartsWith("support.type.", StringComparison.Ordinal))
                return SyntaxClass.Type;
        }
        return SyntaxClass.None;
    }

    public void Dispose()
    {
        _disposed = true;
        _signal.Release();
    }
}

/// <summary>Chunked sparse array with one writer; readers see null or a fully written value.</summary>
internal sealed class SparseArray<T> where T : class
{
    private const int Shift = 10;
    private const int Mask = (1 << Shift) - 1;
    private T?[]?[] _chunks = new T?[]?[8];

    public T? Get(int index)
    {
        if (index < 0)
            return null;
        var chunks = Volatile.Read(ref _chunks);
        var chunk = index >> Shift;
        return chunk < chunks.Length && Volatile.Read(ref chunks[chunk]) is { } items ? Volatile.Read(ref items[index & Mask]) : null;
    }

    public void Set(int index, T value)
    {
        var chunk = index >> Shift;
        var chunks = _chunks;
        if (chunk >= chunks.Length)
        {
            var grown = new T?[]?[Math.Max(chunks.Length * 2, chunk + 1)];
            Array.Copy(chunks, grown, chunks.Length);
            Volatile.Write(ref _chunks, grown);
            chunks = grown;
        }
        var items = chunks[chunk];
        if (items == null)
        {
            items = new T?[1 << Shift];
            Volatile.Write(ref chunks[chunk], items);
        }
        Volatile.Write(ref items[index & Mask], value);
    }
}
