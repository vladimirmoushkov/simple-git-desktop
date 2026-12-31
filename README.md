<p align="center">
  <img src="docs/images/icon.png" width="82" height="82" alt="">
</p>

<h1 align="center">Simple Git Desktop</h1>

<p align="center"><strong>Simple. Slick. Fast.</strong><br>
Windows x64 · macOS on Apple silicon · Linux x64</p>

<p align="center">
  <a href="https://github.com/vladimirmoushkov/simple-git-desktop/releases"><b>Download</b></a> ·
  <a href="#performance">Performance</a> ·
  <a href="#features">Features</a> ·
  <a href="#how-to-install">Install</a> ·
  <a href="#how-to-contribute">Contribute</a>
</p>

## What is it?

Simple Git Desktop is a **native Git client that puts actions next to the work they affect**.
Click a changed line number to stage it. Click it in **Staged** to unstage it.
The commit button names the branch that will receive your changes.
The sync button offers **Fetch**, **Pull**, **Push** or **Publish**, depending on the state of that branch.

**Git does not have to be installed.** The app reads and writes repositories with its own built-in engine and follows
your Git configuration.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/changes-dark.png">
  <img src="docs/images/changes-light.png" alt="The Orchard checkout with line 5 already staged, both sides of line 6 selected and a Commit to feature/irrigation button.">
</picture>

In this example, the ✓ on line 5 means it’s already staged. The two boxes on line 6 select the old
and new values. Press **Stage** to include that edit and leave the rest of the file alone.

## Why I built it

I wanted a faster take on GitHub Desktop. I liked having my changes, the diff and the commit
button in one window. I wanted to keep that simplicity and move quickly through a dozen files,
even in a repository with a million commits.

I also kept going back to the terminal for small but important details. When I backport a fix to a
release branch, I use **`git cherry-pick -x`** so I can trace the fix back to the original commit.
Simple Git Desktop does that by default. You can see the command before you run it and turn off
the reference for an individual cherry-pick.

![A fix on main is cherry-picked onto release/1.4. The new commit has a different ID but its message records the original ID.](docs/images/cherry-pick.svg)

## Performance

Version 1.0 against 0.34.3, the current release: 100 % is the time that 0.34.3 takes. The figures are medians of runs by
turns, on a Windows machine that GitHub hosts (four processors, 16 GB).

| What you wait for | Version 1.0 |
| --- | --- |
| Start until you can work, 5,000 files | about 15 % |
| Start until you can work, 100,000 files | about a third |
| Refresh, 5,000 files | about 40 % |
| Opening History, 20,000 commits | about a quarter |
| A file's diff | about a third in Changes, about 55 % in History |
| A diff of 60,000 lines | about 35 % |
| Opening a commit that changes 5,000 files | about half |

With 5,000 files the app is ready about a tenth of a second after the start, with 100,000 after about a quarter.

[Earlier measurements and method](docs/perf/GPUI.md)

## Features

### Work on several branches at once

