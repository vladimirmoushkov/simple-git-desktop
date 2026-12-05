using System.IO;
using GitWorktreeClient.Core;

namespace GitWorktreeClient.App;

internal sealed record ToolCatalog(IReadOnlyList<string> Git, IReadOnlyList<string> Editors)
{
    public static ToolCatalog Discover()
    {
        string[] editorNames = ["Code.exe", "Code - Insiders.exe", "VSCodium.exe", "Cursor.exe", "rider64.exe", "sublime_text.exe"];
        string[] editorLocations = ["Microsoft VS Code/Code.exe", "Microsoft VS Code Insiders/Code - Insiders.exe",
            "VSCodium/VSCodium.exe", "cursor/Cursor.exe", "Sublime Text/sublime_text.exe"];
        var local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        var programFiles = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles);
        var roots = new[] { Path.Combine(local, "Programs"), programFiles,
            Environment.GetFolderPath(Environment.SpecialFolder.ProgramFilesX86) };
        var path = (Environment.GetEnvironmentVariable("PATH") ?? "").Split(Path.PathSeparator, StringSplitOptions.RemoveEmptyEntries)
            .Select(directory => directory.Trim().Trim('"')).Where(Path.IsPathFullyQualified);
        var candidates = path.SelectMany(directory => editorNames.Select(name => Path.Combine(directory, name)))
            .Concat(roots.Where(root => root.Length != 0).SelectMany(root => editorLocations.Select(file => Path.Combine(root, file))))
            .Append(Path.Combine(local, "JetBrains", "Toolbox", "apps", "rider", "bin", "rider64.exe"))
            .Concat(RiderInstallations(programFiles));
        return new ToolCatalog(GitRepository.FindGitExecutables(),
            candidates.Where(File.Exists).Select(Path.GetFullPath).Distinct(StringComparer.OrdinalIgnoreCase).ToArray());
    }

    private static IReadOnlyList<string> RiderInstallations(string directory)
    {
        try
        {
            var root = Path.Combine(directory, "JetBrains");
            return Directory.Exists(root) ? Directory.EnumerateDirectories(root, "JetBrains Rider*")
                .Select(path => Path.Combine(path, "bin", "rider64.exe")).ToArray() : [];
        }
        catch (IOException) { return []; }
        catch (UnauthorizedAccessException) { return []; }
    }
}
