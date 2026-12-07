# Windows Git Worktree Client

Written before the project was renamed from Git Worktree Client to Simple Git Desktop; names are as they were then.

## First release

Build a Windows 11 x64 desktop client in C# on .NET 10 LTS. Use WPF and its Fluent theme for the interface, AvalonEdit for read-only diffs, TextMateSharp for language grammars, and the installed Git for Windows for Git operations. Use a single window with a repository and worktree selector, a branch and sync command bar, Changes and History views, and a commit area. Keep file lists and history keyboard-accessible and virtualized.

The review build should support opening, cloning, and initializing repositories, reopening recent repositories, creating and switching branches, staging and unstaging files, committing, fetching, fast-forward pulls, pushing, and publishing a new branch. Surface Git errors with the affected repository or operation. Provide shortcuts to File Explorer and the terminal. Use the user's installed Git configuration for identity and remotes.

## Review follow-up

1. Profile refresh on the real reference repository checkout and on the 2,000-selected-file fixture. Measure Git read time, time spent applying results on the dispatcher, and the worst input-dispatch gap. Keep selection and the diff viewport stable. Check unchanged refresh, a sparse changed refresh, cancellation, and a switch to History during refresh.
2. Compare the repository registry, worktree picker, current branch, and author email with Git on both Reference paths. Test Git's worktree, repository, and global precedence and test that an explicit author choice persists for one repository across restart. Use disposable fixtures for Git writes.
3. Check header separation and both input hints at minimum and wide widths in light and dark mode. Verify the caret starts at the hint's insertion point. Keep History paging beside search. Exercise single- and multi-commit actions, commit ID and full-message copy, Explorer and Terminal, and exact counts in Stage and Unstage menus.
4. Replay the original 12 QA cases on the new archive along with the checks above. Record measurements, any failed or incomplete cases, and the exact archive SHA-256 before handing the build over for review. [Original findings](artifacts/diff-review/QA-REPORT.md)

## Milestones

### 1. Git and worktree model

- Discover the common Git directory and the selected checkout's Git directory with `git rev-parse`. Read `git worktree list --porcelain -z`. Group repository entries by the common directory and keep the path, HEAD, index, and operation state of each checkout distinct. Support discovery from the main checkout, from a linked checkout, and from a bare repository with linked checkouts.
- Display path, branch or detached HEAD, and lock or missing status. Select or open a checkout, create one from a new or existing branch, move, lock or unlock, and remove clean linked worktrees. When a branch is already checked out, route the user to its checkout. Preserve Git's lock, branch occupancy, and clean-removal checks.
- Launch Git with an argument list and an explicit working directory. Scope mutations to the initiating checkout and serialize writes that share repository metadata. Refresh worktree and status state after mutations. Parse stable NUL-delimited output for status and worktrees. Preserve literal pathspecs when staging or unstaging user files.

### 2. Changes and remote workflow

- Show staged and unstaged changes with an on-demand unified diff. Support staging and unstaging by file and committing with a message. Report interrupted operations and divergence and expose Open in Terminal for resolution. Use the configured upstream for synchronization and make first push set the upstream.
- Delegate GitHub HTTPS login, reuse, and account-specific logout to Git Credential Manager. Use Windows Credential Manager for the standard Windows GCM setup. Surface the selected account and the shared scope before forgetting it. Use configured SSH for SSH remotes. Keep saved preferences in Local AppData and avoid recording credential material in settings or diagnostics.

### 3. Large histories, large commits, and highlighting

- Stream `git log` from a fixed commit tip in batches and virtualize the displayed rows. Put page controls beside the search field. Show upstream ahead and behind values when an upstream is available.
- Load changed-file metadata before the selected file patch. Support filtering and any file in a large commit. Show root commits and compare merge commits to the first parent by default, with a way to select another parent. Handle renamed and binary files. Page large output, bound UI memory and render work, and provide an external viewer path for exceptionally large files. Cancel superseded read operations and keep the current selection independent of late results.
- Color code through an AvalonEdit line renderer using TextMate grammars selected by filename. Preserve independent old and new syntax state for patch lines and use plain text for unsupported or exceptionally expensive input. Use a separate visual indicator for added and removed lines. Run expensive tokenization away from the dispatcher.

### 4. Review package and acceptance

- Produce a Release build and a self-contained win-x64 package. Document launch, Git for Windows and Credential Manager prerequisites, and the normal review flow.
- Exercise real temporary repositories for local changes, branch occupancy, staged-state isolation across two dirty worktrees, bare-root discovery, lock and removal, first push and fast-forward pull against a local bare remote, a rejected divergent pull, and paths with spaces or Unicode.
- Verify history paging, root and merge commits, rename and binary handling, large commit file lists, bounded patch viewing, and syntax highlighting. Use a synthetic repository for scale measurements. The target fixture has 100,000 tracked paths, one million commits, several worktrees, and a commit changing 5,000 files. Record fixture sizes and measurements actually reached. Treat the earlier startup, status, and memory numbers as targets until measured.
- Smoke-test the packaged WPF app through its normal startup, repository selection, worktree switching, status, history, and diff entry points. Confirm the configured GCM executable is reachable. A live private GitHub OAuth sign-in and post-restart fetch require a review account and repository. Record the status of that check in the handoff.
