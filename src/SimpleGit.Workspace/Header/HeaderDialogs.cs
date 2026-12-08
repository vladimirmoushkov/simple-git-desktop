using SimpleGit.Core;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Settings;

namespace SimpleGit.Workspace.Header;

/// <summary>
/// The authentication choice inside the clone dialog. The settings feature provides it (Git defaults, Git Credential
/// Manager, OpenSSH key or agent, Pageant) through <see cref="Shell.TitleBarViewModel.AuthenticationChoice"/>.
/// </summary>
public interface IAuthenticationChoice
{
    /// <summary>Fields inserted after the URL (for example "Authentication", "SSH client", "Private key file").</summary>
    IReadOnlyList<FormField> Fields { get; }

    /// <summary>The chosen authentication; null for Git's defaults.</summary>
    GitAuthentication? Authentication { get; }

    /// <summary>
    /// Checks the choice against <paramref name="url"/> before the clone starts (on a worker); the first problem, or
    /// null. By default Core's <see cref="GitAuthentication.Validate"/>; the settings area applies its own per-OS rules
    /// (which also check the paths and say which client is missing).
    /// </summary>
    async Task<string?> CheckAsync(string url, CancellationToken token)
    {
        if (Authentication is not { } authentication)
            return null;
        try
        {
            await Task.Run(() => authentication.Validate(url), token).ConfigureAwait(true);
            return null;
        }
        catch (ArgumentException ex)
        {
            return ex.Message;
        }
    }
}

/// <summary>
/// "Clone repository": URL, destination folder (suggested from the URL), the authentication slot, then the clone
/// itself runs inside the dialog with its progress and Cancel (Esc or the Cancel button stop Git and remove the
/// partly cloned folder). <see cref="Run"/> is the clone; it reports through the operation tracker as well. Last, "Speed up
/// Git for this repository", ticked unless the user's last answer was no.
/// </summary>
public sealed class CloneDialog : FormDialog
{
    private string? _defaultParent;
    private bool _destinationEdited;
    private bool _suggesting;

