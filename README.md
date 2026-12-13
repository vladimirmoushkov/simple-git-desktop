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
  <a href="#performance">Performance</a> ·
  <a href="CHANGELOG.md">Changelog</a>
</p>

Keep a feature open in one folder, fix a bug in another, and review a third branch without disturbing either checkout.
The title bar puts **Repository → Worktree → Branch** above the files and commit history for the selected checkout.

## What changes in 1.0

- **Stage one line with one click.** Click a changed line number to stage it. Click its number in Staged to unstage it. Each side of a replacement works independently.
- **See what will go into the commit.** A plain ✓ beside a number marks an already staged line. Square checkboxes let you collect lines for your next action. A partially staged file can appear in both lists.
- **Find text across a diff.** Search both sides, jump between matches, copy selected code or copy the path from the repository root.
- **Start faster and use less memory.** Rust and GPUI replace the .NET desktop application. The app draws the visible part of a diff and reads Git data in the background. [See the measurements](#performance).
- **Keep your setup.** The app reads your 0.34.3 settings, repositories, identities and drafts. It uses your installed Git. You need no additional runtime to run the packaged app.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/changes-dark.png">
  <img src="docs/images/changes-light.png" alt="The Changes view with staged and unstaged files, a side-by-side comparison and the branch named on the Commit button.">
</picture>

## Performance

During the RC1 review, moving patch preparation off the UI thread cut the median time to dispatch a
4,096-line hunk from **198.5 µs to 59 µs**. Writing and refreshing it still took about a quarter of a second.
The [performance report](docs/perf/GPUI.md) covers the Git test, long Unicode lines and how to reproduce the measurements.

The first Windows measurements compared a **Rust prototype** with the packaged 0.34.3 release on the same PC.
The table shows medians from 20 interleaved rounds per build on generated repositories. The machine was
under load. The installed RC1 comparison is pending.

| Action | 0.34.3 | Rust prototype |
| --- | ---: | ---: |
| Window ready to use | 1,493 ms | 429 ms |
| First diff after launch | 1,490 ms | 447 ms |
| First History row | 61.6 ms | 15.0 ms |
| First response after selecting a changed file | 53.6 ms | 18.8 ms |
| Refresh an unchanged checkout | 104 ms | 76 ms |
| Private memory when the window is ready | 173.0 MB | 90.7 MB |

Startup and memory use the medium cold-launch fixture. File selection and refresh include repeated actions within
each round. [Benchmark method and fixtures](tools/README.md) · [Rust implementation notes](docs/RUST.md)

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
platform, and Git. The release branch is `gpui/main`. For the release snapshot, check out `v1.0.0-rc.1`.

```sh
git clone --branch gpui/main https://github.com/vladimirmoushkov/simple-git-desktop.git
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
Versions through 0.34.3 were released under Apache 2.0. See the [third-party notices](THIRD-PARTY-NOTICES.md).

Simple Git Desktop is an independent project with no affiliation to GitHub.
