# Changelog

## Unreleased

Compared with 1.0.0-rc.1. Every single change, with its reason, is in [docs/CHANGELOG-1.0.0-rc.2-full.md](docs/CHANGELOG-1.0.0-rc.2-full.md).

### Speed

Measured on a Windows machine that GitHub hosts (four processors, 16 GB), RC1 with Git 2.56.1 and this version by turns. The figures are medians.

- Start until you can work: with 5,000 files it takes about 70 % of RC1's time. With 100,000 files it takes about as long as RC1, and the first diff is there in about 75 % of the time.
- A refresh takes about 35 % of RC1's time, a diff of 60,000 lines about 75 %, and opening a commit that changes 5,000 files less than half. History opens a little sooner. A file's diff takes as long as in RC1.
- A very large text file's comparison is there sooner. With every line changed, a file of 7 MiB is read in about half the time that `git diff` takes, which RC1 ran, and one of 64 MiB in about two thirds.
- In a repository with submodules, the first list of changes after a start is there sooner: which commit is checked out in a submodule is read from the submodule's own files.
- Switching between History and Changes takes up to a millisecond longer than in RC1.
- A clone's files are written by the app itself now: a clone of 6,000 or 20,000 files from a server on the same machine takes about two thirds of the time of `git clone`, which RC1 ran.

### The app's own Git engine

- RC1 ran the Git installed on your computer (2.36 or later). This version doesn't need it: it has an engine of its own. The "Git executable" field in Settings and the "Git is required" panel are gone.
- On Linux the packages no longer ask for Git. They ask for OpenSSL 3 instead, which the app needs. On Arch Linux and Fedora 45 the usual OpenSSL is version 4: there the `.tar.gz` needs the package `openssl-3` (Arch) or `openssl3-libs` (Fedora).
- Some things that RC1 did with your Git, this version can't do. They are listed at the end.
- Your hooks run as before, also those that your Git settings name. On Windows they need the `sh` of Git for Windows; without it, an action that has a hook is refused before anything is written. In a clone, a hook whose program is a file of the repository you are cloning isn't run, and the app says so.
- With `commit.gpgSign`, commits, merges, squashes and cherry-picks are signed with your own `gpg`, `gpgsm` or `ssh-keygen`. Nothing is committed without the signature. On Windows, an SSH key that has a passphrase signs only when it is in an agent.
- "Speed up Git" is gone. In its place Repository settings has "Refresh from file changes". Git's own file monitor and untracked-files cache stay as they are in your repositories; where they are on, a line says so and "Turn off" removes them.
- "Copy commit details" in a commit's menu takes the place of "Show commit in terminal". "Copy diagnostics" shows the app's own Git engine with its version, in place of the version and path of an installed Git.

### Signing in

- The app asks in its own windows for what a server wants, also while it clones: a user name and password or token, the passphrase of a key, whether to trust an unknown server or certificate, or your Windows account. Then it goes on where it was. A changed SSH host key is explained and can't be accepted.
- Settings lists the servers you approved for your Windows account and the certificates you trusted, with Remove.
- A repository can have a sign-in of its own, for two accounts on one server: choose it while cloning, or later in Repository settings.
- When a server answers "not found" or "forbidden", a clone asks for another account instead of failing, and the message says whether a sign-in was sent.
- There are four ways to sign in: Automatic, HTTPS with an account name, SSH with a private key file, and SSH with an agent (OpenSSH or Pageant). The choice of an SSH client and the Plink path are gone. Your own SSH program is still used where your Git or SSH settings ask for it.
- "GitHub accounts" signs in with a user name and a personal access token. RC1 opened the browser through Git Credential Manager.
- Sign-ins that Git Credential Manager saved are still used. Other credential helpers are not run: the app asks you instead. An empty `credential.helper` switches saved sign-ins off here too.
- The Clone dialog says why a way to sign in doesn't fit the address, and what was found of an SSH agent, as Repository settings does.

### Large files (Git LFS)

- Large files need no git-lfs program any more. Switching, pulling, merging, cherry-picking, applying a stash, new worktrees and submodules download what is missing before they change anything; when a file can't be had, everything stays as it was. Stashing takes changed and new large files along.
- Staging puts a large file into the repository's own store, and a push uploads new ones first. No branch moves on the server until every file is there. A push that changes a file somebody else has locked is refused where `lfs.locksverify` is on.
- The status row shows how far a transfer is and has Cancel. While large files come for a switch, you can stage, commit, make a branch and fetch.
- "Download LFS files" in the sync menu brings the contents of files that have only their small pointer. A clone names such files and leaves the download to that button.
- `lfs.fetchinclude` and `lfs.fetchexclude` are followed, and the app says how many files they leave out.
- With an SSH remote, large files need no second sign-in where the server gives one over SSH.

