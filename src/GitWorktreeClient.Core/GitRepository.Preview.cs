using System.Text;
using LibGit2Sharp;

namespace GitWorktreeClient.Core;

public sealed partial class GitRepository
{
    private const int SmallWorkingFileLimit = 64 * 1024;
    private const int SmallWorkingLineLimit = 2500;


    private static readonly UTF8Encoding PreviewEncoding = new(false, true);

    internal string? TryReadSmallWorkingPatch(RepositoryLocation checkout, DiffRequest request, CancellationToken token)
    {
        try
        {
            if (_git.StandardAttributeFiles() is not { } systemFiles ||
                !TryGetWorkingFile(request, ReadOptions.NativePatchByteLimit, out var file))
                return null;

            var writeTime = file.LastWriteTimeUtc;
            var length = file.Length;
            var indexPath = Path.Combine(checkout.GitDirectory, "index");
            var indexWrite = File.GetLastWriteTimeUtc(indexPath);
            token.ThrowIfCancellationRequested();

            using var lease = _handles.Open(checkout.WorktreePath!, checkout);
            var repo = lease.Repository;
            var paths = PathText.For(repo);
            if (!PathText.Same(repo.Info.WorkingDirectory, checkout.WorktreePath!, paths) ||
                !PathText.Same(repo.Info.Path, checkout.GitDirectory, paths) ||
                repo.Config.Get<string>("core.attributesfile") != null ||
                repo.Config.Get<int>("diff.interhunkcontext")?.Value > 0 ||
                repo.Config.Get<string>("core.bigfilethreshold") != null ||
                repo.Config.Get<string>("core.abbrev") != null || GitPatchFormat.NeedsQuoting(request.Path) ||
                GitAbbreviation.Cached(checkout.CommonDirectory) is not { } abbreviation ||
                IsExecutableForGit(repo, file))
                return null;

            // The parsed index is current (checked by size and write time); a reused handle's Index object may not be.
            if (_indexes.Read(indexPath) is not { } index || index.Extensions.Contains("link") || index.Extensions.Contains("sdir") ||
                index.Find(request.Path) is not { Mode: 0x81A4, AssumeValid: false, SkipWorktree: false, IntentToAdd: false } entry ||
                repo.Lookup<Blob>(entry.ObjectId) is not { IsBinary: false } blob || blob.Size > ReadOptions.NativePatchByteLimit ||
                !HasSimpleAttributes(index, repo, checkout, file, systemFiles) ||
                ReadPlainText(file.OpenRead(), ReadOptions.NativePatchByteLimit) == null ||
                ReadPlainText(blob.GetContentStream(), ReadOptions.NativePatchByteLimit) is not { } oldContent)
                return null;

            token.ThrowIfCancellationRequested();
            using var patch = repo.Diff.Compare<Patch>([request.Path], includeUntracked: false,
                new ExplicitPathsOptions { ShouldFailOnUnmatchedPath = false },
                new CompareOptions
                {
                    IndentHeuristic = repo.Config.Get<bool>("diff.indentheuristic")?.Value ?? true,
                    Similarity = SimilarityOptions.None
                });
            file.Refresh();
            if (!file.Exists || file.Length != length || file.LastWriteTimeUtc != writeTime ||
                File.GetLastWriteTimeUtc(indexPath) != indexWrite || patch.LinesAdded + patch.LinesDeleted == 0)
                return null;

            token.ThrowIfCancellationRequested();
            if (patch[request.Path] is not { Status: ChangeKind.Modified, Mode: Mode.NonExecutableFile, OldMode: Mode.NonExecutableFile } change ||
                change.OldOid.Sha != entry.ObjectId ||
                GitAbbreviation.Abbreviate(checkout.CommonDirectory, abbreviation.Packs, change.OldOid.Sha, abbreviation.MinimumLength) is not { } oldName ||
                GitAbbreviation.Abbreviate(checkout.CommonDirectory, abbreviation.Packs, change.Oid.Sha, abbreviation.MinimumLength) is not { } newName ||
                change.Oid.Sha == new string('0', 40))
                return null;
            return GitPatchFormat.Rebuild(patch.Content, GitPatchFormat.Header(request.Path, GitPatchFormat.Kind.Modified, oldName, newName), oldContent);
        }
        catch (Exception ex) when (IsNativeWorkspaceReadError(ex))
        {
            // Git handles repository formats, attributes and paths outside this preview's small-text scope.
            return null;
        }
    }

    private static bool TryGetWorkingFile(DiffRequest request, long limit, out FileInfo file)
    {
        var path = Path.GetFullPath(Path.Combine(request.Directory, request.Path));
        file = new FileInfo(path);
        var relative = Path.GetRelativePath(request.Directory, path);
        return relative.Replace('\\', '/') == request.Path && file.Exists && file.Length <= limit &&
            (file.Attributes & (FileAttributes.ReparsePoint | FileAttributes.Offline)) == 0;
    }

    /// <summary>With core.filemode, an executable working file makes Git print "old mode/new mode" lines.</summary>
    private static bool IsExecutableForGit(Repository repo, FileInfo file) =>
        !OperatingSystem.IsWindows() && repo.Config.Get<bool>("core.filemode")?.Value != false &&
        (File.GetUnixFileMode(file.FullName) & (UnixFileMode.UserExecute | UnixFileMode.GroupExecute | UnixFileMode.OtherExecute)) != 0;

