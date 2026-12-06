using System.Collections.Concurrent;

namespace GitWorktreeClient.Core;

/// <summary>
/// Per-repository choice between an in-process read and Git's own command, by measurement.
/// The cheaper route (exponentially weighted mean of observed wall times) is used; the other route is
/// re-measured every <see cref="ProbeInterval"/> reads so the choice follows load and repository growth.
/// A native read that declines (a guard failed) counts as infinitely slow until the next probe.
/// The first native read of a repository is a warm-up: it pays one-time costs (loading libgit2 and opening the handle,
/// filling the index cache, JIT, a cold file cache, and at startup the UI framework's own initialization on the same
/// CPUs), so the next read is native again and replaces it before the routes are compared. Without that, one slow first
/// read sent every later refresh of a small checkout through a process start.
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
        public int NativeSamples;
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
            // Measure native once more after the warm-up read (a declined read is a guard, not a timing).
            if (timings.NativeSamples == 1 && !double.IsPositiveInfinity(native))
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
            {
                timings.NativeSamples++;
                // The second native sample replaces the warm-up sample instead of blending with it.
                timings.Native = timings.NativeSamples == 2 && timings.Native is { } warmUp && !double.IsPositiveInfinity(warmUp)
                    ? milliseconds
                    : Blend(timings.Native, milliseconds);
            }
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