Pick a **repository → worktree → branch** in the title bar. Keep an unfinished feature in one folder,
fix a bug in another and review a third branch. Each [worktree](https://git-scm.com/docs/git-worktree)
has its own files and staging area.

**One default window, one per checkout.** Launch normally to return to the default window.
Pass a checkout folder to open it separately. Launch the same path again to bring that window
forward. Linked worktrees have different paths, so you can keep both open. Switching branches or
repositories inside a window leaves its launch identity unchanged.

**Repositories.** Open an existing repository or linked worktree, clone a remote, or initialize a folder. Give a
repository a short alias and set its default commit identity and remotes. Choose an editor in Settings. Removing a repository from the list leaves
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

### Review and commit

| What you want to do | How |
| --- | --- |
| Stage one addition or removal | Click its number, or right-click the change and choose **Stage line**. In Staged, use **Unstage line**. |
| Stage several lines | Check individual lines, drag along a gutter or Shift-click for a range on that side. Press Enter or click **Stage**. Esc clears the selection. |
| Stage a whole hunk | Point at the hunk and click the plus beside the scrollbar. The minus unstages a hunk. With full context on, the hunk covers the file. |
| Stage files | Use a row button, multi-select, or **Stage all**. The section menu can select all, clear or invert the selection. |
| Discard changes or delete a file | Right-click the file and choose **Discard changes…** or **Delete file…**, or press Delete (on macOS also ⌘⌫). A question comes first and names the files, those that will be deleted before the others. A copy goes into the stash list, and **Undo** in the status row brings the files back, with what was staged. Where there is no commit yet, or the new files together are larger than 100 MB, no copy is kept, and the question says that it can't be undone. |
| Copy a path | Open **More** above the diff. **Copy path** gives the local path. **Copy relative path** gives a shareable path such as `src/app/Main.cs`. |
| Finish the commit | Write a message, expand the editor for a Markdown preview, choose an identity and check the branch on **Commit**. You can undo the latest eligible local commit. |

If a line has changed since you viewed it, refresh and select it again. Turn off **Ignore whitespace changes** to
stage by line. Binary files, symlinks, conflicts, filtered files such as Git LFS objects, and submodule pointers use
whole-file actions. Staging preserves the file's line endings and encoding.

### Read and search a diff

Choose **Unified**, **Split** or **Stacked**. Both panes scroll together vertically and horizontally. Word highlights
show edits within a line. The overview ruler and previous/next buttons help you move across a large file. Show the
whole file, ignore whitespace, inspect renames, file modes and missing final newlines, or export the patch.

**Find in comparison** searches both sides. Use the magnifier or Ctrl+F with the diff focused. Search is literal and ignores case. Shared context counts once. **Show the whole file**
includes collapsed lines in the search. A plus after the count means Find has reached 20,000 matches. Narrow the
query to see the rest. Drag to copy code, double-click a line, or use **Select all** on the side you want.

**Find in files** (Ctrl+Shift+G, or the search button beside Refresh) searches the contents of the checkout's files: plain text
or an extended regular expression, whole words, one folder, with or without new files.

**Blame** shows who last changed each line, in which commit and how long ago. From a line, open its commit in History or see the
file as it was before that change. Right-click a file, or open **More** above the diff.

Syntax colors cover about 100 languages and common filenames, including Dockerfile, Makefile, SQL, Kotlin, Lua,
Scala, Haskell, Elixir, Zig, Nix, HCL, Git ignore files, attributes and rebase instructions. Perl, SCSS, Less,
Fish, Vim, CSV and LaTeX use lightweight lexical highlighting.

### History, conflicts and submodules

**History** marks unpushed commits. Search by ID or message, filter changed files, compare a merge with any parent,
copy the commit ID, message or details. Select consecutive commits to squash them when
eligible.

**History of this file**, in a file's menu, lists only the commits that changed it, also under its earlier names.
**Compare branches** (Ctrl+Shift+D) shows the commits that one branch has and another lacks, in both directions, or every
file that differs between the two.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/history-dark.png">
  <img src="docs/images/history-light.png" alt="History with the commit list, changed files and the selected file's comparison.">
</picture>

**Cherry-pick** from another branch's history. See which commits your branch lacks, select one or several, and apply
them oldest first. By default the source commit is recorded, as `git cherry-pick -x` does. If it stops on a conflict, look at it, choose a
side or edit the file, mark it resolved, then continue, skip the commit or abort.

**A merge** that stops can be finished with **Commit** or aborted. Before it aborts, the app lists what would be lost.

**Submodules** show whether the checked-out commit moved or files changed inside. Inspect commits between the
recorded and checked-out versions. Initialize one or all, update to the recorded revision, pull the latest revision,
stage the new pointer, sync a URL, add or remove a submodule. Open a submodule as a repository and use **Back** to
return to its parent.

### Sync and accounts

The primary button offers the next action, including Fetch, Pull, Push or Publish. Hover to see incoming and
outgoing commits with authors, IDs and ages. Pull fast-forwards. A diverged branch is merged from the same button.
The sync menu groups the individual operations and a separately confirmed remote rewrite with a lease check.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/sync-card-dark.png">
    <img src="docs/images/sync-card-light.png" width="480" alt="Sync preview listing commits to pull and push.">
  </picture>
</p>

Progress, cancellation and error details appear above the comparison. You can cancel transfers while it is safe
to do so, staging or unstaging files and a commit until they are recorded, and a cherry-pick until it changes the
first file. After that, and in every other local write, the work finishes once started; **Cancel** is there only while
large files are downloaded or your signing program is waited for. A cancelled clone preserves unrelated destination
files. If a cancelled submodule add leaves files to inspect, open **Details** before retrying.

Choose how each remote signs in: automatically, HTTPS with an account name, SSH with a private key file, or SSH with
an agent. When a server needs something, the app asks: a user name and password or token, a key's passphrase, whether
to trust an unknown SSH server or a certificate, or your Windows account. Saved sign-ins of Git Credential Manager are
read; the **GitHub accounts** dialog lists them. Git LFS files are downloaded and uploaded by the app.
Commit identities are configured separately. [Authentication design](docs/AUTH-DESIGN.md)

### Appearance and shortcuts

Drag the checkout path or empty space in either row of the dark header to move the window.
Double-click to maximize or restore on Windows and Linux. On macOS, double-click uses your
configured title-bar action. Linux and macOS also let you drag from a selector. A click opens it.
See [Linux window options](docs/INSTALL.md#linux) to change display protocol or request a system frame.

Choose light, dark or system colors. The Settings gear and dropdown arrows respond to clicks with
short transitions and respect reduced motion. The app has no telemetry. You can turn off the daily
update check in Settings. Microsoft handles updates for the Store edition. [Privacy](docs/PRIVACY.md)

<details>
<summary><strong>Keyboard shortcuts</strong></summary>

Use ⌘ in place of Ctrl on macOS. Alt access keys are available on Windows and Linux.

| Action | Shortcut |
| --- | --- |
| Open an existing repository | Ctrl+O |
| Repository, worktree or branch selector | Ctrl+Shift+R, Ctrl+Shift+T, Ctrl+Shift+B |
| Changes or History | Ctrl+1, Ctrl+2 |
| Next or previous pane | F6, Shift+F6 |
| Refresh | F5 |
| Search commits, or search text with the diff focused | Ctrl+F |
| Find in files | Ctrl+Shift+G |
| Compare branches | Ctrl+Shift+D |
| Find next or previous match | F3, Shift+F3 or Enter, Shift+Enter in Find |
| Next or previous change | F7, Shift+F7 |
| Pick a changed line, move between lines or switch sides | Space, ↑/↓, ←/→ |
| Discard changes or delete the selected files | Delete, on macOS also ⌘⌫ |
| Open a context menu | Shift+F10 or the menu key |
| Commit or stash | Ctrl+Enter, Ctrl+Shift+S |
| Cherry-pick | Ctrl+Shift+C |
| Sync options | Ctrl+Shift+Y |
| Fetch, pull or push | Ctrl+Shift+F, Ctrl+Shift+L, Ctrl+Shift+P |
| Settings | Ctrl+, |

</details>

<details>
<summary><strong>How the workflow compares with GitHub Desktop</strong></summary>

Both apps support [worktrees](https://docs.github.com/en/desktop/making-changes-in-a-branch/managing-worktrees-in-github-desktop)
and [partial commits](https://docs.github.com/en/desktop/making-changes-in-a-branch/committing-and-reviewing-changes-to-your-project-in-github-desktop).
The difference is easiest to see when you switch between a terminal and a graphical client.

| Workflow | Simple Git Desktop | GitHub Desktop |
| --- | --- | --- |
| Prepare a commit | Click a line number to update Git’s index immediately. Check the same change with `git diff --cached`. | Choose the lines to include in a commit in Changes. |
| Review a diff | Unified, split or stacked, with staged lines marked in the gutter. | [Unified or split](https://docs.github.com/en/desktop/making-changes-in-a-branch/committing-and-reviewing-changes-to-your-project-in-github-desktop#choosing-how-to-display-diffs), with included lines highlighted. |
| Work across branches | Move and lock worktrees, inspect stashes and cherry-pick from another branch. | Create, switch, rename and delete worktrees. [Preview and create GitHub pull requests](https://docs.github.com/en/desktop/working-with-your-remote-repository-on-github-or-github-enterprise/creating-an-issue-or-pull-request-from-github-desktop). |
| Official desktop packages | Windows, macOS and Linux | [Windows and macOS](https://docs.github.com/en/desktop/overview/supported-operating-systems-for-github-desktop) |

</details>

## How to install

1. Nothing else to install: the app reads and writes repositories itself. Hooks, signed commits and some SSH settings
   use [other programs](docs/INSTALL.md#other-programs-the-app-can-use).
2. Choose a package from [the releases](https://github.com/vladimirmoushkov/simple-git-desktop/releases). The
   [Microsoft Store edition](https://apps.microsoft.com/detail/9P031ZHR6D4R) updates itself.
3. [Verify the checksum](docs/INSTALL.md#verify-a-download), close the old app and install or extract the package.
   Settings, repositories, identities and drafts carry over from 0.34.3.

| Platform | Installer | Portable |
| --- | --- | --- |
| Windows 10 or 11, x64 | `.msi`, per user | `.zip` |
| macOS 14 or newer, Apple silicon | `.dmg` | `.zip` |
| Debian 12+ or Ubuntu 24.04+, x64 | `.deb` | `.tar.gz` |
| Fedora, x64 | `.rpm` | `.tar.gz`; on Fedora 45 install `openssl3-libs` first |
| Arch Linux, x64 | `.pkg.tar.zst` | `.tar.gz`; install `openssl-3` first |

Pre-release downloads lack trusted publisher signatures. See the [installation guide](docs/INSTALL.md) for Windows
SmartScreen and macOS Gatekeeper instructions.

**On first launch**, choose **Add existing** for a checkout on disk, **Clone** for a remote repository
or **Initialize** for a new project.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/welcome-dark.png">
    <img src="docs/images/welcome-light.png" width="640" alt="First launch with Add existing, Clone and Initialize actions.">
  </picture>
</p>

## How to contribute

- **Report a bug.** [Open an issue](https://github.com/vladimirmoushkov/simple-git-desktop/issues/new/choose) with your OS, package, steps and expected result. **Settings → About → Copy diagnostics** collects version information. Remove private details before posting. For security reports, follow [SECURITY.md](SECURITY.md).
- **Test a desktop.** The [Mac and Linux checklist](docs/RUST-REAL-MACHINES.md) covers window controls, display scaling and accessibility on physical machines. Check the [known gaps](docs/RUST-GAPS.md) first.
- **Send a fix.** Branch from `main`, keep the pull request focused and include a regression test. For a UI change, show light and dark renders. For a performance change, include the fixture, sample count, median and p95.

![Branch from main, make a change, run the tests and open a pull request for review.](docs/images/contribute.svg)

### Build and test

Use the [pinned Rust toolchain](rust-toolchain.toml), Git (for the sources and the tests) and the
[native build prerequisites](docs/RUST.md#commands).

```sh
git clone https://github.com/vladimirmoushkov/simple-git-desktop.git
cd simple-git-desktop
cargo build --locked --profile dev-opt -p sgd_app
cargo test --locked --workspace --no-fail-fast --profile dev-opt
cargo run --locked --profile dev-opt -p sgd_app -- --selfcheck --area all
```

[Contributing guide](CONTRIBUTING.md) · [Rust architecture and testing](docs/RUST.md) ·
[Design](docs/DESIGN.md) · [Packaging](docs/PACKAGING.md)

### License

Simple Git Desktop 1.0 is licensed under the [GNU General Public License, version 3 or later](LICENSE).
The [C# branch](https://github.com/vladimirmoushkov/simple-git-desktop/tree/c_sharp/main) preserves 0.34.3 and the earlier Apache 2.0 releases. See the [third-party notices](THIRD-PARTY-NOTICES.md).

Simple Git Desktop is an independent project with no affiliation to GitHub.
