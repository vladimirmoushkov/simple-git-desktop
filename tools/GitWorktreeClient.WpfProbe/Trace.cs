using System;
using System.Buffers;
using System.Collections.Concurrent;
using System.IO;
using System.Text.Encodings.Web;
using System.Text.Json;
using System.Threading;

namespace GitWorktreeClient.WpfProbe;

/// <summary>
/// Trace contract v1 writer. One JSON object per line; every event carries utc (Unix ms, precise system clock),
/// ev and scenario. Events are timestamped by the caller and written by a background thread so the UI thread
/// never blocks on file I/O.
/// </summary>
internal static class Trace
{
    private static readonly ConcurrentQueue<byte[]> Pending = new();
    private static readonly AutoResetEvent Signal = new(false);
    private static readonly JsonWriterOptions WriterOptions = new() { Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping };
    private static FileStream? _file;
    private static Thread? _writer;
    private static volatile bool _closing;

    public static string Scenario { get; private set; } = "";

    public static void Open(string path, string scenario)
    {
        Scenario = scenario;
        _file = new FileStream(path, FileMode.Append, FileAccess.Write, FileShare.ReadWrite | FileShare.Delete, 1 << 16);
        _writer = new Thread(WriteLoop) { IsBackground = true, Name = "bench-trace-writer" };
        _writer.Start();
    }

    /// <summary>Unix milliseconds from DateTime.UtcNow (GetSystemTimePreciseAsFileTime on Windows).</summary>
    public static double Now() => (DateTime.UtcNow.Ticks - DateTime.UnixEpoch.Ticks) / 10_000.0;

    public static void Emit(string ev, double utc, Action<Utf8JsonWriter>? fields = null)
    {
        if (_file == null)
            return;
        var buffer = new ArrayBufferWriter<byte>(256);
        using (var w = new Utf8JsonWriter(buffer, WriterOptions))
        {
            w.WriteStartObject();
            w.WriteNumber("utc", Math.Round(utc, 3));
            w.WriteString("ev", ev);
            w.WriteString("scenario", Scenario);
            try { fields?.Invoke(w); }
            catch (Exception ex) { w.WriteString("fieldError", ex.GetType().Name + ": " + ex.Message); }
            w.WriteEndObject();
        }
        var line = new byte[buffer.WrittenCount + 1];
        buffer.WrittenSpan.CopyTo(line);
        line[^1] = (byte)'\n';
        Pending.Enqueue(line);
        Signal.Set();
    }

    public static void Error(string what, Exception? ex = null) =>
        Emit("error", Now(), w =>
        {
            w.WriteString("what", what);
            if (ex != null)
                w.WriteString("exception", ex.GetType().Name + ": " + ex.Message);
        });

    /// <summary>Writes everything queued so far; used before the scenario ends the process.</summary>
    public static void Drain()
    {
        _closing = true;
        Signal.Set();
        _writer?.Join(5000);
        Flush();
    }

    private static void WriteLoop()
    {
        while (!_closing)
        {
            Signal.WaitOne(200);
            Flush();
        }
    }

    private static void Flush()
    {
        lock (Pending)
        {
            var wrote = false;
            while (Pending.TryDequeue(out var line))
            {
                _file!.Write(line);
                wrote = true;
            }
            if (wrote)
                _file!.Flush();
        }
    }
}
