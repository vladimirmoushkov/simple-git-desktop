//! Port of `Commands/RepositoryCommands.cs`: the title bar's selectors, their repository, worktree and branch
//! commands, and sync.

use anyhow::Result;

use super::{CommandFlags, CommandRegistry, CommandSpec};

pub const SHOW_REPOSITORIES: &str = "repository.showSelector";
pub const SHOW_WORKTREES: &str = "worktree.showSelector";
pub const SHOW_BRANCHES: &str = "branch.showSelector";

pub const ADD_EXISTING: &str = "repository.addExisting";
pub const CLONE: &str = "repository.clone";
pub const INITIALIZE: &str = "repository.initialize";
pub const REPOSITORY_SETTINGS: &str = "repository.settings";
pub const REMOVE_REPOSITORY: &str = "repository.remove";

pub const NEW_WORKTREE: &str = "worktree.new";
pub const LOCK_WORKTREE: &str = "worktree.lock";
pub const UNLOCK_WORKTREE: &str = "worktree.unlock";
/// The folder that a removal set aside and did not finish.
pub const OPEN_LEFT_FOLDER: &str = "worktree.openLeftFolder";
/// What a making of a worktree that was stopped left.
pub const REMOVE_LEFT_WORKTREE: &str = "worktree.removeLeft";
pub const MOVE_WORKTREE: &str = "worktree.move";
pub const DELETE_WORKTREE: &str = "worktree.delete";

pub const SWITCH_BRANCH: &str = "branch.switch";
pub const NEW_BRANCH: &str = "branch.new";
pub const MERGE_BRANCH: &str = "branch.merge";
pub const DELETE_BRANCH: &str = "branch.delete";
pub const COMPARE_BRANCHES: &str = "branch.compare";
pub const FIND_IN_FILES: &str = "repository.findInFiles";

pub const SYNC_PRIMARY: &str = "sync.primary";
pub const SHOW_SYNC_MENU: &str = "sync.showMenu";
pub const FETCH: &str = "sync.fetch";
pub const PULL: &str = "sync.pull";
pub const PUSH: &str = "sync.push";
pub const REWRITE_REMOTE: &str = "sync.rewriteRemote";
/// "Resolve" in the header for a branch that has diverged from its upstream.
pub const RESOLVE_DIVERGED: &str = "sync.resolveDiverged";
pub const DOWNLOAD_LFS: &str = "repository.downloadLargeFiles";

/// C#: `SyncRules.FetchDefault`.
pub const FETCH_DEFAULT: &str = "Fetch from the branch's remote";

