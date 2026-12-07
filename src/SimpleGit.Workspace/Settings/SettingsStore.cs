using System.Globalization;
using System.Text;
using System.Text.Json;
using SimpleGit.Core;

namespace SimpleGit.Workspace.Settings;

/// <summary>
/// Loads and saves <see cref="AppSettings"/>. <see cref="Load"/> runs once, off the UI thread. <see cref="Update"/> runs
/// on the UI thread: it changes <see cref="Current"/>, takes a JSON snapshot there and hands it to one background
/// writer, which writes atomically (temp file, flush, rename) and only the newest snapshot when several are queued.
/// <para>
/// A file that is not valid JSON is kept as <c>*.corrupt-&lt;timestamp&gt;</c> and reported, never silently
/// overwritten. A file that exists but cannot be read makes the store read-only for the session.
/// </para>
/// </summary>
public sealed class SettingsStore
{
    public const int RecentLimit = 20;

    /// <summary>How long a save keeps retrying the replace of the file while something holds it (25 ms doubling to 400 ms).</summary>
    public const int ReplaceRetryMilliseconds = 2_000;

    private static readonly UTF8Encoding Utf8 = new(encoderShouldEmitUTF8Identifier: false);
    private readonly TimeProvider _time;
    private readonly object _gate = new();
    private string? _pending;
    private bool _writing;
    private Task _writer = Task.CompletedTask;

    public SettingsStore(SettingsLocation location, TimeProvider? time = null)
    {
        Location = location;
        _time = time ?? TimeProvider.System;
    }

    public SettingsLocation Location { get; }

    /// <summary>The settings in use. Read and change them on the UI thread only, through <see cref="Update"/>.</summary>
    public AppSettings Current { get; private set; } = new();

    /// <summary>Set when the file was corrupt, unreadable, or the last write failed.</summary>
    public SettingsProblem? Problem { get; private set; }

    /// <summary>True when this run adopted the pre-release builds' settings because the settings file did not exist yet.</summary>
    public bool ImportedFromPreRelease { get; private set; }

    /// <summary>True when this run adopted R32's settings because neither the settings file nor the pre-release one existed.</summary>
    public bool ImportedFromR32 { get; private set; }

    /// <summary>True when the file exists but could not be read: changes stay in memory and are never written.</summary>
    public bool IsReadOnly { get; private set; }

    /// <summary>Raised on the caller's thread after <see cref="Update"/> changed <see cref="Current"/>.</summary>
    public event Action? Changed;

    /// <summary>Raised on the writer thread when a write fails.</summary>
    public event Action<SettingsProblem>? WriteFailed;

    /// <summary>
    /// Reads the file, or on the first run imports the pre-release builds' file, else R32's (Windows). Blocking: call it
    /// off the UI thread.
    /// </summary>
    public AppSettings Load()
    {
        var file = Location.File;
        string? text;
        try
        {
            text = ReadShared(file);
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            IsReadOnly = true;
            Problem = new SettingsProblem(
                $"The settings file {file} could not be read ({ex.Message}). Changes are kept until the app closes but are not saved.", null);
            return Current = new AppSettings();
        }

        if (text != null)
        {
            if (TryParse(text) is { } settings)
                return Current = settings;
            var preserved = Preserve(file);
            Problem = preserved != null
                ? new SettingsProblem($"The settings file was damaged. It was kept as {preserved} and default settings are in use.", preserved)
                : new SettingsProblem($"The settings file {file} was damaged and could not be set aside. Default settings are in use and are not saved.", null);
            if (preserved == null)
                IsReadOnly = true;
            return Current = new AppSettings();
        }

        // First run: the older files are only read. A missing or unusable one is skipped, never repaired or set aside.
        if (Location.PreReleaseImport is { } preRelease && TryImport(preRelease) is { } fromPreRelease)
        {
            ImportedFromPreRelease = true;
            return Adopt(fromPreRelease);
        }
        if (Location.R32Import is { } r32 && TryImport(r32) is { } fromR32)
        {
            ImportedFromR32 = true;
            return Adopt(fromR32);
        }
        return Current = new AppSettings();
    }

    /// <summary>Uses imported settings and saves them to <see cref="SettingsLocation.File"/>, so the import happens once.</summary>
    private AppSettings Adopt(AppSettings imported)
    {
        Current = imported;
        Schedule(imported.Serialize());
        return Current;
    }

    /// <summary>Changes the settings and schedules a save. UI thread.</summary>
    public void Update(Action<AppSettings> change)
    {
        change(Current);
        Current.Normalize();
        var snapshot = Current.Serialize();
        if (!IsReadOnly)
            Schedule(snapshot);
        Changed?.Invoke();
    }

    /// <summary>
    /// Completes when every scheduled snapshot has been written (or has failed). A snapshot kept after a failed write is
    /// tried again first.
    /// </summary>
    public Task FlushAsync()
    {
        lock (_gate)
        {
            if (!_writing && _pending != null)
            {
                _writing = true;
                _writer = Task.Run(WriteLoop);
            }
            return _writer;
        }
    }

