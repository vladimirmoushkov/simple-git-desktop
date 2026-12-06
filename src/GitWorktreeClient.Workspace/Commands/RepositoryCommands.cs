namespace GitWorktreeClient.Workspace.Commands;

/// <summary>
/// Title bar: repository, worktree and branch selectors, their row and footer actions, and sync.
/// Owner: header feature (repository/worktree/branch/sync). Row actions receive the row item as the parameter.
/// Handlers live in <see cref="Header.HeaderActions"/>, except <see cref="RepositorySettings"/>, which the settings
/// feature implements (it receives the <see cref="Selectors.RepositoryItem"/>, or null for the open repository).
/// </summary>
public static class RepositoryCommands
{
    // Selectors
    public const string ShowRepositories = "repository.showSelector";
    public const string ShowWorktrees = "worktree.showSelector";
    public const string ShowBranches = "branch.showSelector";

    // Repository flyout: footer and row actions (parameter: RepositoryItem)
    public const string AddExisting = "repository.addExisting";
    public const string Clone = "repository.clone";
    public const string Initialize = "repository.initialize";
    public const string RepositorySettings = "repository.settings";
    public const string RemoveRepository = "repository.remove";

    // Worktree flyout (parameter: WorktreeItem)
    public const string NewWorktree = "worktree.new";
    public const string LockWorktree = "worktree.lock";
    public const string UnlockWorktree = "worktree.unlock";
    public const string MoveWorktree = "worktree.move";
    public const string DeleteWorktree = "worktree.delete";

    // Branch flyout (parameter: BranchItem)
    public const string SwitchBranch = "branch.switch";
    public const string NewBranch = "branch.new";
    public const string MergeBranch = "branch.merge";
    public const string DeleteBranch = "branch.delete";

    // Sync
    public const string SyncPrimary = "sync.primary";
    public const string ShowSyncMenu = "sync.showMenu";
    public const string Fetch = "sync.fetch";
    public const string Pull = "sync.pull";
    public const string Push = "sync.push";
    public const string RewriteRemote = "sync.rewriteRemote";

    public static void Register(CommandRegistry registry)
    {
        registry.Register(ShowRepositories, "Repositories", "Choose a repository", "Primary+Shift+R", "IconRepository");
        registry.Register(ShowWorktrees, "Worktrees", "Choose or manage a worktree", "Primary+Shift+T", "IconWorktree",
            CommandFlags.NeedsWorkspace);
        registry.Register(ShowBranches, "Branches", "Choose or manage a branch", "Primary+Shift+B", "IconBranch",
            CommandFlags.NeedsWorkspace);

        registry.Register(AddExisting, "Add existing…", "Add a repository or worktree you already have", "Primary+O",
            "IconFolderOpen", CommandFlags.ConflictsWithWrites, accessKey: 'A', accessScope: "repositories");
        registry.Register(Clone, "Clone…", "Clone a repository", null, "IconClone", CommandFlags.ConflictsWithWrites,
            accessKey: 'l', accessScope: "repositories");
        registry.Register(Initialize, "Initialize…", "Start a new repository in a folder", null, "IconPlus",
            CommandFlags.ConflictsWithWrites, accessKey: 'I', accessScope: "repositories");
        registry.Register(RepositorySettings, "Repository settings", "Alias, identity and remotes", null, "IconSettings");
        registry.Register(RemoveRepository, "Remove from list", "Remove from the list (files stay on disk)", null, "IconClose",
            CommandFlags.ConflictsWithWrites);

        registry.Register(NewWorktree, "New worktree…", "Create a worktree", null, "IconPlus", CommandFlags.Write);
        registry.Register(LockWorktree, "Lock…", "Lock the worktree so Git does not prune or move it", null, "IconLock",
            CommandFlags.Write);
        registry.Register(UnlockWorktree, "Unlock", "Unlock the worktree", null, "IconUnlock", CommandFlags.Write);
        registry.Register(MoveWorktree, "Move…", "Move the worktree to another folder", null, "IconMove", CommandFlags.Write);
        registry.Register(DeleteWorktree, "Delete…", "Delete the worktree folder (clean worktrees only)", null, "IconDelete",
            CommandFlags.Write);

        registry.Register(SwitchBranch, "Switch", "Switch to this branch", null, "IconBranch", CommandFlags.Write);
        registry.Register(NewBranch, "New branch…", "Create a branch at the current commit and switch to it", null, "IconPlus",
            CommandFlags.Write);
        registry.Register(MergeBranch, "Merge into current…", "Merge this branch into the current branch", null, "IconMerge",
            CommandFlags.Write);
        registry.Register(DeleteBranch, "Delete…", "Delete the branch (merged branches only)", null, "IconDelete",
            CommandFlags.Write);

        registry.Register(SyncPrimary, "Fetch", "Fetch", null, "IconFetch", CommandFlags.Write);
        registry.Register(ShowSyncMenu, "Sync options", "Fetch, pull, push or rewrite the remote branch", "Primary+Shift+Y",
            "IconChevronDown", CommandFlags.NeedsWorkspace);
        registry.Register(Fetch, "Fetch", Header.SyncRules.FetchDefault, "Primary+Shift+F", "IconFetch", CommandFlags.Write,
            accessKey: 'F', accessScope: "sync");
        registry.Register(Pull, "Pull", "Fetch and fast-forward this branch", "Primary+Shift+L", "IconPull", CommandFlags.Write,
            accessKey: 'P', accessScope: "sync");
        registry.Register(Push, "Push", "Push this branch", "Primary+Shift+P", "IconPush", CommandFlags.Write,
            accessKey: 'u', accessScope: "sync");
        registry.Register(RewriteRemote, "Rewrite remote branch…", "Replace the remote branch with the local one", null, null,
            CommandFlags.Write, accessKey: 'R', accessScope: "sync");
    }
}
