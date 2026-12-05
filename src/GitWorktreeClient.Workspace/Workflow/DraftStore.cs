using System.Text;
using System.Text.Json;
using GitWorktreeClient.Workspace.Settings;

namespace GitWorktreeClient.Workspace.Workflow;

/// <summary>
/// Commit message drafts per checkout (keyed by the checkout's Git directory), kept across view switches, repository
/// switches and restarts until committed. Stored beside the settings file as <c>&lt;settings&gt;.drafts.json</c>,
/// written atomically off the UI thread after a short pause in typing and when the process exits.
/// Get/Set/Remove are for the UI thread; loading and writing run on workers.
/// </summary>
public sealed class DraftStore
{
    public const int MaximumEntries = 200;
    private static readonly TimeSpan SaveDelay = TimeSpan.FromMilliseconds(400);
    private static readonly UTF8Encoding Utf8 = new(encoderShouldEmitUTF8Identifier: false);

    private readonly object _gate = new();
    private readonly Dictionary<string, Draft> _drafts = new(PathKeys.Comparer);
    private readonly TimeProvider _time;
    private ITimer? _timer;
    private string? _pending;
    private Task _writer = Task.CompletedTask;

    public DraftStore(string? file, TimeProvider? time = null)
    {
        File = file;
        _time = time ?? TimeProvider.System;
        if (file != null)
            AppDomain.CurrentDomain.ProcessExit += (_, _) => Flush();
    }

    /// <summary>The drafts file, or null for an in-memory store (tests, previews).</summary>
    public string? File { get; }

    public Task Loaded { get; private set; } = Task.CompletedTask;

    /// <summary>The drafts file next to a settings file: <c>desktop-settings.json</c> → <c>desktop-settings.drafts.json</c>.</summary>
    public static string PathBeside(string settingsFile) =>
        Path.Combine(Path.GetDirectoryName(Path.GetFullPath(settingsFile)) ?? ".", Path.GetFileNameWithoutExtension(settingsFile) + ".drafts.json");

    /// <summary>Reads the file on a worker. A damaged file is ignored (drafts are a convenience, not settings).</summary>
    public Task LoadAsync()
    {
        if (File is not { } file)
            return Loaded;
        return Loaded = Task.Run(() =>
        {
            try
            {
                if (!System.IO.File.Exists(file))
                    return;
                var json = System.IO.File.ReadAllText(file, Utf8);
                var parsed = JsonSerializer.Deserialize<Dictionary<string, Draft>>(json);
                lock (_gate)
                    foreach (var (key, draft) in parsed ?? [])
                        if (draft is { Text.Length: > 0 })
                            _drafts.TryAdd(PathKeys.Normalize(key), draft);
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or JsonException) { }
        });
    }

    public string Get(string key)
    {
        lock (_gate)
            return _drafts.TryGetValue(PathKeys.Normalize(key), out var draft) ? draft.Text : "";
    }

    public void Set(string key, string text)
    {
        key = PathKeys.Normalize(key);
        lock (_gate)
        {
            if (text.Length == 0)
            {
                if (!_drafts.Remove(key))
                    return;
            }
            else
            {
                if (_drafts.TryGetValue(key, out var existing) && existing.Text == text)
                    return;
                _drafts[key] = new Draft(text, _time.GetUtcNow());
                Trim();
            }
        }
        ScheduleSave();
    }

    public void Remove(string key) => Set(key, "");

    /// <summary>
    /// Removes the drafts of every checkout of a repository: its main checkout (Git directory = common directory) and
    /// its linked worktrees (<c>&lt;common&gt;/worktrees/&lt;name&gt;</c>). Returns how many were removed.
    /// </summary>
    public int RemoveRepository(string commonDirectory)
    {
        var common = PathKeys.Normalize(commonDirectory);
        var linked = common + Path.DirectorySeparatorChar + "worktrees" + Path.DirectorySeparatorChar;
        int removed;
        lock (_gate)
        {
            var keys = _drafts.Keys.Where(key => PathKeys.Same(key, common) || key.StartsWith(linked, PathKeys.Comparison)).ToArray();
            foreach (var key in keys)
                _drafts.Remove(key);
            removed = keys.Length;
        }
        if (removed > 0)
            ScheduleSave();
        return removed;
    }

    /// <summary>Writes pending changes now (synchronously). Safe from any thread.</summary>
    public void Flush()
    {
        lock (_gate)
        {
            _timer?.Dispose();
            _timer = null;
            _pending = Snapshot();
        }
        Write();
    }

    /// <summary>Completes when the scheduled write (if any) has finished. For tests.</summary>
    public Task WhenWrittenAsync()
    {
        lock (_gate)
            return _writer;
    }

    private void ScheduleSave()
    {
        if (File == null)
            return;
        lock (_gate)
        {
            _timer?.Dispose();
            _timer = _time.CreateTimer(_ =>
            {
                lock (_gate)
                {
                    _pending = Snapshot();
                    _writer = _writer.ContinueWith(_ => Write(), TaskScheduler.Default);
                }
            }, null, SaveDelay, Timeout.InfiniteTimeSpan);
        }
    }

    private string Snapshot() => JsonSerializer.Serialize(_drafts, new JsonSerializerOptions { WriteIndented = true });

    private void Trim()
    {
        if (_drafts.Count <= MaximumEntries)
            return;
        foreach (var key in _drafts.OrderBy(entry => entry.Value.Updated).Take(_drafts.Count - MaximumEntries).Select(entry => entry.Key).ToArray())
            _drafts.Remove(key);
    }

    private void Write()
    {
        string? snapshot;
        lock (_gate)
        {
            snapshot = _pending;
            _pending = null;
        }
        if (snapshot == null || File is not { } file)
            return;
        try
        {
            var directory = Path.GetDirectoryName(Path.GetFullPath(file))!;
            Directory.CreateDirectory(directory);
            var temporary = Path.Combine(directory, $"{Path.GetFileName(file)}.{Guid.NewGuid():N}.tmp");
            System.IO.File.WriteAllText(temporary, snapshot, Utf8);
            try { System.IO.File.Move(temporary, file, overwrite: true); }
            finally
            {
                if (System.IO.File.Exists(temporary))
                    System.IO.File.Delete(temporary);
            }
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { }
    }

    public sealed record Draft(string Text, DateTimeOffset Updated);
}