    /// <param name="authentication">Creates the authentication fields; it receives the URL field so they can follow it.</param>
    /// <param name="speedUp">Whether "Speed up Git for this repository" starts ticked (the remembered answer).</param>
    /// <param name="os">Names what the speed-up turns on (Linux has no file monitor).</param>
    public CloneDialog(string? defaultParent, Func<TextField, IAuthenticationChoice>? authentication, bool speedUp = true,
        OsFamily? os = null) : base("Clone repository")
    {
        _defaultParent = defaultParent;
        Subtitle = "Copy a remote repository into a new folder and open it.";
        PrimaryText = "Clone";
        Url = Add(new TextField("Repository URL", placeholder: "https://github.com/team/project.git", required: true,
            validate: ValidateUrl) { IsMonospace = true });
        Destination = Add(new PathField("Destination folder", PathPickMode.Folder, required: true)
            { Hint = "Git creates the folder. It must not exist yet, or be empty." });
        Authentication = authentication?.Invoke(Url);
        foreach (var field in Authentication?.Fields ?? [])
            Add(field);
        SpeedUp = Add(new CheckField(SpeedUpFeature.CheckLabel, speedUp) { Hint = SpeedUpFeature.Hint(os ?? OsInfo.Current) });
        Url.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(TextField.Text))
                SuggestDestination();
        };
        Destination.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(PathField.Text) && !_suggesting)
                _destinationEdited = true;
        };
    }

    public TextField Url { get; }
    public PathField Destination { get; }
    public IAuthenticationChoice? Authentication { get; }

    /// <summary>"Speed up Git for this repository": Git's file monitor and untracked-files cache in the clone's configuration.</summary>
    public CheckField SpeedUp { get; }

    /// <summary>Runs the clone (set by the caller). Returns false to keep the dialog open (the error is in <see cref="DialogViewModel.Error"/>).</summary>
    public Func<CloneDialog, CancellationToken, Task<bool>>? Run { get; set; }

    /// <summary>The folder of the finished clone (set by <see cref="Run"/>).</summary>
    public string? ClonedPath { get; set; }

    /// <summary>Updates the busy text while the clone runs ("Cloning orchard… 12 s").</summary>
    public void ShowProgress(string text) => BusyText = text;

    /// <summary>
    /// The suggested parent folder does not exist (checked behind the open dialog): no destination is suggested from now
    /// on. One suggested before the check ended is refused on accept ("Choose a destination inside an existing folder").
    /// </summary>
    public void ForgetDefaultParent() => _defaultParent = null;

    protected override async Task<bool> OnAcceptingAsync(CancellationToken token)
    {
        var destination = Destination.Text.Trim();
        BusyText = "Checking the destination…";
        var problem = await Task.Run(() => WorktreeRules.NewFolderProblem(destination) ?? ParentProblem(destination), token)
            .ConfigureAwait(true);
        if (problem != null)
        {
            Error = problem;
            return false;
        }
        if (Authentication != null && await Authentication.CheckAsync(Url.Text.Trim(), token).ConfigureAwait(true) is { } authenticationProblem)
        {
            Error = authenticationProblem;
            return false;
        }
        return Run == null || await Run(this, token).ConfigureAwait(true);
    }

    /// <summary>Git runs in the parent folder, so it must exist.</summary>
    private static string? ParentProblem(string destination)
    {
        try
        {
            var parent = Path.GetDirectoryName(Path.GetFullPath(destination));
            return parent != null && Directory.Exists(parent) ? null : "Choose a destination inside an existing folder.";
        }
        catch (Exception ex) when (ex is ArgumentException or NotSupportedException or IOException)
        {
            return ex.Message;
        }
    }

    private void SuggestDestination()
    {
        if (_destinationEdited || _defaultParent == null || RepositoryRegistry.RepositoryNameFromUrl(Url.Text) is not { } name)
            return;
        _suggesting = true;
        try { Destination.Text = Path.Combine(_defaultParent, name); }
        finally { _suggesting = false; }
    }

    private static string? ValidateUrl(string text)
    {
        var url = text.Trim();
        if (Uri.TryCreate(url, UriKind.Absolute, out var uri) && uri.Scheme is "http" or "https" &&
            (uri.UserInfo.Contains(':') || uri.Query.Length > 0))
            return "Enter the URL without a password or query; sign in through Git Credential Manager.";
        return null;
    }
}

/// <summary>"New worktree" (design/lab mock): branch, start point, folder, and an option to lock it.</summary>
public sealed class NewWorktreeDialog : FormDialog
{
    private IReadOnlyList<BranchReference> _branches;
    private readonly string _mainPath;
    private readonly string _repositoryName;
    private bool _folderEdited;
    private bool _suggesting;

