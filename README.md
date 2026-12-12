<p align="center">
  <img src="docs/images/icon.png" width="88" height="88" alt="">
</p>

<h1 align="center">Simple Git Desktop</h1>

<p align="center">
  <a href="https://github.com/vladimirmoushkov/simple-git-desktop/actions/workflows/ci.yml"><img src="https://github.com/vladimirmoushkov/simple-git-desktop/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
</p>

<p align="center">
  A desktop Git client inspired by the simplicity of GitHub Desktop, extended for engineers, and built native — no Electron, no bundled browser.<br>
  Windows · macOS · Linux
</p>

<p align="center">
  <a href="https://github.com/vladimirmoushkov/simple-git-desktop/releases/latest"><b>Download</b></a> ·
  <a href="docs/INSTALL.md">Install guide</a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="docs/ARCHITECTURE.md">Architecture</a>
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/changes-dark.png">
  <img src="docs/images/changes-light.png" alt="The Changes view: unstaged and staged files on the left, a side-by-side diff on the right, and the repository, worktree and branch selectors in the title bar.">
</picture>

## Why

**Simple, for engineers, and native.** Simple Git Desktop takes its cue from [GitHub Desktop](https://github.com/desktop/desktop): one window, the change in front of you, and the next sync step on a single button. On top of that it gives engineers what they reach for every day: worktrees side by side, stashes, a diff that stays readable and fast on very large files, history search, squash, and per-repository sign-in. And it is a native app built with .NET and Avalonia rather than an Electron app: there is no bundled browser, each download is about 50–70 MB with the runtime included, and the diff is drawn directly with Skia.

[Git worktrees](https://git-scm.com/docs/git-worktree) let one repository keep several branches checked out side by side: a feature in one folder, a hotfix in another, a review in a third. Simple Git Desktop is built around that. The title bar holds three selectors — **repository → worktree → branch** — so moving between checkouts is one click, and everything below them is about the change in front of you: what is modified, what is staged, and what the diff says.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/worktrees-dark.png">
    <img src="docs/images/worktrees-light.png" width="570" alt="The worktree selector: the main checkout, a feature worktree with its lock, move and delete actions, and a locked hotfix worktree.">
  </picture>
</p>

It stays responsive on large repositories. Every Git read runs off the UI thread, the latest request always wins, and the diff is drawn rather than built from controls, so a 60,000-line comparison scrolls as smoothly as a short one.

## Features

- **Worktrees first.** Add, move, lock, unlock and delete worktrees from the worktree selector. Missing and locked worktrees are marked, and a dirty worktree is never deleted by accident.
- **Changes.** Unstaged and staged lists with compact rows; stage and unstage from the row, the context menu or the keyboard. **Commit to feature/x** names the branch the commit lands on; pick a saved identity, and undo the newest commit if you need to.
- **Stashes.** Switching branches with uncommitted changes offers **Stash and switch**. The stashes row under the file list shows how many stashes there are and how many come from the current branch. Open one to see its files and diffs, then **Apply** it, or **Apply and delete** it, or **Delete** it.
- **A diff that reads well.** Unified, side-by-side and stacked layouts; syntax colors; word-level marks inside changed lines; a whitespace toggle; linked scrolling on both axes. Renames, binary files, mode changes, CRLF and very long lines are all handled.
- **History.** Commits with the unpushed ones marked. Search by commit ID or message, filter the changed files, compare a merge with any of its parents, and squash consecutive commits.
- **Cherry-pick.** Show another branch's history, see which commits your branch lacks, and cherry-pick them oldest first. Each copy records where it came from (`-x`) unless you deliberately turn that off. A stopped cherry-pick shows **Continue**, **Skip this commit** and **Abort…**, with one-click conflict tools.
- **Submodules as sub-repositories.** A moved submodule shows the commits between the recorded and the checked-out commit instead of a raw diff. The Submodules list updates, initializes, adds and removes them, and **Open** takes you into one with a way back.
- **Sync.** One button shows the next useful action — Fetch, Pull or Push — with the commit counts. Rest the pointer on it to see the commits it will push or pull, with author, ID and age. Progress and **Cancel** sit in the status row; a write that has started always finishes cleanly.
- **Branches and remotes.** Create, switch, merge and delete branches; manage remotes and per-repository sign-in (Git defaults, Git Credential Manager, an OpenSSH key or agent, or Plink with Pageant). Passwords, passphrases and tokens stay with Git's helpers; the app never stores them. Every dialog opens at once and loads what it needs behind it.
- **Fast on large repositories.** Returning to the window starts no Git process when nothing changed, and submodules are read in the background. **Speed up Git** turns on Git's own file monitor and untracked-files cache for a repository.
- **Light and dark**, keyboard access throughout, tooltips and accessible names on every icon, and high-DPI rendering.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/sync-card-dark.png">
    <img src="docs/images/sync-card-light.png" width="480" alt="The commits card under the sync button: three commits to pull with their authors, two commits to push, and the next step.">
  </picture>
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/history-dark.png">
  <img src="docs/images/history-light.png" alt="The History view: commits with unpushed ones marked, the files of the selected commit, and its diff.">
</picture>

## Download

On Windows, the easiest way is the [Microsoft Store](https://apps.microsoft.com/detail/9P031ZHR6D4R): Microsoft signs
that package, it installs without a SmartScreen prompt, and the Store keeps it up to date.

Or get the latest version from the [Releases page](https://github.com/vladimirmoushkov/simple-git-desktop/releases/latest). Every package includes the .NET runtime; you only need [Git](https://git-scm.com/downloads) 2.36 or later.

| System | Installer | Portable |
| --- | --- | --- |
| Windows 10 or 11, x64 | `SimpleGitDesktop-<version>-win-x64.msi` — per-user, no administrator rights | `SimpleGitDesktop-<version>-win-x64.zip` |
| macOS 14 or later, Apple silicon | `SimpleGitDesktop-<version>-osx-arm64.dmg` — drag to Applications | `SimpleGitDesktop-<version>-osx-arm64.zip` |
| Debian 12+, Ubuntu 24.04+ | `simple-git-desktop_<version>_amd64.deb` | `SimpleGitDesktop-<version>-linux-x64.tar.gz` |
| Fedora, RHEL 9 family, openSUSE | `simple-git-desktop-<version>-1.x86_64.rpm` | ″ |
| Arch Linux | `simple-git-desktop-<version>-1-x86_64.pkg.tar.zst` | ″ |

The packages on the Releases page are not code-signed or notarized, so Windows SmartScreen and macOS Gatekeeper ask before the first start. The [install guide](docs/INSTALL.md) has the exact steps for each system, how to verify the `SHA256SUMS`, and how to uninstall.

## Performance

Measured on the packaged build against R32, the last Windows-only (WPF) release, in 20 interleaved rounds on the same machine under the same background load. The interactions ran on a private reference repository with 1,160 files; the scroll test ran on generated scale fixtures (up to 100,000 files and 1,000,000 commits), which `tools/` can recreate. Median / p95 in milliseconds.

| Interaction | Target (p95) | R32 | Simple Git Desktop |
| --- | ---: | ---: | ---: |
| Switch to History, first response | 50 | 30.4 / 40.1 | **11.1 / 17.0** |
| First History row | 300 | 163 / 286 | **33.0 / 102** |
| Small History diff | 500 | 375 / 591 | **131 / 301** |
| Refresh with a diff open, nothing changed | 350 | 510 / 908 | **36.6 / 125** |
| Return to an unchanged History view | 100 | 19.6 / 24.4 | **6.0 / 8.5** |
| Usable window from launch | 2,000 | 800 / 1,305 | **651 / 1,025** |
| Scroll step in a 60,005-line diff | 50 | 16.7 / 31.9 | **1.3 / 2.1** |

The price is memory: about 276 MB once usable, against R32's 126 MB. The full method, every scenario and the remaining misses are in [docs/perf/FINAL.md](docs/perf/FINAL.md).

On large repositories the app turns on Git's own file monitor and untracked-files cache for each repository you add (you can untick it): see [Faster on large repositories](docs/INSTALL.md#faster-on-large-repositories).

## Build from source

You need the [.NET 10 SDK](https://dotnet.microsoft.com/download) and Git.

```sh
git clone https://github.com/vladimirmoushkov/simple-git-desktop.git
cd simple-git-desktop
dotnet run --project src/SimpleGit.Desktop -c Release
```

Run the tests:

```sh
dotnet test tests/SimpleGit.Core.Tests -c Release
dotnet test tests/SimpleGit.Workspace.Tests -c Release
```

Build the release packages and installers (PowerShell 7.4+; Docker for the macOS and Linux steps):

```powershell
pwsh packaging/build.ps1
```

They are written to `artifacts/packages/<version>/` with a `SHA256SUMS` file. [Packaging](docs/PACKAGING.md) explains the publish configuration, the package layouts and the tests.

## How it is built

| Project | Role |
| --- | --- |
| [`SimpleGit.Core`](src/SimpleGit.Core) | Git reads and writes: in-process reads through libgit2 where they match Git exactly, the Git command line everywhere else |
| [`SimpleGit.Workspace`](src/SimpleGit.Workspace) | Workflows, view state, cancellation, bounded caches, the comparison model and settings — no UI framework |
| [`SimpleGit.Desktop`](src/SimpleGit.Desktop) | The Avalonia 12 app: views, the drawn comparison control, the theme, and small OS adapters in `Platform/` |
| [`SimpleGit.R32`](src/SimpleGit.R32) | The WPF client that R32 was built from, kept as the Windows reference (Windows only) |

Read the [architecture decision](docs/ARCHITECTURE.md) for why Avalonia and the rules the code follows, and [Design](docs/DESIGN.md) for the surfaces, colors and spacing.

## Documentation

- [Install guide](docs/INSTALL.md) — per-system install, first start, verification, uninstall
- [Architecture](docs/ARCHITECTURE.md) · [Design](docs/DESIGN.md) · [Authentication design](docs/AUTH-DESIGN.md)
- [Performance](docs/perf/FINAL.md), with the [R32 baseline](docs/perf/BASELINE-R32.md)
- [Packaging](docs/PACKAGING.md) and the installer notes for [Windows](packaging/windows/INSTALLER.md), [macOS](packaging/macos/INSTALLER.md) and [Linux](packaging/linux/INSTALLER.md)
- [Parity with R32](docs/PARITY.md) — every R32 behavior and where it lives now
- QA reports for the packaged builds: [Windows](docs/qa/QA-0.33.0-windows.md), [Linux and macOS](docs/qa/QA-0.33.0-linux.md)
- [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Privacy](docs/PRIVACY.md) — the app collects nothing; apart from Git, it only checks GitHub for a new version, which you can turn off

## Status

Simple Git Desktop was called Git Worktree Client before 0.33.0.

Version 0.33.0 is the first cross-platform release. Windows and Linux were tested on the packaged builds; **the macOS package was built and verified on Linux but has not been run on a Mac yet**. Real HTTPS, SSH and security-key sign-in were exercised only with simulated helpers. Known issues are listed in the [release notes](CHANGELOG.md). Reports from macOS users are especially welcome.

## License

Simple Git Desktop is licensed under the [GNU General Public License, version 3 or later](LICENSE) (GPL-3.0-or-later). Versions 0.34.3 and earlier were released under the Apache License 2.0. It includes third-party components under their own licenses; see [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

Simple Git Desktop is an independent project and is not affiliated with GitHub.
