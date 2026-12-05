using System.Diagnostics;
using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Comparison;
using TextMateSharp.Grammars;
using TextMateSharp.Registry;

namespace GitWorktreeClient.Workspace.Syntax;

public enum SyntaxClass : byte { None, Comment, String, Keyword, Number, Type, Function, Tag }

public readonly record struct SyntaxSpan(int Start, int Length, SyntaxClass Class);

/// <summary>Per-document token cache filled lazily by <see cref="SyntaxService"/>. One writer (the worker).</summary>
public sealed class SyntaxTokens
{
    private readonly ComparisonDocument _document;
    internal readonly SparseArray<SyntaxSpan[]> Spans = new();
    internal readonly SparseArray<IStateStack> OldStates = new();
    internal readonly SparseArray<IStateStack> NewStates = new();
    internal readonly SparseArray<object> OldDone = new();
    internal readonly SparseArray<object> NewDone = new();
    private int _version;

    internal SyntaxTokens(ComparisonDocument document) => _document = document;

    /// <summary>Spans for a source row, or null when not tokenized yet (draw plain text).</summary>
    public SyntaxSpan[]? Get(int sourceIndex) => sourceIndex < 0 ? null : Spans.Get(sourceIndex);

    public int Version => Volatile.Read(ref _version);

    /// <summary>False when no grammar matches the file; the view then never waits for colors.</summary>
    public bool? Supported { get; internal set; }

    /// <summary>Raised on the syntax worker after a batch of lines was colored.</summary>
    public event Action<ComparisonDocument>? Updated;

    internal void Publish()
    {
        Interlocked.Increment(ref _version);
        Updated?.Invoke(_document);
    }
}

/// <summary>
/// TextMate tokenization on one background thread. Requests carry the visible source range plus lookahead;
/// the latest request wins. Tokenizer state is kept per side line so scrolling continues from a checkpoint.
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
        _options = new RegistryOptions(ThemeName.LightPlus);
        _registry = new Registry(_options);
    }

    private IGrammar? Grammar(string path)
    {
        var extension = Path.GetExtension(path);
        if (extension.Length == 0)
            return null;
        var scope = _options!.GetScopeByExtension(extension);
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

        var changed = false;
        if (newGrammar != null)
            changed |= TokenizeSide(document, newGrammar, oldSide: false, first, last);
        if (oldGrammar != null && !HasNewerRequest)
            changed |= TokenizeSide(document, oldGrammar, oldSide: true, first, last);
        if (changed)
            tokens.Publish();
    }

    private bool TokenizeSide(ComparisonDocument document, IGrammar grammar, bool oldSide, int first, int last)
    {
        var positions = oldSide ? document.OldPosition : document.NewPosition;
        var side = oldSide ? document.OldSide : document.NewSide;
        var states = oldSide ? document.Tokens.OldStates : document.Tokens.NewStates;
        var done = oldSide ? document.Tokens.OldDone : document.Tokens.NewDone;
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
            if (done.Get(position) != null)
            {
                state = states.Get(position);
                previousLine = LineOf(document.Sources[side[position]], oldSide);
                continue;
            }
            if ((position - start) % 64 == 63 && HasNewerRequest)
                break;

            var row = document.Sources[side[position]];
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
            // Context rows take the new side's colors; the old side stores only removed lines.
            if (!oldSide || row.Kind == PatchLineKind.Removed)
                document.Tokens.Spans.Set(row.SourceIndex, spans);
            if (state != null)
                states.Set(position, state);
            done.Set(position, Boxed);
            changed = true;
        }
        return changed;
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
