extern alias baseline;
using System.Security.Cryptography;
using System.Text;
using B = baseline::GitWorktreeClient.Core;
using A = SimpleGit.Core;

namespace SimpleGit.CoreBench;

/// <summary>Inputs chosen once per repository (read-only) and the operations measured on it.</summary>
internal sealed partial class Operations : IDisposable
{
    private readonly string _name;
    private readonly string _path;
    private readonly string _git;
    private readonly IReadOnlyDictionary<string, string> _settings;
    private readonly B.GitRepository _before;
    private readonly A.GitRepository _after;
    private A.RepositoryLocation _location = null!;
    private B.RepositoryLocation _beforeLocation = null!;
    private string _tip = "";
    private readonly List<(string Label, A.Commit Commit)> _fileCommits = [];
    private (A.Commit Commit, string Path)? _smallPatch, _largePatch;
    private string? _worktreeFile;

    private Operations(string name, string path, string git, IReadOnlyDictionary<string, string> settings)
    {
        _name = name;
        _path = path;
        _git = git;
        _settings = settings;
        _before = new B.GitRepository(git);
        _after = new A.GitRepository(git);
    }

    public static async Task<Operations> CreateAsync(string name, string path, string git, IReadOnlyDictionary<string, string> settings)
    {
        var context = new Operations(name, path, git, settings);
        await context.PrepareAsync();
        return context;
    }

    private string? Setting(string key) => _settings.GetValueOrDefault($"{_name}.{key}");

    private async Task PrepareAsync()
    {
        _location = await _after.OpenAsync(_path);
        _beforeLocation = Convert(_location);
        var status = await _after.GetStatusAsync(_location);
        _tip = status.Head ?? throw new InvalidOperationException("The repository has no commits.");
        _worktreeFile = Setting("worktreeFile") ??
                        status.Changes.FirstOrDefault(change => !change.IsUntracked && change.WorktreeCode == 'M')?.Path;

        await using var history = _after.OpenHistory(_location, _tip, 60);
        var commits = (await history.ReadPageAsync(0)).Items;
        // Candidate commits: the tip, the widest commit, a rename, and a merge among the first 60.
        var withFiles = new List<(A.Commit Commit, IReadOnlyList<A.CommitFile> Files)>();
        foreach (var commit in commits.Take(40))
            withFiles.Add((commit, await _after.ListCommitFilesAsync(_location, commit, commit.Parents.FirstOrDefault())));
        _fileCommits.Add(("tip", commits[0]));
        var widest = withFiles.MaxBy(item => item.Files.Count);
        if (widest.Commit.Id != commits[0].Id)
            _fileCommits.Add(($"widest ({widest.Files.Count} files)", widest.Commit));
        if (withFiles.FirstOrDefault(item => item.Files.Any(file => file.Code == 'R')) is { Commit: not null } renamed)
            _fileCommits.Add(("rename", renamed.Commit));
        if (commits.FirstOrDefault(commit => commit.Parents.Count > 1) is { } merge)
            _fileCommits.Add(($"merge ({merge.Parents.Count} parents)", merge));

        // Patches: the tip's first small text file, and the largest text file (64 KiB .. 2 MiB) changed in the first 40 commits.
        long Size(string spec) => long.TryParse(GitText("cat-file", "-s", spec).Trim(), out var size) ? size : -1;
        bool IsText(string spec) => !GitText("cat-file", "blob", spec).Contains('\0');
        foreach (var file in withFiles[0].Files.Where(file => file.Code == 'M'))
            if (Size($"{commits[0].Id}:{file.Path}") is > 0 and <= 64 * 1024 && IsText($"{commits[0].Id}:{file.Path}"))
            {
                _smallPatch = (commits[0], file.Path);
                break;
            }
        var large = withFiles.SelectMany(item => item.Files.Where(file => file.Code == 'M' && item.Files.Count <= 20)
                .Select(file => (item.Commit, file.Path, Size: Size($"{item.Commit.Id}:{file.Path}"))))
            .Where(item => item.Size is > 64 * 1024 and <= 2 * 1024 * 1024 && IsText($"{item.Commit.Id}:{item.Path}"))
            .OrderByDescending(item => item.Size).FirstOrDefault();
        if (large.Commit != null)
            _largePatch = (large.Commit, large.Path);
        if (Setting("largePatch") is { } chosen && chosen.Split(':', 2) is [var id, var chosenFile])
            _largePatch = (commits.First(commit => commit.Id.StartsWith(id, StringComparison.Ordinal)), chosenFile);

        Console.WriteLine($"  tip {_tip[..10]}, file lists: {string.Join(", ", _fileCommits.Select(item => item.Label))}");
        Console.WriteLine($"  small patch: {_smallPatch?.Path ?? "none"}; large patch: {_largePatch?.Path ?? "none"}; worktree file: {_worktreeFile ?? "none"}");
    }

