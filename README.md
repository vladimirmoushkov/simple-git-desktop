<p align="center">
  <img src="docs/images/icon.png" width="88" height="88" alt="">
</p>

<h1 align="center">Simple Git Desktop</h1>

<p align="center">
  A native Git client for working on several branches at once.<br>
  Windows x64 · macOS on Apple silicon · Linux x64
</p>

<p align="center">
  <a href="https://github.com/vladimirmoushkov/simple-git-desktop/releases/tag/v1.0.0-rc.1"><b>Download 1.0 RC1</b></a> ·
  <a href="https://github.com/vladimirmoushkov/simple-git-desktop/releases/latest">Latest stable</a> ·
  <a href="docs/INSTALL.md">Install guide</a> ·
  <a href="#how-it-compares-with-github-desktop">Compare</a> ·
  <a href="#performance">Performance</a> ·
  <a href="CHANGELOG.md">Changelog</a>
</p>

**Simple Git Desktop** puts your worktrees, staged changes and commit history in one window.
Pick a **repository → worktree → branch**, review the diff and click a line number to stage just that change.
The commit button tells you exactly which branch will receive it.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/changes-dark.png">
  <img src="docs/images/changes-light.png" alt="The Orchard repository in split view. A check mark on line 5 shows a staged change. Both sides of the edit on line 6 are selected for staging.">
</picture>

## Why use it?