    /// <param name="startPoints">Start points in order: the current branch (or HEAD) first, then other branches.</param>
    public NewWorktreeDialog(string repositoryName, string mainPath, IReadOnlyList<BranchReference> branches,
        IReadOnlyList<string> startPoints, string? initialBranch = null) : base("New worktree")
    {
        _branches = branches;
        _mainPath = mainPath;
        _repositoryName = repositoryName;
        Subtitle = $"A second checkout of {repositoryName} on its own branch.";
        PrimaryText = "Create worktree";
        Branch = Add(new TextField("Branch", initialBranch ?? "", placeholder: "feature/name", required: true, validate: ValidateBranch)
            { Hint = "An existing local branch, or a new branch created from the start point." });
        StartPoint = Add(new ChoiceField("Start from", startPoints.Cast<object>().ToArray()));
        Folder = Add(new PathField("Folder", PathPickMode.Folder, required: true)
            { Hint = "The folder is created. It must not exist yet." });
        Lock = Add(new CheckField("Lock the worktree after creating it"));
        Branch.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(TextField.Text))
                OnBranchChanged();
        };
        Folder.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(PathField.Text) && !_suggesting)
                _folderEdited = true;
        };
        OnBranchChanged();
    }

    public TextField Branch { get; }
    public ChoiceField StartPoint { get; }
    public PathField Folder { get; }
    public CheckField Lock { get; }

    /// <summary>The typed branch already exists locally.</summary>
    public BranchReference? Existing => _branches.FirstOrDefault(branch => branch.Name == Branch.Text.Trim());

    /// <summary>The typed branch is checked out in a worktree: accepting opens that worktree instead.</summary>
    public string? OccupiedBy => Existing?.WorktreePath;

    /// <summary>The branches and start points as read behind the open dialog (it opened with the cached ones).</summary>
    public void UpdateBranches(IReadOnlyList<BranchReference> branches, IReadOnlyList<string> startPoints)
    {
        _branches = branches;
        StartPoint.SetItems(startPoints.Cast<object>().ToArray());
        Branch.Revalidate();
        OnBranchChanged();
    }

    protected override async Task<bool> OnAcceptingAsync(CancellationToken token)
    {
        if (OccupiedBy != null)
            return true;
        var folder = Folder.Text.Trim();
        var problem = await Task.Run(() => WorktreeRules.NewFolderProblem(folder), token).ConfigureAwait(true);
        if (problem != null)
        {
            Error = problem;
            return false;
        }
        return true;
    }

    private void OnBranchChanged()
    {
        var name = Branch.Text.Trim();
        var existing = Existing;
        StartPoint.IsEnabled = existing == null;
        StartPoint.Hint = existing == null ? null : $"Uses the existing branch {existing.Name}.";
        if (existing?.WorktreePath is { } occupied)
        {
            PrimaryText = "Open worktree";
            Folder.IsEnabled = false;
            Lock.IsEnabled = false;
            Branch.Hint = $"{existing.Name} is already checked out in {occupied}. Open that worktree instead.";
        }
        else
        {
            PrimaryText = "Create worktree";
            Folder.IsEnabled = true;
            Lock.IsEnabled = true;
            Branch.Hint = existing != null ? "An existing local branch." : "A new branch created from the start point.";
        }
        if (!_folderEdited && name.Length > 0)
        {
            _suggesting = true;
            try { Folder.Text = RepositoryRegistry.SuggestWorktreeFolder(_mainPath, _repositoryName, name); }
            finally { _suggesting = false; }
        }
        RaiseCanAccept();
    }

    private string? ValidateBranch(string text) =>
        _branches.Any(branch => branch.Name == text.Trim()) ? null : RepositoryRegistry.BranchNameProblem(text.Trim());
}

/// <summary>"Move worktree": a new folder, or a parent folder to move it into (R32 rule).</summary>
public sealed class MoveWorktreeDialog : FormDialog
{
    private readonly Worktree _tree;

    public MoveWorktreeDialog(Worktree tree) : base($"Move worktree {tree.Name}")
    {
        _tree = tree;
        Subtitle = $"Current folder: {tree.Path}";
        PrimaryText = "Move";
        Target = Add(new PathField("New folder", PathPickMode.Folder, Path.GetDirectoryName(tree.Path) ?? "", required: true)
            { Hint = "Choose a parent folder or type the new checkout path." });
    }

    public PathField Target { get; }

    /// <summary>The resolved destination, set when the dialog is accepted.</summary>
    public string? Destination { get; private set; }

    protected override async Task<bool> OnAcceptingAsync(CancellationToken token)
    {
        try
        {
            var input = Target.Text;
            Destination = await Task.Run(() => WorktreeRules.MoveDestination(_tree, input), token).ConfigureAwait(true);
            return true;
        }
        catch (Exception ex) when (ex is IOException or ArgumentException or NotSupportedException or UnauthorizedAccessException)
        {
            Error = ex.Message;
            return false;
        }
    }
}

/// <summary>"Lock worktree" with an optional reason (R32).</summary>
public sealed class LockWorktreeDialog : FormDialog
{
    public LockWorktreeDialog(Worktree tree) : base($"Lock worktree {tree.Name}")
    {
        Subtitle = tree.Path;
        PrimaryText = "Lock";
        Reason = Add(new TextField("Reason (optional)", placeholder: "On a removable drive")
            { Hint = "Git will not prune, move or delete a locked worktree." });
    }

    public TextField Reason { get; }
}

