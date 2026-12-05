using System.ComponentModel;
using System.Diagnostics;
using System.Globalization;
using System.Text;

namespace GitWorktreeClient.Core;

/// <summary>A helper could not answer (not started, died, timed out, protocol error). The caller uses another route.</summary>
internal sealed class HelperUnavailableException(string message, Exception? inner = null) : Exception(message, inner);

/// <summary>Buffered reads with exact framing over a helper's standard output.</summary>
internal sealed class HelperOutput(Stream stream)
{
    private readonly byte[] _buffer = new byte[64 * 1024];
    private int _start, _end;

    private async ValueTask FillAsync(CancellationToken token)
    {
        if (_start == _end)
        {
            _start = _end = 0;
        }
        else if (_end == _buffer.Length)
        {
            Buffer.BlockCopy(_buffer, _start, _buffer, 0, _end - _start);
            _end -= _start;
            _start = 0;
        }
        var read = await stream.ReadAsync(_buffer.AsMemory(_end), token).ConfigureAwait(false);
        if (read == 0)
            throw new HelperUnavailableException("The Git helper closed its output.");
        _end += read;
    }

    public async ValueTask<byte> PeekAsync(CancellationToken token)
    {
        if (_start == _end)
            await FillAsync(token).ConfigureAwait(false);
        return _buffer[_start];
    }

    /// <summary>Bytes up to (not including) <paramref name="delimiter"/>; the delimiter is consumed.</summary>
    public async ValueTask<byte[]> ReadUntilAsync(byte delimiter, int limit, CancellationToken token)
    {
        using var collected = new MemoryStream();
        while (true)
        {
            if (_start == _end)
                await FillAsync(token).ConfigureAwait(false);
            var found = Array.IndexOf(_buffer, delimiter, _start, _end - _start);
            var take = (found < 0 ? _end : found) - _start;
            if (collected.Length + take > limit)
                throw new HelperUnavailableException("The Git helper returned an oversized record.");
            collected.Write(_buffer, _start, take);
            _start += take;
            if (found >= 0)
            {
                _start++;
                return collected.ToArray();
            }
        }
    }

    public async ValueTask ReadExactlyAsync(Memory<byte> destination, CancellationToken token)
    {
        while (destination.Length > 0)
        {
            if (_start == _end)
            {
                // Large payloads go straight from the pipe to the destination.
                if (destination.Length >= _buffer.Length)
                {
                    var direct = await stream.ReadAsync(destination, token).ConfigureAwait(false);
                    if (direct == 0)
                        throw new HelperUnavailableException("The Git helper closed its output.");
                    destination = destination[direct..];
                    continue;
                }
                await FillAsync(token).ConfigureAwait(false);
            }
            var take = Math.Min(destination.Length, _end - _start);
            _buffer.AsMemory(_start, take).CopyTo(destination);
            _start += take;
            destination = destination[take..];
        }
    }
}

/// <summary>
/// One long-lived Git process answering requests on standard input/output, one request at a time.
/// A request that is cancelled, times out or sees anything unexpected kills the process: no partial
/// response can be read by the next request. The pool starts a new process when needed.
/// </summary>
internal abstract class GitHelper : IDisposable
{
    public static readonly TimeSpan RequestTimeout = TimeSpan.FromSeconds(30);
    protected static readonly UTF8Encoding Utf8 = new(false);
    private readonly Process _process;
    private readonly IReadOnlyList<string> _args;
    private readonly long _started = Stopwatch.GetTimestamp();
    private readonly SemaphoreSlim _gate = new(1, 1);
    private int _broken;

    protected GitHelper(Process process, IReadOnlyList<string> args, string stamp)
    {
        _process = process;
        _args = args;
        Stamp = stamp;
        Input = process.StandardInput.BaseStream;
        Output = new HelperOutput(process.StandardOutput.BaseStream);
        // Diagnostics are drained and dropped so a chatty helper never blocks on a full pipe.
        _ = process.StandardError.BaseStream.CopyToAsync(Stream.Null);
        HelperRegistry.Add(process);
    }

    protected Stream Input { get; }
    protected HelperOutput Output { get; }
    public string Stamp { get; }
    public long LastUse { get; private set; } = Stopwatch.GetTimestamp();
    public int ProcessId => _process.Id;

    public bool IsUsable
    {
        get
        {
            if (Volatile.Read(ref _broken) != 0)
                return false;
            try { return !_process.HasExited; }
            catch (InvalidOperationException) { return false; }
        }
    }

