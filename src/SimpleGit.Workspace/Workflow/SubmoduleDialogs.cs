using SimpleGit.Core;
using SimpleGit.Workspace.Dialogs;

namespace SimpleGit.Workspace.Workflow;

/// <summary>
/// "Add submodule": the repository's URL, the folder it goes to in this checkout (filled from the URL's last part until
/// the user edits it) and, optionally, the branch "Pull latest" follows. The subtitle names the superproject. While the
/// user types, the folder is checked against the submodules already listed; the disk is checked on accept, off the UI
/// thread (the folder must be new or empty).
/// </summary>
public sealed class AddSubmoduleDialog : FormDialog
{
    private readonly string _worktree;
    private readonly IReadOnlySet<string> _listed;
    private bool _settingPath;
    private bool _pathEdited;

    /// <param name="superproject">The open checkout's name ("platform").</param>
    /// <param name="worktree">The open checkout's folder.</param>
    /// <param name="listed">The paths of the submodules it already has.</param>
    public AddSubmoduleDialog(string superproject, string worktree, IReadOnlySet<string> listed) : base("Add submodule")
    {
        _worktree = worktree;
        _listed = listed;
        Subtitle = $"Into {superproject}: the submodule and .gitmodules are staged, ready to commit";
        PrimaryText = "Add submodule";
        Width = 520;
        Url = Add(new TextField("Repository URL", placeholder: "https://example.com/acme/web.git", required: true) { IsMonospace = true });
        Path = Add(new TextField("Folder", placeholder: "libs/web", required: true, validate: ValidatePath)
        {
            Hint = "Where it goes in this checkout, from its top folder."
        });
        Branch = Add(new TextField("Branch", placeholder: "The remote's default branch")
        {
            Hint = "The branch “Pull latest” follows. Leave it empty for the remote's default branch."
        });
        Url.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(TextField.Text) && !_pathEdited)
                SetPath(DefaultPath(Url.Text));
        };
        Path.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(TextField.Text) && !_settingPath)
                _pathEdited = true;
        };
    }

    public TextField Url { get; }
    public TextField Path { get; }
    public TextField Branch { get; }

    /// <summary>The submodule's path ('/'), once the fields are valid.</summary>
    public string RelativePath => GitRepository.SubmodulePath(Path.Text);

    /// <summary>The folder the URL suggests: its last part without ".git" ("web" for ".../acme/web.git").</summary>
    public static string DefaultPath(string url)
    {
        var trimmed = url.Trim().TrimEnd('/', '\\');
        var last = trimmed[(trimmed.LastIndexOfAny(['/', '\\', ':']) + 1)..];
        return last.EndsWith(".git", StringComparison.OrdinalIgnoreCase) ? last[..^4] : last;
    }

    private void SetPath(string value)
    {
        _settingPath = true;
        try { Path.Text = value; }
        finally { _settingPath = false; }
    }

    private string? ValidatePath(string text)
    {
        if (string.IsNullOrWhiteSpace(text))
            return null;
        string relative;
        try { relative = GitRepository.SubmodulePath(text); }
        catch (ArgumentException ex) { return ex.Message; }
        return _listed.Contains(relative) ? $"{relative} is already a submodule." : null;
    }

    protected override async Task<bool> OnAcceptingAsync(CancellationToken token)
    {
        var relative = RelativePath;
        BusyText = "Checking the folder…";
        var problem = await Task.Run(() => FolderProblem(_worktree, relative), token).ConfigureAwait(true);
        if (problem != null)
        {
            Error = problem;
            return false;
        }
        return true;
    }

    /// <summary>A file there, or a folder that is not empty: Git would refuse to clone into it.</summary>
    internal static string? FolderProblem(string worktree, string relative)
    {
        try
        {
            var full = System.IO.Path.GetFullPath(System.IO.Path.Combine(worktree, relative));
            if (File.Exists(full))
                return $"{relative} is a file in this checkout. Choose a new folder.";
            if (Directory.Exists(full) && Directory.EnumerateFileSystemEntries(full).Any())
                return $"{relative} is not empty. Choose a new or empty folder.";
            return null;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException or NotSupportedException)
        {
            return ex.Message;
        }
    }
}