/// <summary>
/// "Delete worktree orchard-hotfix?" naming the folder. It opens at once; the check that Git can delete the worktree
/// (still listed, unlocked, no uncommitted changes, and for the open worktree another checkout to go to) runs behind it.
/// A failed check shows its reason in the footer and disables Delete; accepting before the check ends waits for it, so
/// nothing is deleted unchecked. Destructive: Cancel is the default.
/// </summary>
public sealed class DeleteWorktreeDialog : ConfirmationDialog
{
    private readonly TaskCompletionSource _checked = new(TaskCreationOptions.RunContinuationsAsynchronously);
    private string? _refusal;

    public DeleteWorktreeDialog(Worktree tree)
        : base($"Delete worktree {tree.Name}?",
            $"Git removes this folder and its files. {(tree.Branch is { } name ? $"Commits on {name} stay in the repository." : "Its commits stay in the repository.")}",
            tree.Path, "Delete worktree", destructive: true)
    {
        Tree = tree;
        Width = 480;
    }

    public Worktree Tree { get; }

    /// <summary>The check finished (passed or refused).</summary>
    public bool IsChecked => _checked.Task.IsCompleted;

    /// <summary>Why the worktree cannot be deleted, or null.</summary>
    public string? Refusal => _refusal;

    /// <summary>When the open worktree is deleted: the checkout Git runs in and that opens afterwards (set by the check).</summary>
    public Worktree? Fallback { get; private set; }

    public override bool CanAccept => base.CanAccept && _refusal == null;

    /// <summary>The check passed.</summary>
    public void Passed(Worktree? fallback)
    {
        Fallback = fallback;
        _checked.TrySetResult();
    }

    /// <summary>The check failed: the reason shows in the footer and Delete is disabled.</summary>
    public void Refuse(string reason)
    {
        _refusal = reason;
        Error = reason;
        RaiseCanAccept();
        _checked.TrySetResult();
    }

    protected override async Task<bool> OnAcceptingAsync(CancellationToken token)
    {
        if (!IsChecked)
        {
            BusyText = $"Checking {Tree.Name}…";
            await _checked.Task.WaitAsync(token).ConfigureAwait(true);
        }
        if (_refusal == null)
            return true;
        Error = _refusal;
        return false;
    }
}

/// <summary>"New branch" at the current commit (R32: "The new branch starts at the selected checkout's HEAD.").</summary>
public sealed class NewBranchDialog : FormDialog
{
    private IReadOnlyCollection<string> _existing;

    public NewBranchDialog(string checkoutName, string? head, IReadOnlyCollection<string> existing) : base("New branch")
    {
        _existing = existing;
        Subtitle = head is { Length: >= 8 }
            ? $"Starts at {head[..8]} in {checkoutName} and switches to it."
            : $"Starts at the current commit of {checkoutName} and switches to it.";
        PrimaryText = "Create branch";
        Name = Add(new TextField("Branch name", placeholder: "feature/name", required: true, validate: Validate));
    }

    public TextField Name { get; }

    /// <summary>The branch names as read behind the open dialog (it opened with the cached ones).</summary>
    public void UpdateExisting(IReadOnlyCollection<string> existing)
    {
        _existing = existing;
        Name.Revalidate();
    }

    private string? Validate(string text) =>
        _existing.Contains(text.Trim()) ? $"A branch named {text.Trim()} already exists." : RepositoryRegistry.BranchNameProblem(text.Trim());
}

/// <summary>"Publish branch": the remote to publish to (R32: origin or the first remote; the value must be listed).</summary>
public sealed class PublishDialog : FormDialog
{
    public PublishDialog(string branch, IReadOnlyList<string> remotes) : base($"Publish {branch}")
    {
        Subtitle = $"Push {branch} to a remote and track it from now on.";
        PrimaryText = "Publish";
        Remote = Add(new ChoiceField("Remote", remotes.Cast<object>().ToArray(),
            remotes.Contains("origin") ? "origin" : remotes.FirstOrDefault()));
    }

    public ChoiceField Remote { get; }
}