### Merge and cherry-pick

- A merge that stopped can be aborted in the app. Before it does, it names every file that would lose something.
- A merge that stopped is finished with Commit, without a terminal: the message is in the box, also when your resolution leaves nothing to stage.
- A merge that was cut off (the app closed, or the computer went down) is shown in a band that offers to continue it, merge again, or forget it.
- Continue in a cherry-pick of several commits could leave one out without a word: the one that had been refused because a file was in the way. It is picked now.
- Skip in a cherry-pick threw away staged files and your resolution of a conflict without a question. Skip and Abort now name what would be lost and ask first.
- Commit, Continue, Skip and Abort act only on the merge or cherry-pick you see. Where a terminal ended or replaced it meanwhile, nothing is committed or thrown away, and the app says so.
- The message of a merge names the branch as you would type it ("Merge branch 'feature/x'"), not "refs/heads/feature/x".
- Cherry-picking several commits without committing no longer starts while something is staged, because Skip or Abort would throw it away.
- A cherry-pick shows its band also when the app can't read everything about it, so that you can abort it. One that stops halfway says how many commits were picked.
- When your branch and the one it follows have both moved on, the button in the title bar says "Merge". It tells how many commits each side has, asks, and joins the two with a merge commit. RC1 opened a terminal there. A Pull that finds this only after its fetch names the button.
- "Undo commit" and "Squash" say when the commits are already on the remote.
- In a shortened clone (`git clone --depth`), undoing the oldest commit left the branch without any commit, and squashing down to it made a branch that has nothing in common with the server's. Both are refused now, and so is a cherry-pick of that commit; the message names the command that gets the rest of the history.
- In a sparse checkout, "Undo commit" left the changes of files outside it out of your next commit without a word. It names them and asks first.
- Enter runs the cherry-pick dialog, and Ctrl+Enter (⌘Enter on a Mac) squashes from the message.

### Switching and stashes

- A switch that stopped halfway is shown in a band, also after the app was started again. One button finishes it, the other goes back; what you changed since stays.
- "Stash and switch" stashes nothing when the switch can't go anyway, and brings your changes back when the switch fails. Where they can't come back at once, the status row names the stash and has "Bring them back"; so it is after "Stash and cherry-pick".
- "Stash and switch" and "Bring changes" name the files that the switch couldn't write. Such a file looked like a change of yours.
- "Apply and delete" could lose a change: in a sparse checkout, the change of a file outside it was left out and deleted with the stash when something else was staged. It comes back as a file, and a notice names it.
- A switch to a branch that has a file where you have a submodule deleted the submodule's folder, with work that wasn't committed. It is refused now.
- A switch that would drop a staged new file which is no longer on the disk, because the other branch has a folder of its name, is refused.
- A stash with new files could delete a repository inside your checkout, with its commits, when its `.git` folder was damaged. A stash leaves a folder with a damaged `.git` as it is now, and says so.
- Applying a stash that brings a new file `f/x` to a branch that has a file `f` by now, or the other way round, stopped halfway. It is refused before anything is written, and both files are named.

### Changes, comparison and History

- "Find in files" (Ctrl+Shift+G, ⌘⇧G on a Mac, or the button beside Refresh) searches the contents of your files: plain text or a regular expression, whole words, with or without regard to case, in one folder, with or without new files. A search means the same on every system. In a bare repository it searches a commit.
- "Blame" shows who last changed each line of a file: the commit, the author and the age stand beside the code. From a line you can go to its commit, or look at the file as it was before that change. It is in the menu of a file, of a line that "Find in files" found, and in the comparison's More menu.
- "History of this file", in the same menus, lists the commits that changed one file, also under its earlier names, each with the file's comparison. "Show all commits" or Esc brings the whole history back.
- "Delete file…" and "Discard changes…" in the lists of changes, also with the Delete key (on a Mac also ⌘⌫). The app asks first and names the files, those that will be deleted before the others. It puts a copy into the stash list, and Undo in the status row brings the files back, with what was staged. Where it can't keep a copy (no commit yet, or more than 100 MB of new files) the question says that it can't be undone.
- "Compare branches" shows what one branch has that another lacks, in both directions, or every file that differs between them.
- Staging or unstaging single lines at the end of a file without a line feed could join two lines into one in what you commit. They stay apart now.
- "Not pushed", and how many commits a branch is ahead or behind, are right where commit dates are out of order.
- On Windows, a file that changed just as the app began to follow a repository is no longer missed by the next refresh.
- A right click on a file in the other list offers the right one of Stage and Unstage.
- The history of a bare repository names its branch instead of "Detached HEAD", and what works only on files in a checkout is off there and says why.
- Where a list is empty, it says why, and History no longer asks you to select a commit that isn't there.
- "Export patch…", "Add existing…" and "Initialize…" ask for the path where a Linux desktop has no file dialogs.
- A link is shown in the file manager as the link itself. On Windows, a link to a full path is not opened from the app.

