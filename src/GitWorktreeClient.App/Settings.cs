using System.IO;
using System.Text.Json;
using GitWorktreeClient.Core;

namespace GitWorktreeClient.App;

public sealed record RecentRepository(string CommonDirectory, string MainPath, string CheckoutPath, string? Alias = null)
{
    public string Caption => Alias is { Length: > 0 } ? Alias : Path.GetFileName(MainPath.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar))
        is { Length: > 0 } name ? name : MainPath;
}

public sealed class ClientSettings
{
    public string? GitPath { get; set; }
    public string? EditorPath { get; set; }
    public string? DefaultAuthorName { get; set; }
    public string? DefaultAuthorEmail { get; set; }
    public List<GitIdentity> AuthorProfiles { get; set; } = [];
    public Dictionary<string, GitIdentity> AuthorByRepository { get; set; } = new(StringComparer.OrdinalIgnoreCase);
    public List<SavedRemoteAuthentication> RemoteAuthentications { get; set; } = [];
    public List<RecentRepository> Recent { get; set; } = [];
}

public sealed record SavedRemoteAuthentication(string CommonDirectory, string Remote, GitAuthentication Authentication);

internal sealed class SettingsStore
{
    private readonly Lazy<string> _settingsFile = new(ResolveFile);
    private readonly SemaphoreSlim _write = new(1, 1);

    public ClientSettings Read()
    {
        try
        {
            var file = _settingsFile.Value;
            if (File.Exists(file) && JsonSerializer.Deserialize<ClientSettings>(File.ReadAllText(file)) is { } settings)
            {
                var authors = new Dictionary<string, GitIdentity>(StringComparer.OrdinalIgnoreCase);
                foreach (var entry in settings.AuthorByRepository ?? [])
                    authors[Path.TrimEndingDirectorySeparator(entry.Key.Replace('/', Path.DirectorySeparatorChar))] = entry.Value;
                settings.AuthorByRepository = authors;
                settings.RemoteAuthentications ??= [];
                return settings;
            }
        }
        catch (IOException) { }
        catch (UnauthorizedAccessException) { }
        catch (JsonException) { }
        return new ClientSettings();
    }

    public async Task SaveAsync(ClientSettings settings)
    {
        var snapshot = JsonSerializer.Serialize(settings);
        await _write.WaitAsync().ConfigureAwait(false);
        try { await Task.Run(() => Write(snapshot)).ConfigureAwait(false); }
        finally { _write.Release(); }
    }

    private void Write(string snapshot)
    {
        var file = _settingsFile.Value;
        var directory = Path.GetDirectoryName(file)!;
        Directory.CreateDirectory(directory);
        var temporary = Path.Combine(directory, $"settings.{Guid.NewGuid():N}.tmp");
        try
        {
            File.WriteAllText(temporary, snapshot);
            File.Move(temporary, file, overwrite: true);
        }
        finally
        {
            File.Delete(temporary);
        }
    }

    private static string ResolveFile()
    {
        var overridePath = Environment.GetEnvironmentVariable("GIT_WORKTREE_CLIENT_SETTINGS_PATH");
        if (!string.IsNullOrWhiteSpace(overridePath) && Path.IsPathFullyQualified(overridePath))
            return overridePath;
        return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "GitWorktreeClient", "settings.json");
    }
}