pub fn register(registry: &mut CommandRegistry) -> Result<()> {
    let (write, needs, conflicts) =
        (CommandFlags::WRITE, CommandFlags::NEEDS_WORKSPACE, CommandFlags::CONFLICTS_WITH_WRITES);
    let spec = |id: &str, label: &str, description: &str, icon: &str, flags: CommandFlags| {
        CommandSpec::new(id, label).description(description).icon(icon).flags(flags)
    };
    registry.register(
        CommandSpec::new(SHOW_REPOSITORIES, "Repositories")
            .description("Choose a repository")
            .gesture("Primary+Shift+R")
            .icon("IconRepository"),
    )?;
    registry.register(
        spec(SHOW_WORKTREES, "Worktrees", "Choose or manage a worktree", "IconWorktree", needs)
            .gesture("Primary+Shift+T"),
    )?;
    registry.register(
        spec(SHOW_BRANCHES, "Branches", "Choose or manage a branch", "IconBranch", needs).gesture("Primary+Shift+B"),
    )?;

    registry.register(
        spec(
            ADD_EXISTING,
            "Add existing…",
            "Add a repository or worktree you already have",
            "IconFolderOpen",
            conflicts,
        )
        .gesture("Primary+O")
        .access_key('A')
        .access_scope("repositories"),
    )?;
    registry.register(
        spec(CLONE, "Clone…", "Clone a repository", "IconClone", conflicts)
            .access_key('l')
            .access_scope("repositories"),
    )?;
    registry.register(
        spec(INITIALIZE, "Initialize…", "Start a new repository in a folder", "IconPlus", conflicts)
            .access_key('I')
            .access_scope("repositories"),
    )?;
    registry.register(spec(
        REPOSITORY_SETTINGS,
        "Repository settings",
        "Alias, identity and remotes",
        "IconSettings",
        CommandFlags::NONE,
    ))?;
    registry.register(spec(
        REMOVE_REPOSITORY,
        "Remove from list",
        "Remove from the list (files stay on disk)",
        "IconClose",
        conflicts,
    ))?;

    registry.register(spec(NEW_WORKTREE, "New worktree…", "Create a worktree", "IconPlus", write))?;
    registry.register(spec(
        LOCK_WORKTREE,
        "Lock…",
        "Lock the worktree so that it is not pruned or moved",
        "IconLock",
        write,
    ))?;
    registry.register(spec(UNLOCK_WORKTREE, "Unlock", "Unlock the worktree", "IconUnlock", write))?;
    registry.register(spec(MOVE_WORKTREE, "Move…", "Move the worktree to another folder", "IconMove", write))?;
    registry.register(spec(
        DELETE_WORKTREE,
        "Delete…",
        "Delete the worktree folder (clean worktrees only)",
        "IconDelete",
        write,
    ))?;

    registry.register(spec(
        REMOVE_LEFT_WORKTREE,
        "Remove what is left…",
        "Creating this worktree was interrupted: remove what is left of it",
        "IconDelete",
        write,
    ))?;

    registry.register(spec(
        OPEN_LEFT_FOLDER,
        "Open folder",
        "Open the folder in the file manager",
        "IconFolderOpen",
        CommandFlags::NONE,
    ))?;

    registry.register(spec(SWITCH_BRANCH, "Switch", "Switch to this branch", "IconBranch", write))?;
    registry.register(spec(
        NEW_BRANCH,
        "New branch…",
        "Create a branch at the current commit and switch to it",
        "IconPlus",
        write | CommandFlags::MAKES_A_BRANCH,
    ))?;
    registry.register(spec(
        MERGE_BRANCH,
        "Merge into current…",
        "Merge this branch into the current branch",
        "IconMerge",
        write,
    ))?;
    registry.register(spec(
        DELETE_BRANCH,
        "Delete…",
        "Delete the branch (merged branches only)",
        "IconDelete",
        write,
    ))?;

    registry.register(
        spec(COMPARE_BRANCHES, "Compare branches…", "Compare this branch with another branch", "IconBranch", needs)
            .gesture("Primary+Shift+D"),
    )?;

    registry.register(
        spec(FIND_IN_FILES, "Find in files…", "Find in files…", "IconSearch", needs).gesture("Primary+Shift+G"),
    )?;

    registry.register(spec(SYNC_PRIMARY, "Fetch", "Fetch", "IconFetch", write))?;
    registry.register(
        spec(
            SHOW_SYNC_MENU,
            "Sync options",
            "Fetch, pull, push or rewrite the remote branch",
            "IconChevronDown",
            needs,
        )
        .gesture("Primary+Shift+Y"),
    )?;
    registry.register(
        spec(FETCH, "Fetch", FETCH_DEFAULT, "IconFetch", write | CommandFlags::FETCHES)
            .gesture("Primary+Shift+F")
            .access_key('F')
            .access_scope("sync"),
    )?;
    registry.register(
        spec(PULL, "Pull", "Fetch and fast-forward this branch", "IconPull", write)
            .gesture("Primary+Shift+L")
            .access_key('P')
            .access_scope("sync"),
    )?;
    registry.register(
        spec(PUSH, "Push", "Push this branch", "IconPush", write)
            .gesture("Primary+Shift+P")
            .access_key('u')
            .access_scope("sync"),
    )?;
    registry.register(
        spec(
            DOWNLOAD_LFS,
            "Download LFS files",
            "Download the contents of the Git LFS files that only have their pointer",
            "IconFetch",
            write,
        )
        .access_key('D')
        .access_scope("sync"),
    )?;
    registry.register(
        CommandSpec::new(REWRITE_REMOTE, "Rewrite remote branch…")
            .description("Replace the remote branch with the local one")
            .flags(write)
            .access_key('R')
            .access_scope("sync"),
    )?;
    registry.register(spec(
        RESOLVE_DIVERGED,
        "Merge upstream branch",
        "Merge the branch that this one follows into it",
        "IconMerge",
        write,
    ))?;
    Ok(())
}