### Worktrees and branches

- Removing a worktree whose folder was gone deleted the repositories of its submodules, with commits that were never pushed. It is refused, and the message says where they are.
- Removing a worktree could delete the only copy of a large file that the repository's store doesn't have. The file is put into the store first; where that can't be done, the worktree stays.
- A worktree shown as "Missing" can be found again: "Move…" asks where its folder is now.
- A worktree whose creation was cut off is listed as "Unfinished", with "Remove what is left…".
- Of two worktrees whose folders differ only in capitals, removing, moving or locking one could take the other. It takes the right one now.
- On Windows and macOS, branches whose names differ only in capitals (`topic`, `Topic`) are kept apart: a commit, a new branch or a push into a local folder no longer hides one behind the other, deleting one leaves the other, and a branch in use under other capitals can't be deleted. Where the repository names the checked-out branch in other capitals than the branch has, the list offers to put it right.
- On Windows and macOS, a remote that differs from another one only in capitals can't be added: a fetch of one could remove the branches of the other.
- Push asks first when your branch follows a branch of another name (such as `origin/main`), or when your Git settings name another remote for pushes: you choose where it goes. RC1 pushed to the branch it follows at once, where `git push` would have refused or gone elsewhere.

### Submodules

- Removing a submodule could delete edits the question hadn't counted: files that Git was told not to look at, large files that exist nowhere else, or files saved after the question. All are counted and named, and the removal stops when there is more to lose than you confirmed.
- When removing a submodule failed, its folder could already be empty. Nothing is deleted before the removal is staged.
- The question before a submodule is removed shows how many changed files go with it, and the folders that stay.
- A password in the address of a submodule or a remote is no longer shown.
- A submodule whose folder is reached through a link says so, and Initialize and Remove are off there.

### Window and keyboard

- The app opens the repository you had open last, and its window has the size and the place of last time.
- The commit message box scrolls to the line you type. Before, the seventh line and all below it could not be seen.
- Text fields have Undo and Redo, and the keys for whole words and lines, as each system has them. Tab into a field selects its text.
- Home, End, Page Up and Page Down work in the lists of files, commits and stashes; with Shift they select up to there.
- "4 minutes ago" goes on while the window stands open, and the lists of changes show every file there is room for. The + and − at a file are grey while a commit or another write runs.
- "Resolve" in the header goes to the first file in conflict. It opened a terminal.
- "Remove from list" forgets the unsent message of that repository, as its question says.
- An alias names the repository at once wherever its name stands, and the title of the window names the open repository.
- When the settings file is damaged, can't be read or can't be saved, the status row says so. A damaged one is kept, and you are told where.
- A tooltip no longer covers the name it belongs to and the buttons beside it.
- Tab reaches everything the mouse reaches, with a visible ring, also in the repository, worktree and branch lists and in dialogs longer than the window.
- "History of" and long lists in dialogs have a filter field: type part of a name, then Enter.
- The lists in the title bar open on the current entry and keep a row's buttons while you move the pointer to them.
- On a Mac, Quit and Close Window wait for a running write. Close Window, Minimize and Zoom work from the keyboard.
- Closing the Clone dialog while a clone runs no longer leaves the app busy for good.
- A fault in a background job is shown as an error instead of ending the app.
- Long names and paths: they are cut in the middle, with the whole name in a tooltip, and a one-line field moves with the caret.
- In a small window the conflict tools are no longer drawn over the Staged list, a long message leaves room for the files, and a narrow status row says in short what to do.
- Closing a dialog that was opened from a list in the title bar returns the focus to it.
- A transfer that hasn't started says "Waiting for the server…", not "Waiting for sign-in…".

### Network and safety

- The library libgit2, which the app's engine is built on, is now version 2.0.0, with the security fixes of December 2026.
- A clone or a new worktree is refused when a folder in the commit has two entries of one name.
- The app checks more of what a server sends and of what a repository holds before it uses it. What is damaged or doesn't fit together is refused, and the message says why.
- The app refuses an SSH address with a line break or a character that a shell acts on, because it can come from the `.gitmodules` of a repository somebody else made.
- On Windows, a repository on another computer (a network drive or `//host/share`) needs an entry in Git's setting `safe.directory`, as with Git. Where it is missing, the app's message has the line to type.
- On Windows, Git in a terminal could fail while the app was reading the same repository. It no longer does.
- A clone that was killed left a hidden `.sgd-…` folder beside its destination. The next clone into the same folder removes it. One that RC1 left stays, and a notice names it.