    /// <summary>
    /// Registers a checkout as R32 does: one entry per common directory, moved to the front, alias kept, at most
    /// <see cref="RecentLimit"/> entries. Nothing is saved when the front entry is already identical.
    /// </summary>
    public bool RememberRecent(RepositoryLocation location, string mainPath)
    {
        var existing = Current.Recent.FirstOrDefault(entry => PathKeys.Same(entry.CommonDirectory, location.CommonDirectory));
        var main = mainPath is { Length: > 0 } ? mainPath : existing?.MainPath ?? location.CommandDirectory;
        var updated = new RecentRepository(location.CommonDirectory, main, location.CommandDirectory, existing?.Alias);
        if (Current.Recent.Count > 0 && Current.Recent[0] == updated)
            return false;
        Update(settings =>
        {
            settings.Recent.RemoveAll(entry => PathKeys.Same(entry.CommonDirectory, location.CommonDirectory));
            settings.Recent.Insert(0, updated);
            if (settings.Recent.Count > RecentLimit)
                settings.Recent.RemoveRange(RecentLimit, settings.Recent.Count - RecentLimit);
        });
        return true;
    }

    /// <summary>Removes every entry with this common directory. Returns false when there was none.</summary>
    public bool RemoveRecent(string commonDirectory)
    {
        if (!Current.Recent.Any(entry => PathKeys.Same(entry.CommonDirectory, commonDirectory)))
            return false;
        Update(settings => settings.Recent.RemoveAll(entry => PathKeys.Same(entry.CommonDirectory, commonDirectory)));
        return true;
    }

    // ------------------------------------------------------------------ reading

    /// <summary>Null when the file does not exist. Opened shared so another client writing it is never blocked.</summary>
    private static string? ReadShared(string file)
    {
        try
        {
            using var stream = new FileStream(file, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
            using var reader = new StreamReader(stream, Utf8, detectEncodingFromByteOrderMarks: true);
            return reader.ReadToEnd();
        }
        catch (FileNotFoundException) { return null; }
        catch (DirectoryNotFoundException) { return null; }
    }

    private static AppSettings? TryParse(string text)
    {
        try { return AppSettings.Parse(text); }
        catch (JsonException) { return null; }
        catch (NotSupportedException) { return null; }
        catch (InvalidOperationException) { return null; }
    }

    /// <summary>An older file (pre-release or R32), read without writing, renaming or locking it. Null when missing or unusable.</summary>
    private static AppSettings? TryImport(string file)
    {
        try { return ReadShared(file) is { } text ? TryParse(text) : null; }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { return null; }
    }

    /// <summary>Renames a damaged file to <c>&lt;file&gt;.corrupt-&lt;UTC timestamp&gt;[-n]</c>; null if that fails.</summary>
    private string? Preserve(string file)
    {
        var stamp = _time.GetUtcNow().UtcDateTime.ToString("yyyyMMdd'T'HHmmss'Z'", CultureInfo.InvariantCulture);
        for (var attempt = 0; attempt < 100; attempt++)
        {
            var target = attempt == 0 ? $"{file}.corrupt-{stamp}" : $"{file}.corrupt-{stamp}-{attempt + 1}";
            if (File.Exists(target))
                continue;
            try
            {
                File.Move(file, target);
                return target;
            }
            catch (IOException) when (File.Exists(target)) { }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { return null; }
        }
        return null;
    }

    // ------------------------------------------------------------------ writing

    private void Schedule(string snapshot)
    {
        lock (_gate)
        {
            _pending = snapshot;
            if (_writing)
                return;
            _writing = true;
            _writer = Task.Run(WriteLoop);
        }
    }

    private void WriteLoop()
    {
        while (true)
        {
            string snapshot;
            lock (_gate)
            {
                if (_pending == null)
                {
                    _writing = false;
                    return;
                }
                snapshot = _pending;
                _pending = null;
            }
            try
            {
                WriteAtomic(Location.File, snapshot);
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
            {
                var problem = new SettingsProblem($"Settings could not be saved to {Location.File}: {ex.Message}", null);
                Problem = problem;
                WriteFailed?.Invoke(problem);
                lock (_gate)
                {
                    // A save is never lost: a newer snapshot already waiting is the retry; otherwise this one is kept
                    // and written by the next save (or flush).
                    if (_pending != null)
                        continue;
                    _pending = snapshot;
                    _writing = false;
                    return;
                }
            }
        }
    }

    private static void WriteAtomic(string file, string snapshot)
    {
        var directory = Path.GetDirectoryName(Path.GetFullPath(file))!;
        Directory.CreateDirectory(directory);
        var temporary = Path.Combine(directory, $"{Path.GetFileName(file)}.{Guid.NewGuid():N}.tmp");
        try
        {
            using (var stream = new FileStream(temporary, FileMode.CreateNew, FileAccess.Write, FileShare.None))
            {
                var bytes = Utf8.GetBytes(snapshot);
                stream.Write(bytes);
                stream.Flush(flushToDisk: true);
            }
            // A reader (R32, an indexer, antivirus) holding the file open makes the replace fail for a moment on
            // Windows; retry with back-off (25 ms doubling to 400 ms, about 2 s in all) instead of losing the update.
            var waited = 0;
            for (var delay = 25; ; delay = Math.Min(delay * 2, 400))
            {
                try
                {
                    File.Move(temporary, file, overwrite: true);
                    break;
                }
                catch (Exception ex) when (waited + delay <= ReplaceRetryMilliseconds && ex is IOException or UnauthorizedAccessException)
                {
                    Thread.Sleep(delay);
                    waited += delay;
                }
            }
        }
        finally
        {
            try { File.Delete(temporary); }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { }
        }
    }
}