    private string GitText(params string[] args)
    {
        var info = new System.Diagnostics.ProcessStartInfo(_git) { RedirectStandardOutput = true, RedirectStandardError = true, WorkingDirectory = _path };
        info.Environment["GIT_OPTIONAL_LOCKS"] = "0";
        foreach (var arg in args)
            info.ArgumentList.Add(arg);
        using var process = System.Diagnostics.Process.Start(info)!;
        var output = process.StandardOutput.ReadToEnd();
        process.StandardError.ReadToEnd();
        process.WaitForExit();
        return output;
    }

    public IEnumerable<Operation> Build()
    {
        Operation Op(string name, string detail, params Strategy[] strategies) => new(_name, name, detail, strategies);

        yield return Op("open", "rev-parse discovery",
            new Strategy("R32", async token => Text(await _before.OpenAsync(_path, token))),
            new Strategy("current", async token => Text(await _after.OpenAsync(_path, token))));
        if (_location.WorktreePath != null)
            yield return Op("reopen", "remembered checkout",
                new Strategy("R32", async token => Text(await _before.ReopenWorkspaceAsync(_path, _location.CommonDirectory, token))),
                new Strategy("current", async token => Text(await _after.ReopenWorkspaceAsync(_path, _location.CommonDirectory, token))));

        yield return Op("status", "workspace status",
            [new Strategy("R32", async token => Text(await _before.ReadWorkspaceStatusAsync(_beforeLocation, token))),
             new Strategy("current", async token => Text(await _after.ReadWorkspaceStatusAsync(_location, token))),
             .. ExtraStatusStrategies()]);

        yield return Op("history", "first page (200)",
            new Strategy("R32", async token =>
            {
                await using var stream = _before.OpenHistory(_beforeLocation, _tip);
                return Text((await stream.ReadPageAsync(0)).Items.Select(commit => commit.Id + commit.Subject));
            }),
            new Strategy("current", async token =>
            {
                await using var stream = _after.OpenHistory(_location, _tip);
                return Text((await stream.ReadPageAsync(0)).Items.Select(commit => commit.Id + commit.Subject));
            }));

        foreach (var (label, commit) in _fileCommits)
        {
            var parent = commit.Parents.FirstOrDefault();
            yield return Op("files", $"{label} {commit.Id[..8]}",
                [new Strategy("R32", async token => Text(await _before.ListCommitFilesAsync(_beforeLocation, Convert(commit), parent, token))),
                 new Strategy("current", async token => Text(await _after.ListCommitFilesAsync(_location, commit, parent, token))),
                 .. ExtraFileStrategies(commit, parent)]);
        }

        foreach (var (operation, patch) in new[] { ("patch-small", _smallPatch), ("patch-large", _largePatch) })
        {
            if (patch is not { } chosen)
                continue;
            var request = new A.DiffRequest(_location.WorktreePath ?? _location.GitDirectory, chosen.Path, null, A.DiffKind.Commit,
                chosen.Commit.Id, chosen.Commit.Parents.FirstOrDefault());
            yield return Op(operation, $"{chosen.Path} @ {chosen.Commit.Id[..8]}",
                new Strategy("git diff (reference)", token => Lines(_after.ReadDiffLinesAsync(request, token))),
                new Strategy("R32", token => Lines(_before.ReadPreviewDiffLinesAsync(_beforeLocation, Convert(request), token))),
                new Strategy("current", token => Lines(_after.ReadPreviewDiffLinesAsync(_location, request, token))));
            yield return Op("side", $"old+new source {chosen.Path}",
                [new Strategy("R32", async token => Text([await _before.ReadDiffSideAsync(Convert(request), true, token) ?? "<null>",
                    await _before.ReadDiffSideAsync(Convert(request), false, token) ?? "<null>"])),
                new Strategy("current", async token => Text([await _after.ReadDiffSideAsync(request, true, token) ?? "<null>",
                    await _after.ReadDiffSideAsync(request, false, token) ?? "<null>"])), .. ExtraSideStrategies(request)]);
        }

        if (_worktreeFile != null && _location.WorktreePath != null)
        {
            var request = new A.DiffRequest(_location.WorktreePath, _worktreeFile, null, A.DiffKind.Worktree);
            yield return Op("worktree-patch", _worktreeFile,
                new Strategy("git diff (reference)", token => Lines(_after.ReadDiffLinesAsync(request, token))),
                new Strategy("R32", token => Lines(_before.ReadPreviewDiffLinesAsync(_beforeLocation, Convert(request), token))),
                new Strategy("current", token => Lines(_after.ReadPreviewDiffLinesAsync(_location, request, token))));
        }

        yield return Op("inventory", "branches + worktrees + remotes",
            [new Strategy("R32", async token =>
            {
                var branches = _before.ListBranchesAsync(_beforeLocation, token);
                var worktrees = _before.ListWorktreesAsync(_beforeLocation, token);
                var remotes = _before.ListRemotesAsync(_beforeLocation, token);
                await Task.WhenAll(branches, worktrees, remotes);
                return Text([Text(branches.Result), Text(worktrees.Result), Text(remotes.Result)]);
            }),
             new Strategy("current (3 calls)", async token =>
            {
                var branches = _after.ListBranchesAsync(_location, token);
                var worktrees = _after.ListWorktreesAsync(_location, token);
                var remotes = _after.ListRemotesAsync(_location, token);
                await Task.WhenAll(branches, worktrees, remotes);
                return Text([Text(branches.Result), Text(worktrees.Result), Text(remotes.Result)]);
            }),
             .. ExtraInventoryStrategies()]);

        foreach (var extra in ExtraOperations())
            yield return extra;
    }