### What RC1 did with your Git and this version doesn't

The app says so, with the reason and what you can do, and leaves things as they were. Every refusal, with its message, is in [docs/REFUSALS.md](docs/REFUSALS.md).

- Files with a filter program of your own that is set up on your computer (git-crypt or nbstripout, for example) or a `working-tree-encoding` can't be staged, stashed, discarded or written. Other files in the same repository can.
- A file that has to be merged by a merge driver of your own stops a merge, a cherry-pick or an applied stash.
- HTTPS with `http.sslVerify=false`, a client certificate, a certificate file of your own or `http.pinnedPubkey` is refused. The file that comes with Git for Windows is accepted.
- SOCKS proxies and the proxy program of `core.gitProxy` can't be used, nor, on Windows, a proxy for a server on the same computer. Off Windows there is no sign-in with Kerberos, NTLM or Digest. On Windows, a push with Digest that is larger than `http.postBuffer` is refused. That is 1 MiB if you haven't set it, and here it can be 16 MiB at most.
- `fetch.fsckObjects` stops a fetch, `push.gpgSign` a push, and a remote with several push addresses isn't pushed to.
- In a partial clone, what needs a file that was not downloaded yet is refused, with the command that downloads everything.
- A repository with a reftable can only be read. In one with SHA-256 names you can't add, move, lock or remove worktrees, change submodules or save a remote. A sparse or a split index isn't read; the app names the commands that write it in full.
- Where `git replace` or grafts changed the history, most changes are refused.
- With `submodule.recurse`, a switch or a pull doesn't move submodules; the app names those that stay behind. A fetch or a pull doesn't fetch inside them. "Check out recorded" moves them and gets the commit it needs, so you need the network then. A push that would have to push submodules first is refused.
- Resolutions that `rerere` recorded are not used; a notice says so at the conflict.
- A new file that you announced with `git add -N` isn't in the list of changes; the app says that it can't read it. After `git add` or `git reset` for that file it is there.
- A push into a folder whose repository has a working tree or receive hooks is refused, and so is a remote that names another program for the server's side (`uploadpack`, `receivepack`).
- Large files with the attribute `lockable` are written so that you can edit them, also when you haven't locked them.

## 1.0.0-rc.1.build.4 — 2026-12-14

### Fixed

- On Windows, drag the checkout path or empty space on either row of the dark header to move the window. Double-click to maximize or restore. Buttons and selectors keep their normal clicks.

## 1.0.0-rc.1.build.3 — 2026-12-14

### Fixed

- On Windows, Close, Minimize, Maximize and Restore now respond to clicks on the title bar. Closing still waits for a Git write that must finish.

### Changed

- Launching Simple Git Desktop again brings the default window forward. Give it a checkout path to open a separate window for that folder. Repeat the path to return to the same window. Different linked worktrees can stay open side by side.

## 1.0.0-rc.1.build.2 — 2026-12-14

