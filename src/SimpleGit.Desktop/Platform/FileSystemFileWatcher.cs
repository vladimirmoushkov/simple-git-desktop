using SimpleGit.Workspace.Platform;

namespace SimpleGit.Desktop.Platform;

/// <summary>
/// <see cref="IFileWatcher"/> over <see cref="FileSystemWatcher"/>: ReadDirectoryChangesW on Windows, FSEvents on macOS,
/// inotify on Linux (one watch per folder; when the system's limit is reached the watcher reports an error, which counts as
/// "anything may have changed"). Names, writes, sizes and attributes are watched; reads are not (no last-access events).
/// </summary>
public sealed class FileSystemFileWatcher : IFileWatcher
{
    /// <summary>The largest buffer Windows accepts for a network share is 64 KiB; locally it holds about 4,000 events.</summary>
    private const int BufferBytes = 64 * 1024;

    public IDisposable Watch(string directory, Action<string?> changed)
    {
        var watcher = new FileSystemWatcher(directory)
        {
            IncludeSubdirectories = true,
            InternalBufferSize = BufferBytes,
            NotifyFilter = NotifyFilters.FileName | NotifyFilters.DirectoryName | NotifyFilters.LastWrite | NotifyFilters.Size |
                           NotifyFilters.Attributes | NotifyFilters.CreationTime
        };
        try
        {
            watcher.Changed += (_, e) => changed(e.FullPath);
            watcher.Created += (_, e) => changed(e.FullPath);
            watcher.Deleted += (_, e) => changed(e.FullPath);
            watcher.Renamed += (_, e) =>
            {
                changed(e.OldFullPath);
                changed(e.FullPath);
            };
            // Overflow (InternalBufferOverflowException) or a failure: events were lost.
            watcher.Error += (_, _) => changed(null);
            watcher.EnableRaisingEvents = true;
            return watcher;
        }
        catch
        {
            watcher.Dispose();
            throw;
        }
    }
}
