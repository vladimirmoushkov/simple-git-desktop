<p align="center">
  <img src="docs/images/icon.png" width="82" height="82" alt="">
</p>

<h1 align="center">Simple Git Desktop</h1>

<p align="center"><strong>Simple. Slick. Fast.</strong><br>
Windows x64 · macOS on Apple silicon · Linux x64</p>

<p align="center">
  <a href="https://github.com/vladimirmoushkov/simple-git-desktop/releases/tag/v1.0.0-rc.1.build.4"><b>Download RC1+BUILD004</b></a> ·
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

**150 ms to the first diff. 14 ms to open another changed file. 54 MiB of private memory.**
Those are medians for the original 1.0 RC1 on Windows. The same tasks in GitHub Desktop 3.7.1
measured 1,539 ms, 147 ms and 383 MiB.

![Launch to first diff on a 20,000-commit repository. RC1 took 150.1 ms, 0.34.3 took 651.7 ms and GitHub Desktop took 1,539.3 ms.](docs/images/first-diff.svg)

**How we measured.** We ran the released Windows apps on generated repositories. Each repository
had its own Windows VM. All three apps used the same checkout on that VM for 12 rounds, rotating
which went first. We discarded a warm-up round and started a fresh process for every measured run.

The launch timer starts before the process opens and stops at the first diff rows. For file selection,
we timed the same 11 files per round. Simple Git Desktop reports when it presents a frame. For GitHub
Desktop, a local observer estimates that point from the rendered rows and the next animation frame.
We summed private memory across each app’s processes about half a second after the first diff.

| Median on Windows | 1.0 RC1 | 0.34.3 | GitHub Desktop 3.7.1 |
| --- | ---: | ---: | ---: |
| Launch to first diff, 20,000 commits | **150.1 ms** | 651.7 ms | 1,539.3 ms |
| Open History and see the first commit | **14.7 ms** | 41.4 ms | 57.2 ms |
| Select a file and see its first diff rows | **14.0 ms** | 43.4 ms | 146.7 ms |
| Launch to first diff, 1 million commits | **293.2 ms** | 680.4 ms | 2,363.4 ms |
| Open a 30,000-line rewrite | **114.5 ms** | 155.7 ms | 601.1 ms |
| Refresh an unchanged checkout | **33.6 ms** | 35.3 ms | — |
| Private memory, 20,000 commits | **53.7 MiB** | 134.1 MiB | 382.9 MiB |
| Private memory, 1 million commits | **67.8 MiB** | 164.9 MiB | 382.2 MiB |

The launch tests open a small README edit. The 30,000-line rewrite is a separate History action.
The dash marks an F5 refresh for which we had no equivalent GitHub Desktop measurement.