- **Change tasks without packing up your work.** Keep a feature open in one folder, fix a bug in another and review a third branch. A [Git worktree](https://git-scm.com/docs/git-worktree) gives each checkout its own files and staging area.
- **Split a mixed edit into clean commits.** Stage the fix and leave the refactor for later. In the example above, a plain ✓ marks what is already staged. The square boxes select the next two lines. You can stage the removal and addition separately.
- **Find the code you need.** Search both sides of a comparison, jump between changes and copy a path relative to the repository root. Read code in unified, split or stacked views.
- **Stay responsive in large repositories.** Version 1.0 uses Rust and GPUI, draws visible diff rows and keeps Git operations off the UI thread. It works with your installed Git and carries over your repositories, identities, settings and drafts from 0.34.3.

## How it compares with GitHub Desktop

Both apps support [worktrees](https://docs.github.com/en/desktop/making-changes-in-a-branch/managing-worktrees-in-github-desktop)
and [partial commits](https://docs.github.com/en/desktop/making-changes-in-a-branch/committing-and-reviewing-changes-to-your-project-in-github-desktop).
The difference is easiest to see when you switch between a terminal and a graphical client.

| Workflow | Simple Git Desktop 1.0 RC1 | GitHub Desktop |
| --- | --- | --- |
| Prepare a commit | Click a line number to update Git’s index immediately. Check the same change with `git diff --cached`. | Choose the lines to include in a commit in Changes. |
| Review a diff | Unified, split or stacked, with staged lines marked in the gutter. | [Unified or split](https://docs.github.com/en/desktop/making-changes-in-a-branch/committing-and-reviewing-changes-to-your-project-in-github-desktop#choosing-how-to-display-diffs), with included lines highlighted. |
| Work across branches | Move and lock worktrees, inspect stashes and cherry-pick from another branch. | Create, switch, rename and delete worktrees. [Preview and create GitHub pull requests](https://docs.github.com/en/desktop/working-with-your-remote-repository-on-github-or-github-enterprise/creating-an-issue-or-pull-request-from-github-desktop). |
| Official desktop packages | Windows, macOS and Linux | [Windows and macOS](https://docs.github.com/en/desktop/overview/supported-operating-systems-for-github-desktop) |

## Performance

On a Windows runner with **20,000 commits**, Simple Git Desktop 1.0 RC1 showed the first diff in
**150 ms**. The same task took **652 ms** in 0.34.3 and **1,539 ms** in GitHub Desktop 3.7.1.

| Median on Windows | 1.0 RC1 | 0.34.3 | GitHub Desktop 3.7.1 |
| --- | ---: | ---: | ---: |
| Launch to first diff, 20,000 commits | **150.1 ms** | 651.7 ms | 1,539.3 ms |
| Open History to the first commit | **14.7 ms** | 41.4 ms | 57.2 ms |
| Select a changed file to its first diff rows | **14.0 ms** | 43.4 ms | 146.7 ms |
| Launch to first diff, 1 million commits | **293.2 ms** | 680.4 ms | 2,363.4 ms |
| Open a 30,000-line rewrite | **114.5 ms** | 155.7 ms | 601.1 ms |
| Refresh an unchanged checkout | **33.6 ms** | 35.3 ms | — |
| Private memory, 20,000 commits | **53.7 MiB** | 134.1 MiB | 382.9 MiB |
| Private memory, 1 million commits | **67.8 MiB** | 164.9 MiB | 382.2 MiB |

Each fixture ran on its own Windows VM. All clients used the same checkout on that VM for 12 rounds
in rotating order. Simple Git Desktop reports presented frames. For GitHub Desktop we estimated the
first visible frame from its rendered rows. Private memory includes all app processes about half a second
after the first diff. These are measurements of the tested versions and hardware.

Refresh was 5% quicker than 0.34.3 in this run, short of the 25% target. The dash marks the lack of a
comparable F5 measurement. In a [second run on different hardware](docs/perf/GPUI.md#six-series-release-comparison),
RC1 still started faster but took longer than 0.34.3 to refresh and open the large rewrite.

These measurements cover the original RC1. [Full results and method](docs/perf/GPUI.md) ·
[Individual samples](docs/perf/desktop-rc1.csv) · [Benchmark run](https://github.com/vladimirmoushkov/simple-git-desktop/actions/runs/49129710140)

### How it stays responsive

- The diff draws visible rows and shapes long lines in chunks. Jumping across a long Unicode line uses a character index. Selecting lines and staging a hunk leave Git writes and patch preparation on a worker.
- History and comparisons reuse bounded caches. Changing the selected file retires previous reads. Syntax highlighting can refine the visible code after it appears.
- Returning to an unchanged checkout can skip Git processes. F5 requests a fresh read. Submodule details load separately so the main list can appear first.
- **Speed up Git** enables Git's file monitor where supported and its untracked-file cache. The setting is local to the repository and affects other Git clients too. You can undo it or change it in [Repository settings](docs/INSTALL.md#faster-on-large-repositories).

## Work on several branches

**Repositories.** Open an existing repository or linked worktree, clone a remote, or initialize a folder. Give a
repository a short alias and set its default commit identity and remotes. Choose an editor in Settings. Removing it from the list leaves
the files on disk. The folder and terminal buttons open the current checkout.

**Worktrees.** Create a checkout for a new or existing branch. Move it, lock it against pruning, unlock it, or remove
a clean worktree. The selector marks missing and locked folders. Choosing a branch already open elsewhere takes you
to its worktree.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/worktrees-dark.png">
    <img src="docs/images/worktrees-light.png" width="570" alt="Worktree selector with a main checkout, feature checkout and locked hotfix folder.">
  </picture>
</p>

**Branches and stashes.** Create, switch, merge and delete merged branches. When switching with edits, choose how
to carry them over or use **Stash and switch**. Stashes are shared across worktrees. See which came from the
current branch, inspect their files and diffs, then apply, apply and delete, or delete a stash. Include untracked
files when needed.

## Review and commit

| What you want to do | How |
| --- | --- |
| Stage one addition or removal | Click its number, or right-click the change and choose **Stage line**. In Staged, use **Unstage line**. |
| Stage several lines | Check individual lines, drag along a gutter or Shift-click for a range on that side. Press Enter or click **Stage**. Esc clears the selection. |
| Stage a whole hunk | Point at the hunk and click the plus beside the scrollbar. The minus unstages a hunk. With full context on, the hunk covers the file. |
| Stage files | Use a row button, multi-select, or **Stage all**. The section menu can select all, clear or invert the selection. |
| Copy a path | Open **More** above the diff. **Copy path** gives the local path. **Copy relative path** gives a shareable path such as `src/app/Main.cs`. |
| Finish the commit | Write a message, expand the editor for a Markdown preview, choose an identity and check the branch on **Commit**. You can undo the latest eligible local commit. |

If a line has changed since you viewed it, refresh and select it again. Turn off **Ignore whitespace changes** to
stage by line. Binary files, symlinks, conflicts, filtered files such as Git LFS objects, and submodule pointers use
whole-file actions. Git writes the index, preserving the file's line endings and encoding.

### Read the diff

Choose **Unified**, **Split** or **Stacked**. Both panes scroll together vertically and horizontally. Word highlights
show edits within a line. The overview ruler and previous/next buttons help you move across a large file. Show the
whole file, ignore whitespace, inspect renames, file modes and missing final newlines, or export the patch.

The magnifier searches displayed text literally and ignores case. Shared context counts once. **Show the whole file**
includes collapsed lines in the search. A plus after the count means Find has reached 20,000 matches. Narrow the
query to see the rest. Drag to copy code, double-click a line, or use **Select all** on the side you want.

Syntax colors cover about 100 languages and common filenames, including Dockerfile, Makefile, SQL, Kotlin, Lua,
Scala, Haskell, Elixir, Zig, Nix, HCL, Git ignore files, attributes and rebase instructions. Perl, SCSS, Less,
Fish, Vim, CSV and LaTeX use lightweight lexical highlighting.

## History, conflicts and submodules

**History** marks unpushed commits. Search by ID or message, filter changed files, compare a merge with any parent,
copy the commit ID or message, or show the commit in a terminal. Select consecutive commits to squash them when
eligible.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/history-dark.png">
  <img src="docs/images/history-light.png" alt="History with the commit list, changed files and the selected file's comparison.">
</picture>

**Cherry-pick** from another branch's history. See which commits your branch lacks, select one or several, and apply
them oldest first. By default Git records the source commit with `-x`. If Git stops, inspect the conflict, choose a
side or edit the file, mark it resolved, then continue, skip the commit or abort.

**Submodules** show whether the checked-out commit moved or files changed inside. Inspect commits between the
recorded and checked-out versions. Initialize one or all, update to the recorded revision, pull the latest revision,
stage the new pointer, sync a URL, add or remove a submodule. Open a submodule as a repository and use **Back** to
return to its parent.

## Sync and accounts

The primary button offers the next action, including Fetch, Pull, Push or Publish. Hover to see incoming and
outgoing commits with authors, IDs and ages. Pull fast-forwards. Diverged branches need a merge or rebase.
The sync menu groups the individual operations and a separately confirmed remote rewrite with a lease check.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/sync-card-dark.png">
    <img src="docs/images/sync-card-light.png" width="480" alt="Sync preview listing commits to pull and push.">
  </picture>
</p>

Progress, cancellation and error details appear above the comparison. You can cancel transfers while it is safe
to do so. Local writes finish once started. A cancelled clone preserves unrelated destination files. If a
cancelled submodule add leaves files to inspect, open **Details** before retrying.

Choose Git defaults, Git Credential Manager, an OpenSSH key or agent, or Plink with Pageant for a remote.
The GitHub accounts dialog manages accounts through Git Credential Manager. Git's helpers handle credentials.
Commit identities are configured separately. [Authentication design](docs/AUTH-DESIGN.md)

## Keyboard shortcuts

Use ⌘ in place of Ctrl on macOS. Alt access keys are available on Windows and Linux.

| Action | Shortcut |
| --- | --- |
| Open an existing repository | Ctrl+O |
| Repository, worktree or branch selector | Ctrl+Shift+R, Ctrl+Shift+T, Ctrl+Shift+B |
| Changes or History | Ctrl+1, Ctrl+2 |
| Next or previous pane | F6, Shift+F6 |
| Refresh | F5 |
| Search commits, or search text with the diff focused | Ctrl+F |
| Find next or previous match | F3, Shift+F3 or Enter, Shift+Enter in Find |
| Next or previous change | F7, Shift+F7 |
| Pick a changed line, move between lines or switch sides | Space, ↑/↓, ←/→ |
| Open a context menu | Shift+F10 or the menu key |
| Commit or stash | Ctrl+Enter, Ctrl+Shift+S |
| Cherry-pick | Ctrl+Shift+C |
| Sync options | Ctrl+Shift+Y |
| Fetch, pull or push | Ctrl+Shift+F, Ctrl+Shift+L, Ctrl+Shift+P |
| Settings | Ctrl+, |

## Download and verify

**[1.0 RC1](https://github.com/vladimirmoushkov/simple-git-desktop/releases/tag/v1.0.0-rc.1)** is a pre-release.
Install [Git 2.36 or later](https://git-scm.com/downloads) first. The [latest stable release](https://github.com/vladimirmoushkov/simple-git-desktop/releases/latest)
and the [Microsoft Store edition](https://apps.microsoft.com/detail/9P031ZHR6D4R) remain available separately.

| Platform | Installer | Portable |
| --- | --- | --- |
| Windows 10 or 11, x64 | Per-user MSI | ZIP |
| macOS 14 or newer, Apple silicon | DMG | ZIP |
| Debian 12 or Ubuntu 24.04, x64 | DEB | tar.gz |
| Fedora, x64 | RPM | tar.gz |
| Arch Linux, x64 | pkg.tar.zst | tar.gz |

Verify the downloaded file against **SHA256SUMS**. The GitHub builds lack trusted publisher signatures.
Windows SmartScreen or macOS Gatekeeper may prompt on first use. See the [installation and verification guide](docs/INSTALL.md).
Store users get updates from Microsoft. Other editions can check GitHub for updates once a day. You can turn
that off in Settings. The app has no telemetry. [Privacy](docs/PRIVACY.md)

Choose the system, light or dark theme. The Settings gear and dropdown arrows animate without moving their click targets. Reduced motion skips the transitions. **Settings → About → Copy diagnostics** collects version and platform
information for a [bug report](https://github.com/vladimirmoushkov/simple-git-desktop/issues).
Review the [known gaps](docs/RUST-GAPS.md) and [physical desktop checklist](docs/RUST-REAL-MACHINES.md) for RC1.

## Build and test

Use the Rust toolchain pinned in [rust-toolchain.toml](rust-toolchain.toml), the native build tools for your
platform, and Git. The default branch contains the Rust edition. For the release snapshot, check out `v1.0.0-rc.1`.

```sh
git clone https://github.com/vladimirmoushkov/simple-git-desktop.git
cd simple-git-desktop
cargo build --locked --profile dev-opt -p sgd_app
cargo test --locked --workspace --no-fail-fast --profile dev-opt
cargo run --locked --profile dev-opt -p sgd_app -- --selfcheck --area all
```

The packaged executable also accepts `--version` and `--selfcheck --area all`. The latter runs against
temporary repositories. [Rust architecture and testing](docs/RUST.md) · [Design](docs/DESIGN.md) ·
[Packaging](docs/PACKAGING.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md)

## License

Simple Git Desktop 1.0 is licensed under the [GNU General Public License, version 3 or later](LICENSE).
The [C# branch](https://github.com/vladimirmoushkov/simple-git-desktop/tree/c_sharp/main) preserves 0.34.3 and the earlier Apache 2.0 releases. See the [third-party notices](THIRD-PARTY-NOTICES.md).

Simple Git Desktop is an independent project with no affiliation to GitHub.
