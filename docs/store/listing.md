# Microsoft Store listing

The text for the Partner Center listing of product **9P031ZHR6D4R** (Simple Git Desktop, MSIX), in English (United
States). Copy each block into the field of the same name. How the package is built and submitted:
[docs/PACKAGING.md](../PACKAGING.md#microsoft-store-msix).

## Product name

Simple Git Desktop

## Short description

A native desktop Git client built around worktrees: one window, the change in front of you, and the next sync step on
a single button. Requires Git for Windows.

## Description

Simple Git Desktop is a desktop Git client for engineers. It keeps GitHub Desktop's simplicity, one window with the
change in front of you, and adds what engineers reach for every day: worktrees side by side, stashes, a diff that
stays readable and fast on very large files, history search, squash, and per-repository sign-in.

Git worktrees let one repository keep several branches checked out side by side: a feature in one folder, a hotfix in
another, a review in a third. Simple Git Desktop is built around them. The title bar holds three selectors,
repository, worktree and branch, so moving between checkouts is one click. Everything below them is about the
change: what is modified, what is staged, and what the diff says.

It stays responsive on large repositories. Every Git read runs in the background, the latest request always wins,
and the diff is drawn directly rather than built from controls, so a 60,000-line comparison scrolls as smoothly as a
short one. It is a native .NET app, not a bundled browser.

Simple Git Desktop works with the Git you install. It requires Git for Windows 2.36 or later, free from
https://git-scm.com/downloads/win. Without it, the app says so on its first screen and links to the download.

The app collects no data and has no account or server: it reaches the network only through the Git commands you run.
It is open source under the GNU General Public License, version 3 or later.

## What's new in this version (0.34.3)

- A new app icon: four commits on a main line and a branch that splits off and merges back. It also sits in the window's top-left corner and opens the project's page on GitHub.
- Open the checkout's folder or a terminal from right under the repository button.
- Rows in the repository, worktree and branch lists keep their height when their actions appear.

From 0.34.1, the first Store version:

- Now in the Microsoft Store, which installs and updates it.
- Cherry-pick commits from another branch's history; each copy records where it came from.
- Submodules as sub-repositories: see what moved and what changed inside, open a submodule, and add, update or remove submodules.
- Much faster refresh on large repositories with submodules, and an optional "Speed up Git" that turns on Git's own file monitor and untracked-files cache.
- Copy diagnostics in Settings, for bug reports without names, emails or repository paths.
- Without Git, the first screen says Git is required and links to the download.

## Product features

1. Repository, worktree and branch selectors in the title bar: switch checkouts in one click.
2. Add, move, lock, unlock and delete worktrees; a worktree with changes is never deleted by accident.
3. Stage and unstage from the row, the context menu or the keyboard; commit to the branch named on the button.
4. Unified, side-by-side and stacked diffs with syntax colors and word-level marks, fast on very large files.
5. Stashes: stash and switch branches, see a stash's files and diffs, apply or delete it.
6. History with search by commit ID or message, a file filter, merge comparison and squash.
7. One sync button for the next step (fetch, pull or push), with the commits it will move.
8. Per-repository sign-in through Git Credential Manager, OpenSSH or Pageant; the app stores no secrets.
9. Light and dark themes, full keyboard access, and screen reader names on every control.
10. Runs your own Git for Windows; no account, no telemetry.

## Additional system requirements

- Minimum: Git for Windows 2.36 or later (https://git-scm.com/downloads/win); Windows 10 version 1809 or later, x64.
- Recommended: keyboard and mouse.

## Search terms (keywords)

Seven terms (Partner Center allows up to seven):

1. git
2. git client
3. git worktree
4. version control
5. diff
6. source control
7. github

## Copyright and trademark info

Copyright 2026 Vladimir Moushkov. Licensed under the GNU General Public License, version 3 or later. Git and the Git logo are trademarks of
Software Freedom Conservancy; Simple Git Desktop is not affiliated with the Git project.

## URLs

| Field | Value |
| --- | --- |
| Website | https://github.com/vladimirmoushkov/simple-git-desktop |
| Support contact info | https://github.com/vladimirmoushkov/simple-git-desktop/issues |
| Privacy policy | https://github.com/vladimirmoushkov/simple-git-desktop/blob/main/docs/PRIVACY.md |

## Screenshots

Desktop screenshots, 1905 x 1215 PNG (the 1270 x 810 window at 150 %), rendered headless with `--shots` from the demo
repository that `tools/demo/new-demo-repository.sh` creates. Upload in this order; the caption is the Partner Center
caption.

| File | Caption |
| --- | --- |
| [01-changes-light.png](screenshots/01-changes-light.png) | Changes: unstaged and staged files, a side-by-side diff, and the repository, worktree and branch selectors. |
| [02-changes-dark.png](screenshots/02-changes-dark.png) | The same view in the dark theme. |
| [03-history-light.png](screenshots/03-history-light.png) | History: unpushed commits marked, the files of the selected commit, and its diff. |
| [04-history-dark.png](screenshots/04-history-dark.png) | History in the dark theme. |
| [05-worktrees-light.png](screenshots/05-worktrees-light.png) | The worktree selector: the main checkout, a feature worktree with its actions, and a locked hotfix worktree. |
| [06-worktrees-dark.png](screenshots/06-worktrees-dark.png) | The worktree selector in the dark theme. |

## Submission options

- Publishing hold: publish as soon as the submission passes certification.
- "What's new in this version" stays blank for the first submission (0.34.1, submitted 2026-12-09); use the list
  above from the next one.
- Restricted capability **runFullTrust** (the package's only capability; every packaged desktop app declares it).
  The answer to "Why do you need the runFullTrust capability, and how will it be used in your product?":

> Simple Git Desktop is a Win32 desktop application (.NET 10 with the Avalonia UI framework), not a UWP app. It is
> packaged as MSIX for the Store with the desktop bridge, and runFullTrust is the capability every packaged desktop
> app needs in order to run. It is the only capability the package declares.
>
> How the app uses it:
> - It is a Git client: to read and change repositories it starts the user's own installed Git for Windows (git.exe)
>   as child processes. Git in turn runs the user's credential helpers (Git Credential Manager, OpenSSH, Pageant)
>   when the user fetches, pulls or pushes.
> - It opens repositories wherever the user keeps them on their drives (folders the user chooses), and Git reads and
>   writes the working files and the .git folders there.
> - At the user's request it opens a repository folder in File Explorer, a file in the user's chosen editor, or a
>   terminal in the repository folder.
>
> The app runs as the signed-in user without elevation. It installs no services, drivers or startup tasks and does
> not change system settings. It collects no data and has no account or server; the Store edition makes no network
> requests of its own, and all network traffic is Git talking to the remotes the user configured. The source code is
> public under the GNU General Public License, version 3 or later: https://github.com/vladimirmoushkov/simple-git-desktop

## Notes for certification

Paste into the submission's "Notes for certification":

> Simple Git Desktop is a Git client and runs the user's installed Git. Please install Git for Windows
> (https://git-scm.com/downloads/win, default options) before testing. Without Git the first screen shows "Git is
> required" with a link to the download and a Check again button. To try the app: choose Clone, enter
> https://github.com/vladimirmoushkov/simple-git-desktop.git and a folder, then open the cloned repository, edit a
> file and see it under Changes. No account or sign-in is needed. The app uses the network only through Git.