**Where results varied.** RC1 refreshed 5% faster than 0.34.3 in this run, below our 25% goal.
On [another machine](docs/perf/GPUI.md#six-series-release-comparison), RC1 still started faster but
took longer than 0.34.3 to refresh and open the large rewrite. The table covers the original RC1,
before the maintenance builds.

[Full results and method](docs/perf/GPUI.md) · [840 measurements](docs/perf/desktop-rc1.csv) ·
[Benchmark run](https://github.com/vladimirmoushkov/simple-git-desktop/actions/runs/49129710140) ·
[Reproduce the comparison](tools/desktop-comparison/README.md)

<details>
<summary><strong>How the app stays responsive</strong></summary>

- Rust and GPUI draw only visible diff rows. Long lines use a character index and render in chunks.
- Workers read Git data, prepare patches and apply changes. Selecting another file retires previous reads.
- History and comparisons reuse bounded caches. Syntax colors can appear after the first lines are visible.
- Returning to an unchanged checkout can skip Git processes. F5 asks for a fresh read. Submodule details load separately.
- Status, History, branches and the other lists are read in-process (libgit2 and the app's own code); the app starts no Git program for them. There is no **Speed up Git** switch any more: the app does not use Git's file monitor or untracked-file cache, and what you set up for other Git tools is left alone ([details](docs/INSTALL.md#faster-on-large-repositories)).

</details>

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
| Copy a path | Open **More** above the diff. **Copy path** gives the local path. **Copy relative path** gives a shareable path such as `src/app/Main.cs`. |
| Finish the commit | Write a message, expand the editor for a Markdown preview, choose an identity and check the branch on **Commit**. You can undo the latest eligible local commit. |

If a line has changed since you viewed it, refresh and select it again. Turn off **Ignore whitespace changes** to
stage by line. Binary files, symlinks, conflicts, filtered files such as Git LFS objects, and submodule pointers use
whole-file actions. Git writes the index, preserving the file's line endings and encoding.

### Read and search a diff

Choose **Unified**, **Split** or **Stacked**. Both panes scroll together vertically and horizontally. Word highlights
show edits within a line. The overview ruler and previous/next buttons help you move across a large file. Show the
whole file, ignore whitespace, inspect renames, file modes and missing final newlines, or export the patch.

**Find in comparison** searches both sides. Use the magnifier or Ctrl+F with the diff focused. Search is literal and ignores case. Shared context counts once. **Show the whole file**
includes collapsed lines in the search. A plus after the count means Find has reached 20,000 matches. Narrow the
query to see the rest. Drag to copy code, double-click a line, or use **Select all** on the side you want.

Syntax colors cover about 100 languages and common filenames, including Dockerfile, Makefile, SQL, Kotlin, Lua,
Scala, Haskell, Elixir, Zig, Nix, HCL, Git ignore files, attributes and rebase instructions. Perl, SCSS, Less,
Fish, Vim, CSV and LaTeX use lightweight lexical highlighting.

### History, conflicts and submodules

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

### Sync and accounts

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
| Find next or previous match | F3, Shift+F3 or Enter, Shift+Enter in Find |
| Next or previous change | F7, Shift+F7 |
| Pick a changed line, move between lines or switch sides | Space, ↑/↓, ←/→ |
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

| Workflow | Simple Git Desktop 1.0 RC1 | GitHub Desktop |
| --- | --- | --- |
| Prepare a commit | Click a line number to update Git’s index immediately. Check the same change with `git diff --cached`. | Choose the lines to include in a commit in Changes. |
| Review a diff | Unified, split or stacked, with staged lines marked in the gutter. | [Unified or split](https://docs.github.com/en/desktop/making-changes-in-a-branch/committing-and-reviewing-changes-to-your-project-in-github-desktop#choosing-how-to-display-diffs), with included lines highlighted. |
| Work across branches | Move and lock worktrees, inspect stashes and cherry-pick from another branch. | Create, switch, rename and delete worktrees. [Preview and create GitHub pull requests](https://docs.github.com/en/desktop/working-with-your-remote-repository-on-github-or-github-enterprise/creating-an-issue-or-pull-request-from-github-desktop). |
| Official desktop packages | Windows, macOS and Linux | [Windows and macOS](https://docs.github.com/en/desktop/overview/supported-operating-systems-for-github-desktop) |

</details>

## How to install

**RC1+BUILD004** extends the Windows drag and double-click area to both rows of the dark header,
including the checkout path. Buttons keep their own actions. [See all fixes](CHANGELOG.md).

1. Nothing else to install: the app reads and writes repositories itself, so it needs no Git installation, and the Rust packages require no .NET runtime. One exception: repository hooks on Windows need Git for Windows, because they are shell scripts that run with its `sh`.
2. Choose a package below for **[1.0 RC1+BUILD004](https://github.com/vladimirmoushkov/simple-git-desktop/releases/tag/v1.0.0-rc.1.build.4)**. Prefer a stable release? Get [0.34.3](https://github.com/vladimirmoushkov/simple-git-desktop/releases/latest) or the [Microsoft Store edition](https://apps.microsoft.com/detail/9P031ZHR6D4R).
3. [Verify the checksum](docs/INSTALL.md#verify-a-download), close the old app and install or extract the package. Settings, repositories, identities and drafts carry over from 0.34.3.

| Platform | Installer | Portable |
| --- | --- | --- |
| Windows 10 or 11, x64 | [Per-user MSI](https://github.com/vladimirmoushkov/simple-git-desktop/releases/download/v1.0.0-rc.1.build.4/SimpleGitDesktop-1.0.0-rc.1.build.4-win-x64.msi) | [ZIP](https://github.com/vladimirmoushkov/simple-git-desktop/releases/download/v1.0.0-rc.1.build.4/SimpleGitDesktop-1.0.0-rc.1.build.4-win-x64.zip) |
| macOS 14 or newer, Apple silicon | [DMG](https://github.com/vladimirmoushkov/simple-git-desktop/releases/download/v1.0.0-rc.1.build.4/SimpleGitDesktop-1.0.0-rc.1.build.4-osx-arm64.dmg) | [ZIP](https://github.com/vladimirmoushkov/simple-git-desktop/releases/download/v1.0.0-rc.1.build.4/SimpleGitDesktop-1.0.0-rc.1.build.4-osx-arm64.zip) |
| Debian 12+ or Ubuntu 24.04+, x64 | [DEB](https://github.com/vladimirmoushkov/simple-git-desktop/releases/download/v1.0.0-rc.1.build.4/simple-git-desktop_1.0.0.rc.1.build.4_amd64.deb) | [tar.gz](https://github.com/vladimirmoushkov/simple-git-desktop/releases/download/v1.0.0-rc.1.build.4/SimpleGitDesktop-1.0.0-rc.1.build.4-linux-x64.tar.gz) |
| Fedora, x64 | [RPM](https://github.com/vladimirmoushkov/simple-git-desktop/releases/download/v1.0.0-rc.1.build.4/simple-git-desktop-1.0.0.rc.1.build.4-1.x86_64.rpm) | [tar.gz](https://github.com/vladimirmoushkov/simple-git-desktop/releases/download/v1.0.0-rc.1.build.4/SimpleGitDesktop-1.0.0-rc.1.build.4-linux-x64.tar.gz) |
| Arch Linux, x64 | [pkg.tar.zst](https://github.com/vladimirmoushkov/simple-git-desktop/releases/download/v1.0.0-rc.1.build.4/simple-git-desktop-1.0.0rc.1.build.4-1-x86_64.pkg.tar.zst) | [tar.gz](https://github.com/vladimirmoushkov/simple-git-desktop/releases/download/v1.0.0-rc.1.build.4/SimpleGitDesktop-1.0.0-rc.1.build.4-linux-x64.tar.gz) |

These pre-release downloads lack trusted publisher signatures. See the [installation guide](docs/INSTALL.md)
for Windows SmartScreen and macOS Gatekeeper instructions. [SHA256SUMS](https://github.com/vladimirmoushkov/simple-git-desktop/releases/download/v1.0.0-rc.1.build.4/SHA256SUMS) ·
[What changed in BUILD004](CHANGELOG.md) · [Original RC1](https://github.com/vladimirmoushkov/simple-git-desktop/releases/tag/v1.0.0-rc.1)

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

Use the [pinned Rust toolchain](rust-toolchain.toml), Git and the [native build prerequisites](docs/RUST.md#commands).
The default branch contains the Rust edition. The release tag is `v1.0.0-rc.1.build.4`.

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
