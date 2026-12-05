using System.Collections.Concurrent;

namespace GitWorktreeClient.Core;

/// <summary>
/// Per-repository choice between an in-process read and Git's own command, by measurement.
/// The cheaper route (exponentially weighted mean of observed wall times) is used; the other route is
/// re-measured every <see cref="ProbeInterval"/> reads so the choice follows load and repository growth.
/// A native read that declines (a guard failed) counts as infinitely slow until the next probe.
/// </summary>
internal sealed class RouteSelector(double nativeFastEnoughMs)
{
    public const int ProbeInterval = 16;
    private const double Weight = 0.3;
    private readonly ConcurrentDictionary<string, Timings> _repositories = new(StringComparer.Ordinal);

    private sealed class Timings
    {
        public double? Native;
        public double? Command;
        public int Reads;
    }

    /// <summary>True when the next read of <paramref name="key"/> should try the native route.</summary>
    public bool PreferNative(string key)
    {
        var timings = _repositories.GetOrAdd(key, static _ => new Timings());
        lock (timings)
        {
            var read = ++timings.Reads;
            if (timings.Native is not { } native)
                return true;
            // A process-based read cannot be faster than starting a process; do not probe it then.
            if (native <= nativeFastEnoughMs)
                return true;
            if (timings.Command is not { } command)
                return false;
            var preferNative = native <= command;
            return read % ProbeInterval == 0 ? !preferNative : preferNative;
        }
    }

    public void Record(string key, bool native, double milliseconds)
    {
        var timings = _repositories.GetOrAdd(key, static _ => new Timings());
        lock (timings)
        {
            if (native)
                timings.Native = Blend(timings.Native, milliseconds);
            else
                timings.Command = Blend(timings.Command, milliseconds);
        }
    }

    public (double? Native, double? Command) Snapshot(string key) =>
        _repositories.TryGetValue(key, out var timings) ? (timings.Native, timings.Command) : (null, null);

    public void Forget(string key) => _repositories.TryRemove(key, out _);

    private static double Blend(double? previous, double sample) =>
        previous is { } value && !double.IsPositiveInfinity(value) ? value + Weight * (sample - value) : sample;
}