**RC1+BUILD002** includes [PR #3](https://github.com/vladimirmoushkov/simple-git-desktop/pull/3) and follow-up fixes.

### Fixed

- Linux uses the top bar as the title bar where supported. The app follows the frame the desktop actually provides, so you get one set of window controls.
- Linux and macOS let you move the window from the title or status row. Dragging a selector leaves it closed. Clicking a selector still opens it. On macOS, native traffic lights and the system double-click preference stay in effect.
- Settings now applies Light, Dark and System on startup and during live preview. Cancelling restores the previous appearance.

### Changed

- Floating Linux windows have rounded corners and a thin border. Tiled and maximized windows fit their edges.
- Linux prefers X11 when both displays are available. `SIMPLE_GIT_DESKTOP_WAYLAND=1` requests native Wayland. `SIMPLE_GIT_DESKTOP_LINUX_SYSTEM_FRAME=1` requests the desktop's own frame.

## 1.0.0-rc.1.build.1 — 2026-12-13

**RC1+BUILD001** includes [PR #2](https://github.com/vladimirmoushkov/simple-git-desktop/pull/2) and follow-up review fixes.

### Fixed

- Commits and squashes use the selected identity through Git's author and committer environment variables.
- Git reads retry interruptions. A failed read reports an error and discards any unfinished record.
- Stash deletion checks the selected commit against the latest snapshot and warns if the resulting list differs from the expected one.
- Submodule details and confirmations flag unknown detached commit counts when Git cannot count them.
- Branch creation checks names before invoking Git. Conflict resolution verifies the containing directory before deleting a file.
- Status rejects malformed branch counts. Quoted include paths handle escapes. Failed cherry-pick history reads produce a warning in the log.
- The command line reports unknown double-dash options as usage errors.

## 1.0.0-rc.1 — 2026-12-13

Version 1.0, the Rust edition: Simple Git Desktop rebuilt in Rust on GPUI (the UI framework of the Zed editor), with the same
worktree workflow and settings file as 0.34.3.

### Changed

- **Rebuilt in Rust on GPUI.** Settings and drafts carry over from 0.34.3. Packages run without .NET. The README documents the benchmark method and the builds compared.
- Title buttons show press and keyboard focus feedback. Settings and dropdown chevrons respond with short animations that respect reduced motion.
- Long Unicode lines and collapsed context are indexed when the comparison is built. Staging a large hunk prepares the selected text on a worker.
- **In-process reads on every system**: macOS and Linux read status, History and diffs in-process where that is exactly what Git would answer, as Windows did.

### Added

- **Stage and unstage single lines.** Click a changed line number to stage or unstage just that line immediately. Right-click a change for the same action. Use the checkboxes to collect several lines before applying them. Each side has its own checkboxes, so you can select the removal, the addition or both in a replacement. Drag or Shift+click for a range on that side. The header then shows how many lines are selected with **Stage** and **Clear**, and Stage puts exactly those lines in the index, as `git add -p` would; the rest stays unstaged. In a staged file the same selection **unstages** lines. Pointing at a hunk shows a plus or minus button beside the scrollbar so the code stays visible. From the keyboard: Space selects the line, Up and Down move between changed rows, Left and Right switch sides of a replacement, Enter applies the selection and Esc clears it; the comparison's context menu has the same commands. Line endings, tabs, a missing final newline and the file's encoding are kept exactly. New files, deleted files and renamed files work too; binary files, submodules, links, conflicts and files Git filters (LFS) are staged whole, and the commands say why.
- **Select and copy text in the diff.** Drag, Shift+click or double-click a line. The context menu shows keyboard shortcuts and selects text on the side you clicked. Moving to a menu item keeps the original selection and hunk. Screen readers can identify the comparison and its selected range.
- **Staged line marks.** A check beside the number marks staged changes, including staged lines still visible in the unstaged comparison of the same file.
- **Find in comparison** searches both sides of the displayed code. Click the magnifier, press F3, or press Ctrl+F (⌘F on macOS) with the diff focused. Enter and Shift+Enter move between matches. Esc returns to the diff.
- **Copy relative path** in the comparison’s More menu copies the Git path from the repository root, ready to share without a local folder name.
- **Keyboard**: F6 visits every pane (the title bar and a submodule's detail included); the stash and Submodules rows take Tab, Enter and Space; Shift+F10 and the menu key open context menus; menus show their access letters; on macOS text fields use Cmd for editing and Ctrl+A/Ctrl+E for the line's start and end.
- **Self-check from the installed app**: `--selfcheck --area all` checks every area of the installed app against a temporary repository, and `--version` prints the version.
- **Syntax colours for about 100 languages**, from Dockerfile, SQL, Kotlin, Lua and Scala to Haskell, Elixir, Zig, Nix and HCL, and for well-known file names (`Makefile`, `CMakeLists.txt`, `Gemfile`, `Jenkinsfile`, `.bashrc`). Perl, SCSS, Less, Fish, Vim, CSV and LaTeX use lexical highlighting. Git's own files are coloured too: `.gitignore` and the other ignore files, `.gitattributes` and rebase to-do lists.
- **Licence: GNU General Public License, version 3 or later** (GPL-3.0-or-later), the licence of the Zed components the next version is built on. Versions 0.34.3 and earlier stay available under the Apache License 2.0.
- **Settings' About group shows the legal notices**: the copyright, that the program is free software under the GPL version 3 or later without a warranty, and that the license and the notices of the included software are in the installation's `licenses` folder and on the project page.
- **Every package carries the license texts**: `LICENSE`, `NOTICE`, `THIRD-PARTY-NOTICES.md` and the licenses of the Inter and JetBrains Mono fonts (the Inter license text was missing), and in the Rust edition the generated list of every crate with its license (`THIRD-PARTY-LICENSES.txt`).

### Fixed

- Cancelling a submodule add preserves files created during the transfer and identifies paths to inspect before retrying.
- The Add submodule dialog shows the URL, folder and branch fields. Field access keys focus their controls on Windows and Linux. About actions scroll into view and the GitHub accounts dialog shows its empty message only once.
- Selection menu actions have icons. Status icons follow their button's hover state. Moving to a menu item no longer changes the hunk or clears the text to copy.
- **Line staging preserves changes staged elsewhere.** If another Git client stages a new file while its comparison is open, trying to stage lines from that comparison leaves the staged version intact.
- **Cancelling a clone leaves other files alone.** Files added to the destination while Git is transferring data are preserved. Once the transfer finishes, the first checkout runs to completion.

## 0.34.3 — 2026-12-09

The app icon in the window, and the checkout's folder and terminal next to the repository.

### Changed

- **The app icon in the top-left corner**, across the title and status rows; the repository button and the path start after it. Clicking it opens the Simple Git Desktop page on GitHub. Not on macOS, where the window buttons take that corner.
- **Open the checkout's folder and terminal** sit at the end of the sidebar column, under the repository button, instead of at the far right of the window. The path keeps its place while an operation runs: the progress, Cancel and errors now show right of the sidebar, over the comparison.

### Fixed

- Refreshing (F5, or returning to the window) while scrolled down in a large file's diff could jump to the top of the file on a busy machine. The diff now keeps its place until the lines it showed have been read again.

## 0.34.2 — 2026-12-09

A new app icon, and steady rows in the selector lists.

### Changed

- **New app icon**: four commits on a pale blue main line and a coral branch that splits off and merges back, on a dark navy tile. It replaces the SGD-initials icon everywhere: the executable and window, the installer and its wizard art, the macOS app and disk image, the Linux packages and the Microsoft Store package. The wordmarks are in `design/logo/`.

### Fixed

- In the worktree and branch lists (and the repository list), a one-line row grew when its actions appeared on hover or highlight, so the rows below it jumped. One-line rows now keep the height of their actions.

## 0.34.1 — 2026-12-09

Fixes the macOS app, which did not start. Windows and Linux are unchanged apart from the version number.

### Fixed

- macOS: the app stopped at once with "You must install .NET to run this application" (0.33.0 and 0.34.0; their Mac downloads were removed). The .NET launcher looked for its runtime libraries in `Contents/Resources/app`, where the bundle keeps the program's files; they are now linked there from `Contents/MacOS`. Found by the release smoke test, the first start of the packaged app on a Mac.

### Known issues

As for 0.34.0 (below).

## 0.34.0 — 2026-12-09

Cherry-pick with the commit's origin recorded by default, submodules as sub-repositories, a much faster refresh on large repositories with submodules, a "Speed up Git" switch for Git's own file monitor and untracked cache, an update check, and a Microsoft Store package for Windows.

### Added

- **Cherry-pick.** History can show another branch ("History of"), marks the commits the checked-out branch lacks (a commit it already has as an earlier copy counts as there), and cherry-picks the selected ones oldest first from the menu, the selection bar or Ctrl+Shift+C. Each copy records where it came from (`-x`); turning that off is a deliberate step behind Options, with a warning, and is never remembered. The dialog shows the exact command, leaves out commits that are already there, chooses a merge commit's parent, can stage without committing, and offers to stash uncommitted changes first. When it is done, **Show** in the status row selects the new commits in History.
- A stopped cherry-pick shows a banner with **Continue**, **Skip this commit** and **Abort…**, also after a restart or when it was started in a terminal. A conflicted file offers **Use <branch>'s version**, **Use <commit>'s version**, **Open in editor** and **Mark resolved and stage**.
- Windows: a **Microsoft Store** package (MSIX). The Store installs and updates it with no SmartScreen prompt. It holds the same files as the zip and the MSI, and adds a `SimpleGitDesktop` command for terminals. The MSI and the zip stay as they are.
- **Speed up Git for this repository**: when you add a repository (Add existing, Clone or Initialize), Git's file monitor and untracked-files cache are turned on in that repository's own configuration (`core.fsmonitor` on Windows and macOS with Git 2.37 or later, `core.untrackedCache` everywhere), and in its initialized submodules. `git status` on large working trees gets much faster, in the app and in other Git tools. Clone has a checkbox, ticked by default; Add existing and Initialize show a notice with **Undo**. Repository settings has a checkbox to turn them on or off later. The global and system Git configuration are never changed. See [docs/INSTALL.md](docs/INSTALL.md#faster-on-large-repositories).
- On the first start of this version, the status row offers once to speed up the repositories already in your list.
- **Check for updates.** Once a day the app asks GitHub for its latest release. When a newer one exists, the status row says "Simple Git Desktop 0.35.0 is available" with **Download**, which opens the release page, and **Skip this version**. The request goes to `api.github.com` and carries only the app's name and version, nothing about you or your repositories; being offline or rate-limited shows nothing. Settings has a checkbox to turn it off. The Microsoft Store edition never checks: the Store updates it. See [docs/PRIVACY.md](docs/PRIVACY.md).
- **Copy diagnostics** in Settings copies plain text for a bug report: the app's version and edition, the OS, .NET runtime and architecture, the Git version and path, the display scale and theme, and for the open repository only counts and switches (worktrees, submodules, remotes, Git's file monitor and untracked cache). Your home folder shows as `~`; repository paths, remote URLs, branch names, names and emails are left out. The bug report form asks for it.
- **Submodules as sub-repositories.** A **Submodules** row under the Changes lists opens the checkout's submodules: those that need attention first ("moved +3", "2 changed inside"), then those up to date and those not initialized. A selected submodule, in that list or in Changes, shows the commit the superproject records and the one checked out, with their subjects, the commits between them and its changes inside, with **Stage the new pointer**, **Open**, **Check out the recorded commit**, **Pull latest from <branch>** and **Initialize**. The list adds **Update all**, **Add submodule…**, **Initialize all**, **Sync URL** and **Remove submodule…**. A checkout that would move a submodule with changes inside, or leave commits on no branch behind, asks first.
- **Open a submodule** as a repository of its own: Changes, History, branches and sync act on it. The title shows "platform › web", the status row **Back to platform**, and the repository list nests the submodules under their superproject.

### Changed

- **Returning to the window is free when nothing changed.** A file watcher follows the open checkout and its Git directories; when nothing changed since the last read (and the repository's HEAD, index, references, configuration and stashes are as they were), switching back to the app starts no Git process. F5 always reads.
- **Submodules no longer slow every refresh.** The status no longer runs a status inside every submodule. A submodule whose recorded commit moved is listed at once; one with modified or untracked files inside shows a moment later with a "changed inside" tag, read in the background and only again when that submodule changed (F5 reads them all). A repository that sets submodule ignore rules keeps Git's full status.
- The stash list and the configured commit author are read without starting Git while they are unchanged, so a refresh usually starts one Git process: the status.
- Switching branches no longer asks to stash or bring along changes when the only changes are inside a submodule, and Stash changes is disabled then: neither Git's switch nor its stash touches a submodule's own files.
- Without Git, the Welcome view says that Git is required, names the version to install and links to its download page; **Check again** finds a Git installed meanwhile without a restart. Actions that need Git say the same.
- Stashes: a stash row's tooltip covers the whole row and gives the absolute date and time on its own line, and screen readers read that date as the row's help text.
- Deleting or moving a worktree first stops that worktree's Git file monitor, which could otherwise keep its folder busy on Windows.

### Fixed

- Selecting a submodule in Changes showed Git's raw "Subproject commit <id>-dirty" lines. It now shows the submodule's commits and state.
- The stage button of a submodule that changed only inside did nothing, because Git has nothing to stage for it in the superproject. It is disabled and its tooltip says why; Stage all, Stage selected and Space or Enter leave such a submodule out, and the status row explains.
- The packages no longer record the folder they were built in: `SimpleGit.Desktop.dll` named its debug symbols by their full path on the build machine.
- With `SIMPLE_GIT_DESKTOP_SETTINGS_PATH` set, the cache of where Git keeps its configuration files is kept next to that settings file instead of in the local application-data folder.
- In a narrow window the comparison header cut off a file's state tag ("Conflict · both modified") under its toolbar. The file name and folder now shorten first, and the counts and the tag stay whole.
- With Git 2.56 or later, cancelling a fetch or pull just after the download could stop Git while it was updating the branches and leave a lock file behind (the app named it). Cancel is now ignored from the moment the remote has sent everything, as it already was with older Git.

### Known issues

- macOS runs only on GitHub's macOS runners (continuous integration and the release smoke test), not yet by a person on a Mac.
- Cherry-pick and submodules were tested with Git 2.46 on Windows and Git 2.43 on Linux. Everything they use exists in Git 2.39, the oldest Git that Debian 12 ships, but it was not run there.
- The MSI, zip, DMG and Linux packages are not code-signed or notarized: SmartScreen and Gatekeeper ask before the first start (see [docs/INSTALL.md](docs/INSTALL.md)). The Microsoft Store edition does not ask.
- If you use both the MSI and the Microsoft Store edition, they start from the same settings, but later changes may stay with the edition that made them; uninstalling the Store edition removes its copy.
- Real HTTPS, SSH and security-key sign-in were tested only with simulated helpers.
- Memory use is higher than R32: about 276 MB once usable, and up to about 433 MB with the largest diffs open (R32: 126 MB).
- A slow fetch that needs no sign-in can briefly show "Waiting for sign-in…".
- If another program holds a file inside a worktree's Git entry for more than about two seconds while that worktree is deleted, the deletion reports success and leaves the entry behind. `git worktree prune` removes it.
- On Linux the app is an X11 client; under Wayland it runs through Xwayland.
- Git 2.36 or later is required: the app lists worktrees with `git worktree list --porcelain -z`. Ubuntu 22.04 ships Git 2.34, so the `.deb` does not install there without a newer Git.

## 0.33.0 — 2026-12-07

The first cross-platform release, and the first under the name Simple Git Desktop: before this release the project was called Git Worktree Client. The Windows-only WPF client (R32) was ported to Avalonia 12, with its workflows moved into a UI-free library, and it now runs on Windows, macOS and Linux.

### Added

- Packages for **Windows x64**, **macOS on Apple silicon** and **Linux x64**, each with the .NET runtime included.
- Installers: a per-user **MSI** for Windows (no administrator rights), a drag-to-Applications **DMG** for macOS, and **.deb**, **.rpm** and **Arch Linux** packages. Portable `.zip` and `.tar.gz` packages remain available.
- A compact title bar with **repository → worktree → branch** selectors. Each opens a searchable list with its actions on the rows: open, clone and initialize repositories; add, move, lock, unlock and delete worktrees; create, merge and delete branches.
- A sync button that offers the next useful action (Fetch, Pull or Push) with the commit counts. Resting the pointer on it shows a card with the commits it will push and pull. A status row shows progress and **Cancel**.
- Stashes: **Stash and switch** when you change branches with uncommitted changes, a stashes row under the file list that counts the stashes from the current branch, and a list where a stash shows its files and diffs with **Apply**, **Apply and delete** and **Delete**.
- The Commit button names its branch, **Commit to feature/x**, on its own full-width row under the identity.
- A drawn diff control: unified, side-by-side and stacked layouts, syntax colors, word-level marks, a whitespace toggle and linked scrolling on both axes. Large diffs scroll at full speed.
- History search by commit ID or message, a file filter, comparison of a merge with any of its parents, undo of the newest commit, and squash of consecutive commits.
- Per-repository remotes and sign-in: Git defaults, Git Credential Manager, an OpenSSH key or agent, or Plink with Pageant.
- Light and dark themes, keyboard access, and tooltips and accessible names on every icon.

### Changed

- Every Git read runs off the UI thread, the latest request wins, and caches are bounded. Measured against R32 on the packaged build, the first History row arrives in 33 ms instead of 163 ms (median), and a refresh with a diff open takes 37 ms instead of 510 ms. See [docs/perf/FINAL.md](docs/perf/FINAL.md).
- Dialogs open at once and load the data they need behind them, so New branch, New worktree and Delete worktree no longer wait for Git.
- Pull is the sync verb only when the upstream has commits the branch lacks; a branch level with its upstream offers Fetch (R32 offered Pull for every branch with an upstream).
- Settings now live in a `SimpleGitDesktop` folder. The first start imports older settings once, read-only: those of the pre-release builds, or on Windows R32's, so both versions can be installed side by side.

### Known issues

- **macOS has not been run on a Mac.** The package is built and verified on Linux only.
- Real HTTPS, SSH and security-key sign-in were tested only with simulated helpers.
- The packages are not code-signed or notarized: SmartScreen and Gatekeeper ask before the first start (see [docs/INSTALL.md](docs/INSTALL.md)).
- Memory use is higher than R32: about 276 MB once usable, and up to about 433 MB with the largest diffs open (R32: 126 MB).
- A slow fetch that needs no sign-in can briefly show "Waiting for sign-in…".
- If another program holds a file inside a worktree's Git entry for more than about two seconds while that worktree is deleted, the deletion reports success and leaves the entry behind. `git worktree prune` removes it.
- On Linux the app is an X11 client; under Wayland it runs through Xwayland.
- Git 2.36 or later is required: the app lists worktrees with `git worktree list --porcelain -z`. Ubuntu 22.04 ships Git 2.34, so the `.deb` does not install there without a newer Git.

## R32

The last Windows-only release, built with WPF, when the project was called Git Worktree Client. Its source is the first commit of this repository (tag `r32-baseline`), and `src/SimpleGit.R32` keeps it as the Windows reference.