    /// <summary>
    /// The content when Git and libgit2 both treat it as plain text and the preview reader splits it into
    /// the same lines as Git's output: no NUL byte, valid non-empty UTF-8, carriage returns only before
    /// line feeds. Null otherwise.
    /// </summary>
    private static byte[]? ReadPlainText(Stream source, long limit)
    {
        using (source)
        {
            if (source.Length > limit)
                return null;
            var bytes = new byte[(int)source.Length];
            source.ReadExactly(bytes);
            var text = bytes.AsSpan();
            if (source.ReadByte() != -1 || text.Contains((byte)0) || PreviewEncoding.GetCharCount(text) == 0)
                return null;
            while (text.IndexOf((byte)'\r') is var carriageReturn && carriageReturn >= 0)
            {
                if (carriageReturn + 1 == text.Length || text[carriageReturn + 1] != (byte)'\n')
                    return null;
                text = text[(carriageReturn + 2)..];
            }
            return bytes;
        }
    }

    private static bool IsSmallText(Stream source)
    {
        using (source)
        {
            if (source.Length > SmallWorkingFileLimit)
                return false;
            var bytes = new byte[(int)source.Length];
            source.ReadExactly(bytes);
            var text = bytes.AsSpan();
            if (source.ReadByte() != -1 || text.Contains((byte)0) ||
                text.Count((byte)'\n') >= SmallWorkingLineLimit || PreviewEncoding.GetCharCount(text) == 0)
                return false;
            while (text.IndexOf((byte)'\r') is var carriageReturn && carriageReturn >= 0)
            {
                if (carriageReturn + 1 == text.Length || text[carriageReturn + 1] != (byte)'\n')
                    return false;
                text = text[(carriageReturn + 2)..];
            }
            return true;
        }
    }

    private static bool HasSimpleAttributes(GitIndexFile index, Repository repo, RepositoryLocation checkout,
        FileInfo file, IReadOnlyList<string> systemFiles)
    {
        foreach (var attributes in SharedAttributeFiles(checkout, systemFiles))
            if (!HasSimpleAttributes(attributes, file.Name))
                return false;

        var root = checkout.WorktreePath!;
        for (var parent = file.Directory; parent != null; parent = parent.Parent)
        {
            if (parent.Attributes.HasFlag(FileAttributes.ReparsePoint))
                return false;
            var path = Path.Combine(parent.FullName, ".gitattributes");
            var indexPath = Path.GetRelativePath(root, path).Replace('\\', '/');
            if (!HasSimpleAttributes(path, file.Name) ||
                !File.Exists(path) && index.AttributesEntry(indexPath) is { } attributes &&
                (repo.Lookup<Blob>(attributes.ObjectId) is not { Size: <= SmallWorkingFileLimit, IsBinary: false } source ||
                 !HasSimpleAttributes(new StreamReader(source.GetContentStream(), PreviewEncoding), file.Name)))
                return false;
            if (PathText.Same(parent.FullName, root, PathText.For(repo)))
                return true;
        }
        return false;
    }

    private static IEnumerable<string> SharedAttributeFiles(RepositoryLocation checkout, IReadOnlyList<string> systemFiles)
    {
        foreach (var file in systemFiles)
            yield return file;
        yield return Path.Combine(checkout.CommonDirectory, "info", "attributes");
        if (!SamePreviewPath(checkout.CommonDirectory, checkout.GitDirectory))
            yield return Path.Combine(checkout.GitDirectory, "info", "attributes");
        var user = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        var home = Environment.GetEnvironmentVariable("HOME") ?? user;
        var configHome = Environment.GetEnvironmentVariable("XDG_CONFIG_HOME") ?? Path.Combine(home, ".config");
        yield return Path.Combine(configHome, "git", "attributes");
        if (!SamePreviewPath(configHome, Path.Combine(user, ".config")))
            yield return Path.Combine(user, ".config", "git", "attributes");
    }

    private static bool HasSimpleAttributes(string path, string? name) => !File.Exists(path) ||
        new FileInfo(path) is { Length: <= SmallWorkingFileLimit } file &&
        (file.Attributes & (FileAttributes.ReparsePoint | FileAttributes.Offline)) == 0 &&
        HasSimpleAttributes(new StreamReader(file.OpenRead(), PreviewEncoding), name);

    private static bool HasSimpleAttributes(TextReader reader, string? name)
    {
        using (reader)
        {
            while (reader.ReadLine() is { } line)
            {
                var rule = line.Trim();
                if (rule.Length == 0 || rule.StartsWith('#'))
                    continue;
                var fields = rule.Split([' ', '\t'], StringSplitOptions.RemoveEmptyEntries);
                var pattern = fields[0];
                // A plain extension glob cannot affect a file with a different suffix.
                if (name != null && pattern.Length > 2 && pattern.StartsWith("*.", StringComparison.Ordinal) &&
                    pattern.AsSpan(2).IndexOfAnyExcept("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789".AsSpan()) < 0 &&
                    !name.EndsWith(pattern[1..], StringComparison.OrdinalIgnoreCase))
                    continue;
                if (fields.Skip(1).Any(value => value is not ("text" or "-text" or "text=auto" or "eol=lf" or "eol=crlf") &&
                                                !(name == null && value == "diff=astextplain")))
                    return false;
            }
        }
        return true;
    }

    /// <summary>Path equality without a repository at hand: the platform's default case rule.</summary>
    private static bool SamePreviewPath(string left, string right) => PathText.Same(left, right, PathText.Default);
}