/// <summary>
/// "Rewrite remote branch": names the exact replacement and asks for the branch name typed exactly (ordinal), as R32.
/// The primary button stays disabled until it matches. Destructive: Enter cancels and focus starts on Cancel.
/// <para>
/// It opens at once on the branch's upstream; the rewrite (the lease pinned to the last fetched remote tip) is prepared
/// behind it (<see cref="Prepared"/>), and the subtitle then names both commits. A preparation Git refuses shows its
/// reason in the footer and disables the button; accepting before it ends waits for it.
/// </para>
/// </summary>
public sealed class RewriteRemoteDialog : FormDialog
{
    private readonly TaskCompletionSource _prepared = new(TaskCreationOptions.RunContinuationsAsynchronously);
    private string? _refusal;

    public RewriteRemoteDialog(RemoteRewrite rewrite, int ahead, int behind)
        : this(rewrite.Remote, BranchOf(rewrite.RemoteRef), rewrite.LocalCommit, ahead, behind) => Prepared(rewrite);

    /// <param name="remote">The upstream's remote, from the status.</param>
    /// <param name="remoteBranch">The upstream's branch on that remote, from the status (replaced by the prepared one).</param>
    public RewriteRemoteDialog(string remote, string remoteBranch, string localCommit, int ahead, int behind) : base("Rewrite remote branch")
    {
        RemoteBranch = remoteBranch;
        Subtitle = $"Replace {remote}/{RemoteBranch} with {localCommit[..Math.Min(8, localCommit.Length)]}.";
        PrimaryText = "Rewrite remote branch";
        IsDestructive = true;
        Add(new NoteField(behind == 1
            ? $"The remote commit this branch does not have is discarded{(ahead > 0 ? $" and the {Plural(ahead)} here replace it" : "")}. " +
              "Git refuses the push if the remote branch moved after your last fetch."
            : $"The {behind} remote commits this branch does not have are discarded{(ahead > 0 ? $" and the {Plural(ahead)} here replace them" : "")}. " +
              "Git refuses the push if the remote branch moved after your last fetch."));
        Confirmation = Add(new TextField("Type the remote branch name to confirm", placeholder: RemoteBranch, required: true,
            validate: text => string.Equals(text, RemoteBranch, StringComparison.Ordinal) ? null : "The remote branch name did not match.")
            { IsMonospace = true });
    }

    public string RemoteBranch { get; private set; }
    public TextField Confirmation { get; }

    /// <summary>The prepared rewrite, or null while it is prepared behind the dialog (or was refused).</summary>
    public RemoteRewrite? Rewrite { get; private set; }

    /// <summary>Why Git refused to prepare the rewrite, or null.</summary>
    public string? Refusal => _refusal;

    public override bool CanAccept => base.CanAccept && _refusal == null;

    /// <summary>The rewrite is prepared: the subtitle names the remote commit it replaces.</summary>
    public void Prepared(RemoteRewrite rewrite)
    {
        Rewrite = rewrite;
        RemoteBranch = BranchOf(rewrite.RemoteRef);
        Subtitle = $"Replace {rewrite.Remote}/{RemoteBranch} at {rewrite.ExpectedRemoteCommit[..8]} with {rewrite.LocalCommit[..8]}.";
        Confirmation.Revalidate();
        _prepared.TrySetResult();
    }

    /// <summary>Git refused to prepare it: the reason shows in the footer and the button is disabled.</summary>
    public void Refuse(string reason)
    {
        _refusal = reason;
        Error = reason;
        RaiseCanAccept();
        _prepared.TrySetResult();
    }

    protected override async Task<bool> OnAcceptingAsync(CancellationToken token)
    {
        if (!_prepared.Task.IsCompleted)
        {
            BusyText = "Preparing remote rewrite…";
            await _prepared.Task.WaitAsync(token).ConfigureAwait(true);
        }
        if (_refusal != null)
        {
            Error = _refusal;
            return false;
        }
        // The prepared remote branch can differ from the upstream's name the dialog opened with.
        if (Rewrite == null || !string.Equals(Confirmation.Text, RemoteBranch, StringComparison.Ordinal))
        {
            Error = "The remote branch name did not match.";
            return false;
        }
        return true;
    }

    private static string BranchOf(string remoteRef) =>
        remoteRef.StartsWith("refs/heads/", StringComparison.Ordinal) ? remoteRef["refs/heads/".Length..] : remoteRef;

    private static string Plural(int count) => count == 1 ? "1 local commit" : $"{count} local commits";
}