    /// <summary>Runs one request/response exchange exclusively; any failure breaks the helper.</summary>
    protected async Task<T> ExchangeAsync<T>(Func<CancellationToken, Task<T>> exchange, CancellationToken token)
    {
        await _gate.WaitAsync(token).ConfigureAwait(false);
        try
        {
            if (!IsUsable)
                throw new HelperUnavailableException("The Git helper has stopped.");
            using var limit = CancellationTokenSource.CreateLinkedTokenSource(token);
            limit.CancelAfter(RequestTimeout);
            // Pipe reads are not reliably cancellable; killing the process ends them.
            using var registration = limit.Token.Register(static state => ((GitHelper)state!).Break(), this);
            try
            {
                var result = await exchange(limit.Token).ConfigureAwait(false);
                LastUse = Stopwatch.GetTimestamp();
                return result;
            }
            catch (Exception ex) when (ex is not HelperUnavailableException)
            {
                Break();
                if (token.IsCancellationRequested)
                    throw new OperationCanceledException(token);
                throw new HelperUnavailableException("The Git helper failed.", ex);
            }
            catch (HelperUnavailableException)
            {
                Break();
                if (token.IsCancellationRequested)
                    throw new OperationCanceledException(token);
                throw;
            }
        }
        finally
        {
            _gate.Release();
        }
    }

    protected async Task WriteAsync(string request, CancellationToken token)
    {
        var bytes = Utf8.GetBytes(request);
        await Input.WriteAsync(bytes, token).ConfigureAwait(false);
        await Input.FlushAsync(token).ConfigureAwait(false);
    }

    private void Break()
    {
        if (Interlocked.Exchange(ref _broken, 1) != 0)
            return;
        Stop(kill: true);
    }

    private void Stop(bool kill)
    {
        try
        {
            if (!kill)
            {
                // Closing standard input ends the batch loop; Git exits by itself.
                Input.Dispose();
                if (_process.WaitForExit(2000))
                    return;
            }
            if (!_process.HasExited)
                _process.Kill(entireProcessTree: true);
        }
        catch (Exception ex) when (ex is InvalidOperationException or Win32Exception or IOException or NotSupportedException) { }
    }

    public void Dispose()
    {
        Interlocked.Exchange(ref _broken, 1);
        Stop(kill: false);
        HelperRegistry.Remove(_process);
        if (GitProcessObserver.Completed != null)
            GitProcessObserver.Report(_args, _started, _process);
        _process.Dispose();
        _gate.Dispose();
    }
}

/// <summary><c>git cat-file --batch-command -Z</c>: object type, size and content by name.</summary>
internal sealed class CatFileHelper(Process process, IReadOnlyList<string> args, string stamp) : GitHelper(process, args, stamp)
{
    public static readonly string[] Arguments = ["cat-file", "--batch-command", "-Z"];

    public sealed record ObjectInfo(string Id, string Type, long Size);

    /// <summary>Type and size of <paramref name="name"/>, or null when Git reports it missing or ambiguous.</summary>
    public Task<ObjectInfo?> InfoAsync(string name, CancellationToken token) =>
        ExchangeAsync(async limit => await ReadInfoAsync(name, limit).ConfigureAwait(false), token);

    /// <summary>
    /// Content of <paramref name="name"/> when it is a blob of at most <paramref name="maxSize"/> bytes.
    /// The second request names the object ID from the first, so both describe the same immutable object.
    /// </summary>
    public Task<(ObjectInfo? Info, byte[]? Content)> ReadBlobAsync(string name, long maxSize, CancellationToken token) =>
        ExchangeAsync<(ObjectInfo?, byte[]?)>(async limit =>
        {
            var info = await ReadInfoAsync(name, limit).ConfigureAwait(false);
            if (info is not { Type: "blob" } || info.Size > maxSize)
                return (info, null);
            await WriteAsync($"contents {info.Id}\0", limit).ConfigureAwait(false);
            var header = await ReadHeaderAsync(info.Id, limit).ConfigureAwait(false);
            if (header != info)
                throw new HelperUnavailableException("The Git helper answered for another object.");
            var content = new byte[info.Size];
            await Output.ReadExactlyAsync(content, limit).ConfigureAwait(false);
            if ((await Output.ReadUntilAsync(0, 0, limit).ConfigureAwait(false)).Length != 0)
                throw new HelperUnavailableException("The Git helper's content was not terminated.");
            return (info, content);
        }, token);

    private async Task<ObjectInfo?> ReadInfoAsync(string name, CancellationToken token)
    {
        if (name.Length == 0 || name.Contains('\0'))
            throw new ArgumentException("Invalid object name.", nameof(name));
        await WriteAsync($"info {name}\0", token).ConfigureAwait(false);
        return await ReadHeaderAsync(name, token).ConfigureAwait(false);
    }

