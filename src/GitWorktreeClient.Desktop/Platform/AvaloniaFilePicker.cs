using Avalonia.Controls;
using Avalonia.Platform.Storage;
using Avalonia.Threading;
using GitWorktreeClient.Workspace.Platform;

namespace GitWorktreeClient.Desktop.Platform;

/// <summary>Native folder, open and save pickers through <see cref="TopLevel.StorageProvider"/>; null on cancel.</summary>
public sealed class AvaloniaFilePicker(Func<TopLevel?> top) : IFilePicker
{
    public Task<string?> PickFolderAsync(string title, string? startDirectory = null) =>
        OnUiThread(async storage =>
        {
            var folders = await storage.OpenFolderPickerAsync(new FolderPickerOpenOptions
            {
                Title = title,
                AllowMultiple = false,
                SuggestedStartLocation = await StartAsync(storage, startDirectory)
            });
            return folders.Count > 0 ? folders[0].TryGetLocalPath() : null;
        });

    public Task<string?> PickFileAsync(string title, string? startDirectory = null, IReadOnlyList<FileFilter>? filters = null) =>
        OnUiThread(async storage =>
        {
            var files = await storage.OpenFilePickerAsync(new FilePickerOpenOptions
            {
                Title = title,
                AllowMultiple = false,
                SuggestedStartLocation = await StartAsync(storage, startDirectory),
                FileTypeFilter = Types(filters)
            });
            return files.Count > 0 ? files[0].TryGetLocalPath() : null;
        });

    public Task<string?> PickSaveFileAsync(string title, string? suggestedName = null, string? startDirectory = null,
        IReadOnlyList<FileFilter>? filters = null) =>
        OnUiThread(async storage =>
        {
            var types = Types(filters);
            var file = await storage.SaveFilePickerAsync(new FilePickerSaveOptions
            {
                Title = title,
                SuggestedFileName = suggestedName,
                SuggestedStartLocation = await StartAsync(storage, startDirectory),
                FileTypeChoices = types,
                DefaultExtension = DefaultExtension(filters),
                ShowOverwritePrompt = true
            });
            return file?.TryGetLocalPath();
        });

    private async Task<string?> OnUiThread(Func<IStorageProvider, Task<string?>> pick) =>
        await Dispatcher.UIThread.InvokeAsync(async () =>
        {
            var storage = top()?.StorageProvider;
            if (storage == null || !storage.CanOpen && !storage.CanSave && !storage.CanPickFolder)
                throw new InvalidOperationException("File dialogs are not available.");
            return await pick(storage);
        });

    private static async Task<IStorageFolder?> StartAsync(IStorageProvider storage, string? directory)
    {
        if (string.IsNullOrWhiteSpace(directory) || !Directory.Exists(directory))
            return null;
        try { return await storage.TryGetFolderFromPathAsync(directory); }
        catch (Exception ex) when (ex is ArgumentException or UriFormatException or IOException) { return null; }
    }

    private static List<FilePickerFileType>? Types(IReadOnlyList<FileFilter>? filters) =>
        filters is { Count: > 0 }
            ? filters.Select(filter => new FilePickerFileType(filter.Name) { Patterns = filter.Patterns.ToList() }).ToList()
            : null;

    private static string? DefaultExtension(IReadOnlyList<FileFilter>? filters) =>
        filters?.SelectMany(filter => filter.Patterns)
            .FirstOrDefault(pattern => pattern.StartsWith("*.", StringComparison.Ordinal) && pattern.IndexOf('*', 1) < 0)?[2..];
}