    private static async Task<string> Lines<T>(IAsyncEnumerable<T> lines)
    {
        using var hash = IncrementalHash.CreateHash(HashAlgorithmName.SHA256);
        var count = 0;
        await foreach (var line in lines)
        {
            hash.AppendData(Encoding.UTF8.GetBytes(line!.ToString()!));
            count++;
        }
        return $"{count} lines {System.Convert.ToHexString(hash.GetHashAndReset())[..16]}";
    }

    private static string Text<T>(IEnumerable<T> items) => Text((object)string.Join("\n", items.Select(item => item?.ToString())));

    private static string Text(object value)
    {
        var text = Canon(value);
        // Records from the two assemblies print the same; drop type-identity noise (assembly and namespace: R32's Core
        // keeps its old namespace).
        const string R32Namespace = "GitWorktreeClient.Core";
        text = text.Replace("SimpleGit.Core.Baseline", "SimpleGit.Core").Replace(R32Namespace, "SimpleGit.Core");
        return text.Length <= 200 ? text : $"{text.Length} chars {System.Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(text)))[..16]}";
    }

    /// <summary>Property-by-property text of a result (records print collections by type name only).</summary>
    private static string Canon(object? value) => value switch
    {
        null => "<null>",
        string s => s,
        char or bool or int or long or double => System.Convert.ToString(value, System.Globalization.CultureInfo.InvariantCulture)!,
        Enum e => e.ToString(),
        System.Collections.IEnumerable list => "[" + string.Join("\n", list.Cast<object?>().Select(Canon)) + "]",
        _ => "{" + string.Join(", ", value.GetType().GetProperties()
            .Where(property => property.GetIndexParameters().Length == 0 && property.DeclaringType == value.GetType())
            .Select(property => property.Name + "=" + Canon(property.GetValue(value)))) + "}"
    };

    private static B.RepositoryLocation Convert(A.RepositoryLocation location) =>
        new(location.CommonDirectory, location.GitDirectory, location.WorktreePath, location.IsBare);

    private static B.Commit Convert(A.Commit commit) => new(commit.Id, commit.Parents, commit.Author, commit.Date, commit.Subject);

    private static B.DiffRequest Convert(A.DiffRequest request) => new(request.Directory, request.Path, request.OldPath,
        (B.DiffKind)(int)request.Kind, request.Commit, request.Parent, request.IgnoreWhitespace, request.FullContext);

    public void Dispose() => DisposeExtras();
}