    private async Task<ObjectInfo?> ReadHeaderAsync(string name, CancellationToken token)
    {
        var header = Utf8.GetString(await Output.ReadUntilAsync(0, 64 * 1024, token).ConfigureAwait(false));
        if (header == $"{name} missing" || header == $"{name} ambiguous")
            return null;
        var sizeAt = header.LastIndexOf(' ');
        var typeAt = sizeAt > 0 ? header.LastIndexOf(' ', sizeAt - 1) : -1;
        if (typeAt is not (40 or 64) || header.AsSpan(0, typeAt).IndexOfAnyExcept("0123456789abcdef") >= 0 ||
            !long.TryParse(header.AsSpan(sizeAt + 1), NumberStyles.None, CultureInfo.InvariantCulture, out var size) ||
            header[(typeAt + 1)..sizeAt] is not ("blob" or "tree" or "commit" or "tag"))
            throw new HelperUnavailableException("The Git helper returned an unexpected header.");
        return new ObjectInfo(header[..typeAt], header[(typeAt + 1)..sizeAt], size);
    }
}

/// <summary>
/// <c>git diff-tree --stdin -r -z -M -l500 --root --always</c>: changed files of a commit against one parent
/// (or the empty tree for a root commit), with Git's own rename detection. Each request is followed by a
/// line that is not an object ID; diff-tree echoes such lines verbatim and flushes, which ends the response.
/// </summary>
internal sealed class DiffTreeHelper(Process process, IReadOnlyList<string> args, string stamp) : GitHelper(process, args, stamp)
{
    public static readonly string[] Arguments = ["diff-tree", "--stdin", "-r", "-z", "-M", "-l500", "--root", "--always"];
    private long _sequence;

    public sealed record RawChange(string SourceMode, string TargetMode, char Status, string Path, string? OldPath);

    public Task<IReadOnlyList<RawChange>> ChangesAsync(string commit, string? parent, CancellationToken token) =>
        ExchangeAsync<IReadOnlyList<RawChange>>(async limit =>
        {
            var sentinel = $"#gwc-{Interlocked.Increment(ref _sequence)}";
            await WriteAsync((parent == null ? commit : $"{commit} {parent}") + "\n" + sentinel + "\n", limit).ConfigureAwait(false);
            var header = Utf8.GetString(await Output.ReadUntilAsync(0, 128, limit).ConfigureAwait(false));
            if (!header.Equals(commit, StringComparison.OrdinalIgnoreCase))
                throw new HelperUnavailableException("The Git helper answered for another commit.");

            var changes = new List<RawChange>();
            while (true)
            {
                var next = await Output.PeekAsync(limit).ConfigureAwait(false);
                if (next == (byte)'#')
                {
                    var echo = Utf8.GetString(await Output.ReadUntilAsync((byte)'\n', 128, limit).ConfigureAwait(false));
                    if (echo != sentinel)
                        throw new HelperUnavailableException("The Git helper's response was not terminated.");
                    return changes;
                }
                if (next != (byte)':')
                    throw new HelperUnavailableException("The Git helper returned an unexpected record.");

                // ":<src mode> <dst mode> <src id> <dst id> <status>\0<path>\0[<path>\0]"
                var record = Utf8.GetString(await Output.ReadUntilAsync(0, 256, limit).ConfigureAwait(false)).Split(' ');
                if (record.Length != 5 || record[4].Length == 0)
                    throw new HelperUnavailableException("The Git helper returned an unexpected record.");
                var first = Utf8.GetString(await Output.ReadUntilAsync(0, 1 << 20, limit).ConfigureAwait(false));
                var status = record[4][0];
                if (status is 'R' or 'C')
                {
                    var second = Utf8.GetString(await Output.ReadUntilAsync(0, 1 << 20, limit).ConfigureAwait(false));
                    changes.Add(new RawChange(record[0][1..], record[1], status, second, first));
                }
                else
                    changes.Add(new RawChange(record[0][1..], record[1], status, first, null));
            }
        }, token);
}

/// <summary>Live helper processes, stopped when the process exits (they also exit on end of input).</summary>
internal static class HelperRegistry
{
    private static readonly HashSet<Process> Live = [];

    static HelperRegistry() => AppDomain.CurrentDomain.ProcessExit += (_, _) => StopAll();

    public static void Add(Process process)
    {
        lock (Live)
            Live.Add(process);
    }

    public static void Remove(Process process)
    {
        lock (Live)
            Live.Remove(process);
    }

    public static int Count
    {
        get
        {
            lock (Live)
                return Live.Count;
        }
    }

    private static void StopAll()
    {
        Process[] running;
        lock (Live)
            running = [.. Live];
        foreach (var process in running)
        {
            try
            {
                if (!process.HasExited)
                    process.Kill(entireProcessTree: true);
            }
            catch (Exception ex) when (ex is InvalidOperationException or Win32Exception or NotSupportedException) { }
        }
    }
}
