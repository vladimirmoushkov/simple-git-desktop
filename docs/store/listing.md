# Microsoft Store listing

The text for the Partner Center listing of product **9P031ZHR6D4R** (Simple Git Desktop, MSIX), in English (United
States). Copy each block into the field of the same name. How the package is built and submitted:
[docs/PACKAGING.md](../PACKAGING.md#microsoft-store-msix).

## Product name

Simple Git Desktop

## Short description

A desktop Git client built around worktrees: one window, the change in front of you, and the next sync step on a single
button. Git does not have to be installed.

## Description

Simple Git Desktop is a desktop Git client for engineers: one window with the change in front of you, worktrees side by
side, stashes, line-by-line staging, history search, cherry-pick, squash, submodules and a sign-in per remote.

Git worktrees let one repository keep several branches checked out side by side: a feature in one folder, a hotfix in
another, a review in a third. The title bar holds three selectors, repository, worktree and branch. Everything below
them is about the change: what is modified, what is staged, and what the diff says.

The app reads and writes repositories with its own built-in engine, so you do not need to install Git. It follows your
Git configuration. It runs your repository's hooks; on Windows these are shell scripts and need Git for Windows.
Signed commits need your signing program (gpg or ssh-keygen). Where the engine cannot do something the way Git does it,
the app says so and leaves it undone.

The app collects no data and has no account or server of its own. It is open source under the GNU General Public
License, version 3 or later.

## What's new in this version

- No Git installation is needed: the app has its own engine.
- Stage or unstage single lines: click a changed line number, or pick several.
- Find in the comparison (Ctrl+F), select and copy text from it, and copy a file's path relative to the repository.
- Find in files (Ctrl+Shift+G): search the contents of all your files.
- Blame: who last changed each line. History of this file: the commits that changed it.
- Compare branches: what one branch has that another lacks.
- Delete file and Discard changes: the app asks first, and Undo brings the files back where a copy can be kept.
- Syntax colors for about 100 languages.
- Git LFS without the git-lfs program: large files are downloaded and uploaded by the app.
- A merge that stopped can be finished or aborted in the app; before aborting, it lists what would be lost.
- The app asks in its own windows for a password or token, an SSH passphrase, or whether to trust a server.
- Tab reaches what the mouse reaches.
- Rewritten in Rust. Your settings, repositories, identities and commit drafts carry over.
- Gone: the Git path setting, "Speed up Git" and the Plink choice for SSH.

Speed against 0.34.3 (medians on a Windows machine with four processors): with 5,000 files the app is ready in about 15 % of
the time, with 100,000 files in about a third. A refresh, a file's diff in Changes and a large diff take less than half.

## Product features

1. Repository, worktree and branch selectors in the title bar: switch checkouts in one click.
2. Add, move, lock, unlock and delete worktrees; a worktree with changes is never deleted without a question.
3. Stage and unstage files, hunks and single lines; commit to the branch named on the button; discard changes, with Undo.
4. Unified, side-by-side and stacked diffs with syntax colors, word-level marks and Find.
5. Stashes: stash and switch branches, see a stash's files and diffs, apply or delete it.
6. History with search by commit ID or message, a file filter, merge comparison, cherry-pick and squash.
7. Find in files, Blame, the history of one file, and a comparison of two branches.
8. One sync button for the next step (fetch, pull or push), with the commits it will move.
9. Sign-in per remote: a password or token, an SSH key or agent, or the Windows account.
10. Light and dark themes, keyboard access, and screen reader names on controls.
11. Built-in Git engine; no account, no telemetry.

## Additional system requirements

- Minimum: Windows 10 version 1809 or later, x64.
- Optional: Git for Windows, for repositories with hooks.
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

> Simple Git Desktop is a Win32 desktop application written in Rust, not a UWP app. It is packaged as MSIX for the
> Store with the desktop bridge, and runFullTrust is the capability every packaged desktop app needs in order to run.
> It is the only capability the package declares.
>
> How the app uses it:
> - It is a Git client: it reads and changes repositories in folders the user chooses, wherever they are on their
>   drives.
> - It starts other programs only where the user's repository or settings ask for it: the repository's hooks, the
>   user's signing program and SSH program, and, at the user's request, File Explorer, an editor or a terminal.
>
> The app runs as the signed-in user without elevation. It installs no services, drivers or startup tasks and does
> not change system settings. It collects no data and has no account or server; the Store edition does not check for
> updates, and it connects to the servers of the repositories the user works with. The source code is public under
> the GNU General Public License, version 3 or later: https://github.com/vladimirmoushkov/simple-git-desktop

## Notes for certification

Paste into the submission's "Notes for certification":

> Simple Git Desktop is a Git client with its own engine; nothing else has to be installed. To try the app: choose
> Clone, enter https://github.com/vladimirmoushkov/simple-git-desktop.git and a folder, then open the cloned
> repository, edit a file and see it under Changes. No account or sign-in is needed.
