using System.Text.Json;
using System.Text.Json.Nodes;
using GitWorktreeClient.Core;

namespace GitWorktreeClient.Workspace.Workflow;

public sealed record RecentRepository(string CommonDirectory, string MainPath, string CheckoutPath, string? Alias = null);

/// <summary>
/// The "Recent" part of the R32 settings file (same JSON shape). Read from
/// <c>GIT_WORKTREE_CLIENT_SETTINGS_PATH</c> when set, otherwise the default location. The prototype writes only
/// to an explicitly overridden file, so it never edits the R32 client's own settings.
/// </summary>
public sealed class WorkspaceSettings
{
    private readonly string _file;
    private readonly bool _writable;
    private readonly SemaphoreSlim _write = new(1, 1);

    public WorkspaceSettings()
    {
        var overridePath = Environment.GetEnvironmentVariable("GIT_WORKTREE_CLIENT_SETTINGS_PATH");
        _writable = !string.IsNullOrWhiteSpace(overridePath) && Path.IsPathFullyQualified(overridePath);
        _file = _writable ? overridePath! : Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "GitWorktreeClient", "settings.json");
    }

    public IReadOnlyList<RecentRepository> ReadRecent()
    {
        try
        {
            if (!File.Exists(_file) || JsonNode.Parse(File.ReadAllText(_file)) is not JsonObject root ||
                root["Recent"] is not JsonArray recent)
                return [];
            return recent.OfType<JsonObject>().Select(entry => new RecentRepository(
                    (string?)entry["CommonDirectory"] ?? "", (string?)entry["MainPath"] ?? "",
                    (string?)entry["CheckoutPath"] ?? "", (string?)entry["Alias"]))
                .Where(entry => entry.CommonDirectory.Length > 0).ToArray();
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or JsonException or InvalidOperationException)
        {
            return [];
        }
    }

    public async Task RememberAsync(RepositoryLocation location, string mainPath)
    {
        if (!_writable)
            return;
        await _write.WaitAsync().ConfigureAwait(false);
        try
        {
            await Task.Run(() =>
            {
                JsonObject root;
                try { root = File.Exists(_file) && JsonNode.Parse(File.ReadAllText(_file)) is JsonObject parsed ? parsed : new JsonObject(); }
                catch (JsonException) { root = new JsonObject(); }
                var recent = root["Recent"] as JsonArray ?? new JsonArray();
                var comparison = OperatingSystem.IsWindows() ? StringComparison.OrdinalIgnoreCase : StringComparison.Ordinal;
                if (recent.Count > 0 && recent[0] is JsonObject first &&
                    string.Equals((string?)first["CommonDirectory"], location.CommonDirectory, comparison) &&
                    string.Equals((string?)first["CheckoutPath"], location.CommandDirectory, comparison))
                    return;
                for (var index = recent.Count - 1; index >= 0; index--)
                    if (recent[index] is JsonObject entry && string.Equals((string?)entry["CommonDirectory"], location.CommonDirectory, comparison))
                        recent.RemoveAt(index);
                recent.Insert(0, new JsonObject
                {
                    ["CommonDirectory"] = location.CommonDirectory,
                    ["MainPath"] = mainPath,
                    ["CheckoutPath"] = location.CommandDirectory,
                    ["Alias"] = null
                });
                root["Recent"] = recent;
                Directory.CreateDirectory(Path.GetDirectoryName(_file)!);
                var temporary = _file + $".{Guid.NewGuid():N}.tmp";
                File.WriteAllText(temporary, root.ToJsonString());
                File.Move(temporary, _file, overwrite: true);
            }).ConfigureAwait(false);
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { }
        finally { _write.Release(); }
    }
}
