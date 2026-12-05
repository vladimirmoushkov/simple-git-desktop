# Git Worktree Client

Git Worktree Client is a native Windows desktop app for everyday Git work across multiple checkouts of the same repository.

## Run the review build

Extract `artifacts/GitWorktreeClient-win-x64-qa-fix-review-r32.zip` and open `GitWorktreeClient.exe` from the extracted folder. The package includes the .NET desktop runtime and uses your installed [Git for Windows](https://gitforwindows.org/).

1. Drag the blank space beside the selectors to move the window. Click the repository name for the registered list and its **Add** and **Clone** actions. Open a row’s pencil to edit its alias, commit identity, remotes or authentication.
2. Switch checkouts and branches from the adjacent pickers. Open either list for **New** or **Delete**. Git protects locked or dirty worktrees and checked-out or unmerged branches. Hold the sync button or use its chevron for related actions. Progress and **Cancel** appear in the header.
3. Use Refresh on the right of **Changes** or press **F5**. The Unstaged header has select all, clear selection, and invert selection controls. The right-click Stage and Unstage actions show how many selected files they apply to. The Staged pane appears when the worktree has staged files.
4. Opening a checkout shows its first uncommitted file, or the first changed file from its tip commit when clean. Explorer and CMD are beside the diff modes for working files. Both split layouts link scrolling on both axes. Shift plus the mouse wheel scrolls horizontally.
5. **History** selects the newest commit and its first changed file. Search by commit ID or message, and filter the changed files separately. The icons beside the commit range enable Undo for the current tip and Squash for consecutive eligible commits.
6. Pick a commit identity beside **Commit**. **Edit identities** in **Settings** or **Repository settings** opens the shared profile manager. Automatic mode keeps repository and worktree Git values and inherits the app’s default for the other fields. The latest commit waiting to push appears below the composer. Undo keeps the working files and puts the changes into Unstaged when the index is clean, or preserves the existing staging otherwise.
7. Choose Git defaults, HTTPS through Git Credential Manager, an OpenSSH key file, an OpenSSH agent or Plink/Pageant in repository settings or during clone. A configured YubiKey can authenticate through a compatible agent. **Rewrite remote branch** is offered only for up to five commits of divergence on either side with remote-only commits present. It requires branch-name confirmation and a lease pinned to the last fetched remote tip.

## Build from source

Use the .NET 10 SDK on Windows.

```powershell
dotnet build GitWorktreeClient.sln -c Release
dotnet run --project src/GitWorktreeClient.App -c Release
dotnet run --project tests/GitWorktreeClient.IntegrationTests -c Release
```

## Review checks

The real-Git integration harness passed worktree isolation and management, local remote synchronization, divergent pull handling, and root, merge, rename, and binary diffs. The WPF smoke test exercised staging in a linked worktree, switching checkouts, opening a large commit, paging through its patch, and showing the exact commit count. A separate check confirmed foreground C# syntax colors in the final package.

The scale fixture contained 1,000,002 commits, 100,000 tracked paths, five linked worktrees, a 5,000-file commit, and a 60,009-line unified patch. In one local run the Git core returned the first 200 commits in about 460 ms and the first 400 patch lines in about 310 ms. Full status on the 100,000-path checkout took about 13 seconds. The original review build showed the first native window in 4.4 seconds and an idle working set of about 252 MiB with a linked checkout open.

The UX review build was checked through the native window for dragging and caption controls, the registered repository list, hold-to-open sync options, multi-file stage and unstage menus, and commit search. A read-only opening of `C:\dev\reference-repo` returned History rows in about 2.7 seconds after selecting the tab during one run. On the million-commit fixture, a search displayed progress, responded to Cancel, and allowed switching back to Changes in about 140 ms during a separate search.

The workspace and composer build passed WPF checks for the aligned divider, folded staged pane, three diff layouts, and Markdown editing in the expanded panel. The real-Git checks covered whitespace filtering, merge, squash, undo, and remote rewrite against a disposable bare remote. A stale remote tip and a changed push URL both rejected the prepared rewrite.

The visual diff build passed WPF checks for proportional scrolling in both directions and on both axes with long source lines, compact menu layout, selection controls, and light and dark contrast. Git checks covered restoring the first commit's message and staged files, and squashing three older consecutive commits while preserving the later commit and staged work.

Git Credential Manager was detected. A live private GitHub sign-in and fetch after restarting the app still need to be exercised with a review account.

The [implementation plan](IMPLEMENTATION_PLAN.md) describes the worktree model, scaling approach, and review criteria.
