using System.ComponentModel;
using System.Runtime.CompilerServices;

namespace GitWorktreeClient.Workspace.Threading;

/// <summary>The one UI-thread marshalling point a frontend injects into the workflows.</summary>
public interface IUiDispatcher
{
    bool CheckAccess();
    void Post(Action action);
}

/// <summary>Runs posted actions inline. For tests and headless tools that have no UI thread.</summary>
public sealed class InlineDispatcher : IUiDispatcher
{
    public static readonly InlineDispatcher Instance = new();
    public bool CheckAccess() => true;
    public void Post(Action action) => action();
}

/// <summary>
/// "Latest request wins": each view owns one of these. Beginning a request cancels the previous one and
/// bumps the generation; a result is applied only while its ticket is still current.
/// </summary>
public sealed class LatestRequest : IDisposable
{
    private int _generation;
    private CancellationTokenSource? _current;

    public int Generation => Volatile.Read(ref _generation);

    public RequestTicket Begin()
    {
        var next = new CancellationTokenSource();
        var previous = Interlocked.Exchange(ref _current, next);
        var generation = Interlocked.Increment(ref _generation);
        Retire(previous);
        return new RequestTicket(this, generation, next.Token);
    }

    public void Cancel()
    {
        Interlocked.Increment(ref _generation);
        Retire(Interlocked.Exchange(ref _current, null));
    }

    public bool IsCurrent(int generation) => Volatile.Read(ref _generation) == generation;

    private static void Retire(CancellationTokenSource? source)
    {
        if (source == null)
            return;
        try { source.Cancel(); }
        catch (ObjectDisposedException) { }
        // Disposal is left to the GC: in-flight readers may still register on the token.
    }

    public void Dispose() => Cancel();
}

public readonly record struct RequestTicket(LatestRequest Owner, int Generation, CancellationToken Token)
{
    public bool IsCurrent => Owner.IsCurrent(Generation) && !Token.IsCancellationRequested;
}

public abstract class ObservableObject : INotifyPropertyChanged
{
    public event PropertyChangedEventHandler? PropertyChanged;

    protected bool Set<T>(ref T field, T value, [CallerMemberName] string? name = null)
    {
        if (EqualityComparer<T>.Default.Equals(field, value))
            return false;
        field = value;
        PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(name));
        return true;
    }

    protected void Raise([CallerMemberName] string? name = null) =>
        PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(name));
}
