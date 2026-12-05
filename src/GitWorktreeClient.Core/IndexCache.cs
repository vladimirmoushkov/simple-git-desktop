using System.Collections.Concurrent;

namespace GitWorktreeClient.Core;

/// <summary>Parsed index files, reused while the file's length and write time are unchanged.</summary>
internal sealed class IndexCache
{
    private readonly ConcurrentDictionary<string, GitIndexFile> _files = new(StringComparer.Ordinal);

    public GitIndexFile? Read(string path)
    {
        var info = new FileInfo(path);
        if (!info.Exists)
        {
            _files.TryRemove(path, out _);
            return null;
        }
        if (_files.TryGetValue(path, out var cached) && cached.Length == info.Length && cached.WriteTimeUtc == info.LastWriteTimeUtc)
            return cached;
        var file = GitIndexFile.Read(path);
        if (file == null)
            _files.TryRemove(path, out _);
        else if (_files.Count < 64)
            _files[path] = file;
        return file;
    }

    public void Forget(string path) => _files.TryRemove(path, out _);
}
