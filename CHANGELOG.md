# Changelog

## Unreleased

### Added

- Remote operations ask when they need something instead of failing: an unknown SSH server (trust it or cancel), a key's passphrase, a user name and password or token, the Windows account for a server that asks for it, and an untrusted certificate. A dialog opens over the clone, fetch, pull, push or connection check, the operation runs again with your answer, and Cancel ends it as cancelled. A changed SSH host key is explained and cannot be accepted. Secrets are typed into a masked field that offers no copy, undo or reveal, is cleared when the dialog closes, and is never written to the settings, the logs or the accessibility tree.
- Settings lists the servers you approved for your Windows account and the certificates you trusted, with Remove.
- History's "History of" branch list, and long lists in dialogs such as New worktree's "Start from", open with a filter field once they have more than 8 entries: type part of a name (several words narrow it), then Enter. Names whose word starts with the text come first, so `cleanup` finds `docs/cleanup`.
- With the built-in engine, Repository settings has "Refresh from file changes" in place of Speed up Git: on by default, turned off per repository, and disabled on network drives. When Git's own file monitor or untracked-files cache is still on in a repository (as an earlier version's Speed up Git left it), a line says so, and its Turn off removes them from the repository's configuration as `git config --unset` does.
- A stopped merge is finished with Commit: the message Git prepared is in the box, and Commit works also when the resolution leaves nothing staged.
- A merge that stopped can be aborted in the app: while a merge is in progress, a band under the status row has Abort…, which first names every file that would lose something (a resolution, or what `git add -A` staged along with it) and does nothing until you agree. Git reverts both without a word. Changes that `--autostash` put aside come back or go to the stash list, an ignored file in the way is refused by name, and an abort that stopped halfway can be repeated. A refused Abort, of a merge or a cherry-pick, says in the status row which file is in the way and what to do.
- In the repository, worktree and branch lists, Tab goes through the highlighted row's buttons and the footer and stays in the list, so deleting a branch or a worktree needs no mouse.
- Everything the mouse reaches, Tab now reaches too, with a visible focus ring: a commit's changed files (then the arrows), the History search box and page buttons, the + and ... of the Unstaged and Staged lists, Refresh, the message box's Expand, Undo, the buttons of the stash and submodule lists and of a stash, the buttons above a comparison and in the Find bar, the cherry-pick band and the conflict tools, and the Copy and Remove buttons of dialogs. Closing a title-bar list returns the focus to the button that opened it.
- Submodules can be removed with the built-in engine. Nothing is deleted before the removal is staged: if a step fails, the folder and every setting are as they were. The question now counts each changed file, those of submodules inside it too, says that ignored files are deleted as well, and the removal stops when there are more changes by then. A submodule that has its repository in its own folder, or another repository inside, is refused by name.
- The built-in engine opens repositories with SHA-256 object names (`git init --object-format=sha256`) and shows their history, changes, branches and stashes. Files are staged, unstaged and committed there as Git does it; every other write is refused by name, and nothing is changed.
- The built-in engine opens repositories that keep their references in a reftable (`git init --ref-format=reftable`, Git 2.45 and later) and shows their history, changes, branches, worktrees and stashes. It writes nothing there yet: every write is refused by name, and nothing is changed.

### Changed

- While a merge is in progress the app no longer sends you to a terminal: it says to resolve any conflicts and commit, which Commit does. Tooltips go away when a dialog opens.
- With the built-in engine on Windows, a refresh reads again only the files the watcher saw change since the last read, and gives the same answer as a full read. The first read after opening, a read while the watches are starting, a changed index (a commit or a stage from a terminal) and checkouts on network drives are read in full.
- Merge, cherry-pick and stash apply with the built-in engine, where `core.ignorecase` is on (the default on Windows and macOS): two names that differ only in capitals stop the merge only when the merge would write one of them, or something in a folder of that name. A clash your branch has already is merged, as Git does.
- Merge, cherry-pick and stash apply with the built-in engine take a folder that only one side changed without reading it, as Git does. Similar files or many moved files inside such a folder no longer stop the merge.
- Merge, cherry-pick and stash apply with the built-in engine, when no file was moved, keep old file modes (100664) and empty folders in the folders the merge does not touch, as Git does (they were rewritten).
- History's commit total and the list of commits no remote has are read through Git's commit-graph file when the repository has one (and `core.commitGraph` is not off): a repository of a million commits answers in a fraction of a second and about 10 MB instead of about 1 GB. Without a usable graph the commits are walked as before.
- Removing a worktree with a large ignored folder is faster: on Windows each folder being emptied is held open (so it cannot be swapped for a link meanwhile) and its files are removed in parallel. 20,000 ignored files take about 0.7-0.8 of the time `git worktree remove` takes.
- A switch, pull, merge, stash or Take ours/theirs writes working files as Git does (the old file removed, the new one created and written in place, folders above checked once per worker) instead of a temporary file and a rename per file: switching 6,000 changed files takes about a third of the time it did, and about a third of Git's.
- Stage, Unstage, Stage all, Unstage all and staging single lines of a file are done by the built-in engine, without a Git program, and leave the repository exactly as `git add -A`, `git restore --staged` (`git rm --cached` before the first commit) and `git apply --cached` do: modified, new, deleted and renamed files (both names), type and mode changes, links, files in folders, an unborn branch, intent-to-add, conflicts (staging resolves them), another repository inside the checkout (a submodule pointer), ignored files you name, `core.autocrlf`, `core.eol`, `core.safecrlf` (with Git's own sentence), `core.fileMode` and names that differ in capitals. Staging many files reads and stores them on a few threads and is faster than Git's own `git add` (5,000 files: about half the time); Cancel stops it between files and stages nothing. Line endings and `$Id$` are converted by one converter that follows Git's `convert.c` in both directions (`text`, `crlf`, `eol`, `ident`, quoted and `!` attribute lines), never by libgit2, and whether a file is ignored follows Git's rules (`logs/*` with `!.gitkeep`, `*/`, nested `.gitignore` files, `info/exclude`). A file you edited again within the same second as the last index write is still seen as changed (the index entry is marked as Git marks it), a path below a symbolic link or inside a submodule is refused as Git refuses it, a folder that became a file or a link takes its old entries with it, and files outside a sparse checkout are not staged as deleted. A line request carries what you saw: when the file changed since, it is refused ("changed since it was shown") and nothing is written, and the bytes staged are the file's own (line ends, a missing last newline, any encoding). A file Git runs a filter on (Git LFS) or converts to another encoding is refused for whole files and lines, with the filter's or encoding's name; discarding changes is not available yet.
- Commit, New branch, Delete branch and Initialize are done by the built-in engine, without a Git program, and leave the repository as `git commit`, `git switch --create`, `git branch --delete` and `git init --initial-branch=main` do: the identity you chose is author and committer, the message is cleaned up as Git cleans it, `pre-commit`, `prepare-commit-msg`, `commit-msg`, `post-commit` and `post-index-change` run (their output is in the details of a failure, which leaves the draft, the staged files and HEAD as they were), and a repository that signs its commits is refused by name before anything is written. Cancel is offered while a commit's hooks run and stops them without making the commit. Switching branches stays unavailable and says so by name.
- Git LFS files are compared with their pointer in the built-in engine: the size first, then a streamed SHA-256, cached by path, size and modified time. A file that matches its pointer is clean, as in `git status` with git-lfs. Staging and unstaged diffs of LFS files are still refused.
- Settings the status used to refuse are now read: a sparse checkout (files outside it that are there again are named as unread), `core.ignoreStat`, `core.trustCtime`, `core.checkStat`, a shallow clone's status and stash list, `status.renames=copies` (listed as renames only, with a note), a submodule's `ignore` setting (its row is listed in full, with a note), `includeIf "hasconfig:remote.*.url:…"` and `extensions.relativeWorktrees`. A symbolic branch (`refs/heads/x` pointing at another branch) is left out of the branch list.
- Reads that only had a command route are done in-process: the cherry-pick in progress, the commits a branch lacks (with Git's patch-ID comparison), commit messages, a remote's URL, a branch's upstream and push URL, and the attribute check of line staging. One status scan per checkout runs at a time; a newer request stops the older scan early.
- Remote authentication has four modes everywhere: Automatic, HTTPS with an account name, SSH with a private key file, and SSH with an agent (OpenSSH or Pageant). There is no SSH client or Plink path any more; a saved Pageant choice shows as the agent mode. GitHub accounts signs in with a user name and a personal access token, saved in the system's credential store where the engine can write it.
- The comparison of a file is read without a Git program wherever the built-in engine can show exactly what Git shows: staged, unstaged, untracked and conflicted files, commits (the root, either parent of a merge) and stashes, with renamed files (empty ones too) paired as Git pairs them, full context and ignoring white space. Line endings are converted as Git converts them (`core.autocrlf`, `text`, `eol`) before the comparison. Text up to 4 MiB per side, binary files of any size, a submodule's pointer, and text that is not UTF-8 (shown with replacement characters; Export patch writes Git's exact bytes) are all answered. Only the attributes that change a diff matter (`-diff`, `binary`, a `diff` driver, and for a working file the conversion ones), so an attribute such as `export-ignore` or `linguist-vendored` no longer stops a comparison. What the engine does not reproduce says why instead of showing an empty comparison: a text file over 4 MiB, a name Git writes in quotes, a lone carriage return, a type change, an intent-to-add file, a split or sparse index, an incremental multi-pack index, alternates, a filter such as Git LFS on a working file, and a diff driver or a `core.bigFileThreshold` that changes the output. A file that is locked or being written by another program is reported as busy, not as unsupported.
- The app reads repositories with its own built-in Git engine. It no longer looks for a Git installation: the Settings "Git executable" field, the "Git is required" panel on the Welcome view, Get Git and Check again are gone, and Settings shows the engine instead. A Git path saved by an earlier version is kept in the settings file and not used.
- What the app cannot do yet fails with a message that names the operation and the reason, for example "Simple Git Desktop can't read the status yet: …". It is never shown as a clean checkout.
- A commit's context menu has "Copy commit details" in place of "Show commit in terminal".
- Copy diagnostics names the Git engine instead of the Git version and path.
- Speed up Git is not offered with the built-in engine: Repository settings and Clone show no box for it, Add existing applies nothing, and the one-time offer is not made. A repository's own settings are left as they are.
- The built-in engine reads the status (renames, conflicts and operations in progress, type changes, submodules, nested repositories, large and version 3 or 4 indexes, `core.excludesFile` and `core.attributesFile`), History pages of any depth, message search, commit files, ranges, unpushed commits and submodule details itself; no Git program or helper process is started for them. On Windows it reads Git for Windows' system settings from `%ProgramFiles%\Git` or `%LOCALAPPDATA%\Programs\Git` (no PATH or registry search). A repository that another Git program is writing to (a held `index.lock`) still opens; a read that raced with another program says to try again instead of "can't … yet". An open that meets such a race is read once more before it fails. The "dubious ownership" message names the top-level folder and no longer shows a command to run.
- Built on GPUI 0.3.0, GPUI's first release from crates.io, instead of an unreleased revision of its repository.
- The comparison's layout buttons, view options and its More button show the same tooltips as every other button. The app no longer uses Zed's `ui`, `theme`, `icons` and `menu` crates, so their licences leave the packages.
- What a merge, a cherry-pick or a stash apply cannot do yet is said in ordinary words: what, why, that nothing was changed, and what you can do. The names the program uses for its own rules are no longer in the text.

### Fixed

- A long path in the status row keeps its last folder, a long branch name in the list keeps both ends, the message for a file too large to show wraps, History of an empty repository names the branch, the legend about marks shows only when there are marks, and menus with radio marks have no wide empty column.
- Where the system has no folder dialog (Linux without a desktop portal), "Add existing…" and "Initialize…" ask for the folder's path instead of only saying that file dialogs are not available.
- With the built-in engine, in a repository where `git replace` replaced an object: merge, cherry-pick, switch, undo, squash, stash, staging lines and other changes worked with the object that was replaced, could give another result than Git and reported success. They are refused by name now, with nothing changed, and their buttons say why. Creating a branch, saving a remote and moving or locking a worktree still work. Dropping a stash is refused where `info/grafts` gives commits other parents.
- With the built-in engine, a repository opens when its Git configuration (the repository's, the global one or an included file) has a setting written without a value, which Git reads as "yes". It showed "An internal error stopped this read" instead.
- A repository that names an object format or a reference store but says it is of version 0 is refused when it is opened, as Git refuses it. It was opened, and could be written to. One that says no version at all is read and written with SHA-1 names and references in files, as Git does it.
- Menus: every label starts in the same column, and "Remove submodule…" and "Copy commit message" have their icons. In a narrow window "not checked out here" and "remote" are no longer cut off in History.
- Texts that spoke of Git doing what the app does itself.
- A cherry-pick whose state files are damaged still shows its band, so that it can be aborted.
- On Windows, Git in a terminal could fail while the app was reading the same repository: the app did not let Git replace a file it was just reading, such as the list of branches. It lets it now, as Git does itself. This applied to ordinary repositories too.
- Merge and cherry-pick with the built-in engine, where `merge.renormalize` is on: when your branch deleted a `.gitattributes` file that the other side still has, the merge is refused by name. The merged file could get other line endings than Git gives it.
- A merge with the built-in engine whose branches were merged into each other before, in commits of the same second: which of those commits comes first is not known to follow Git's choice, so the merge goes on only when every order gives the same result. With `merge=union` lines could come out in another order than Git's.
- Merge, cherry-pick and stash apply with the built-in engine: a file that both sides add, one of them as a program (mode 755), is a conflict, as with Git. It was merged without a word. The merge and the cherry-pick lay the conflict out as Git does, and so does a conflict in the text of a file whose mode one side changed.
- Merge with the built-in engine, when the two branches have several merge bases: the bases are merged with each other as Git does it, at every level, and by the same rules as any merge. When they conflict, or a file moved between them in a way that is not followed, the merge is refused by name. It could bring back an old line, or leave out a conflict. A file against a folder of the same name is refused before anything is written.
- Merge and cherry-pick with the built-in engine, with `merge.renormalize` on: refused by name when a file to be merged has `ident`, a filter or an encoding by an attributes file that is not committed, when the other side changes a `.gitattributes`, or when one side deleted a file and the other changed only its line ends. The result could differ from Git's.
- A merge or cherry-pick in a repository with file modes of an early Git (100664) is no longer refused for local changes that are not there.
- Merge, cherry-pick and stash apply with the built-in engine: a link that both sides changed is never merged as text. With a rule such as `* merge=union`, or a link target of several lines, the two targets were joined and no conflict was reported; that is refused by name now.
- Merge and cherry-pick with the built-in engine: a file with `-merge` or `binary` in an attributes file, committed or not, keeps your side unchanged and is in conflict, as with Git, and so does a binary file. Its text was merged, or got conflict markers, when the rule was not committed or was `binary`; the other cases were refused.
- A fetch, and the fetch inside a pull, with the built-in engine takes no part in references that already are what the server has, as Git does. It locked every one of them: thousands of references took longer than with Git, and a lock file somebody left beside an unchanged branch stopped the fetch.
- A fetch with the built-in engine leaves a symbolic reference below `refs/remotes` as it is, as Git does. A server with a branch called `HEAD` turned `refs/remotes/origin/HEAD` into an ordinary reference.
- A fetch with a `reference-transaction` hook stops, as Git does, when a branch moved after the hook was told about it. The other change was overwritten.
- Fetching something new with the built-in engine from a repository with thousands of branches and tags took longer than with Git: most of the time went into preparing the first question to the server.
- Fetching something new over HTTP with the built-in engine on Linux and macOS no longer waits about 40 ms at each of its two requests to the server for an acknowledgement. A small fetch from a server nearby took twice as long as Git's.
- When a pull with the built-in engine cannot write one remote-tracking branch, because another program holds its lock, it has just moved, or an old branch is in its way, the fetch updates the others and then says which one is left, as Git does. It updated none. A new branch `a/b` beside an old `a` that is only in `packed-refs` is refused before anything is written, in every fetch.
- A fetch with the built-in engine that points `origin/HEAD` at the remote's branch writes the line in its reflog that Git writes.
- On Linux the first repository the built-in engine opens takes about 40 ms less. The system's certificates were read then, although nothing used the network; the first HTTPS connection reads them now, before it is made.
- With the built-in engine on Windows a server gets every `http.extraHeader` of one name, as from Git. It got the last one only.
- When a server refuses the `Authorization` header that `http.extraHeader` sets, the built-in engine says so and sends nothing else. It sent a saved sign-in, or the one in the address, beside that header; Git sends neither.
- A line of `http.extraHeader` that is not a header is refused by the setting's name. The message showed the whole line, which can hold a token. A name without a value is left out, as with Git, and a header the connection makes itself (`User-Agent`, `Host` and others) is refused in capitals or small letters.
- Publishing a branch with the built-in engine keeps a repository configuration that only you can read private, as Git does. Others in your group, or everybody, could read it afterwards.
- One linked worktree whose folder has a name that is not UTF-8 text, or whose registration cannot be read, hid the lists of branches, worktrees and remotes. It is listed now, as locked with the reason, which also says when its folder is missing.
- Deleting a worktree that holds files whose names are not UTF-8 text works as with Git. It stopped halfway, and could not be finished.
- A repository in a folder whose name is not UTF-8 text is refused by name when it is opened. Opened through a link, it seemed to work, and then reads and hooks went to a folder that is not there.
- A `HOME`, `XDG_CONFIG_HOME` or `GIT_CONFIG_GLOBAL` that is not UTF-8 text is refused by name. Your Git configuration was silently not read.
- Abort and Skip of a cherry-pick with the built-in engine can be repeated after a crash or an error between writing the files and saving the index. Every further try was refused ("Entry ... not uptodate"), as with Git. A file changed since then still stops it.
- Abort and Skip of a cherry-pick with the built-in engine work when the commit added a submodule that is checked out (its folder stays, with a notice), when a staged submodule was moved again, and when a submodule in conflict is at another commit. A refusal says after Git's words what to do.
- A cherry-pick that stopped at a commit whose subject is not UTF-8 text is shown as in progress.
- The worktree list notices that the folder of a linked worktree is gone when its path is not UTF-8.
- Taking a side of a conflicted file works while another conflicted file has a name that is not UTF-8.
- Concluding a cherry-pick whose state file cannot be read stops by the file's name. The commit was made with you as its author.
- A commit message with letters that are not UTF-8, kept by Git or left by a hook, is recorded as Git records it (the letters taken for Latin-1), and a picked commit in ISO-8859-1 or windows-1252 is converted. Such letters became replacement characters.
- Aborting a cherry-pick whose `sequencer/abort-safety` cannot be read stops with Git's message and keeps the sequence. It ended the sequence and left the branch where it was.
- Continue and Skip of a cherry-pick with the built-in engine stop, with nothing changed, when a state file they need is damaged (`CHERRY_PICK_HEAD`, `MERGE_MSG`, `sequencer/todo`, `head` or `opts`), and name the file. Continue dropped the commits of a list it could not read and said it was done. Abort goes on wherever Git's does: of these it needs `sequencer/head`, or `CHERRY_PICK_HEAD` for a single commit, and when that is damaged the message says how to end the cherry-pick by hand. Skip goes on over a damaged `CHERRY_PICK_HEAD` where Git can. Continue during a revert of several commits is refused as Git does.
- Continue and Skip of a cherry-pick of several commits that was started on the command line follow its `-x`, `-m`, `--no-edit` and `--strategy=ort`. With any other option that matters to the commits still to pick (`--signoff`, `--edit`, `-X`, `--allow-empty`, `--ff`, `--cleanup` and the like) they stop by its name, with nothing changed. They went on without it. Abort works with all of them.
- A merge, cherry-pick or stash apply sees a merge attribute (`merge`, `-merge`, `conflict-marker-size`) in the user's and the system's attributes file, and in a file with letters that are not UTF-8, and is refused by name. It was merged as if the attribute were not there.
- A conflict in a file whose name is not UTF-8 leaves the index as Git leaves it.
- A commit or stash with an author or committer name that is not UTF-8 text (`author.name`, `GIT_AUTHOR_NAME` and the like) is refused by the setting's name. Another name was recorded instead.
- Deleting, renaming, switching to or fetching into a branch that a rebase (`--update-refs` included) or a bisect is working on, in any worktree, is refused exactly where Git refuses it.
- Hooks run from a `core.hooksPath` with letters that are not UTF-8, and a path the built-in engine cannot follow (`~another-user/hooks`) stops the action by the setting's name. The hooks were passed over without a word.
- A submodule whose path, name or address is not UTF-8 text was cloned into another folder (or from another address) by the built-in engine, which put a replacement character in it. It is refused by name now, before anything is made; the other submodules of the repository work as with Git, and so does the update after a pull as long as that submodule is not in use. The same holds for a submodule's settings in the repository's configuration: an address there that is not UTF-8 counted as not set, was replaced by the one of `.gitmodules`, and that one was contacted. One that belongs to a submodule with `update = none` stays as it is when the submodule is initialized, as with Git.
- Adding a submodule with the built-in engine: when it failed and was taken back, the repository's configuration lost every character that is not UTF-8 (a Latin-1 `user.name`, for example). The file is left byte for byte as it was. An address that was set for that submodule before is there again, too; it stayed replaced.
- When a failed operation of the built-in engine names a setting that another program changed meanwhile, an address, which can hold a password, is left out of the message. Adding a submodule where `.gitmodules` is a symbolic link is refused before anything is cloned: Git cannot stage it either. A configuration file that only its owner can read stays so when the built-in engine writes a setting into it; it became readable by everybody.
- When making a branch, switching to a remote branch or making a worktree fails with the built-in engine, what another program saved in the repository's configuration meanwhile stays; it was put back to the older text. Only the new branch's own settings are taken out, and the message names what is left. A configuration file that only its owner can read stays so there as well.
- A clone with the built-in engine of a repository with names that differ only in capitals (`README.md` and `readme.md`), where `core.ignorecase` is on (the default on Windows and macOS), keeps every one of them in the index. Only one was kept: the others showed as staged deletions, and the next commit would have deleted them for everybody. When such a repository also has a name the engine cannot write, the clone stops and names it.
- Initialize and Update of a submodule whose folder was emptied (by `git submodule deinit`, or by hand) write its files again, as Git does. The built-in engine said it was done and wrote none, so every file of the submodule showed as deleted. The configuration of such a submodule keeps its file mode.
- A stash that the built-in engine cannot make because two file names differ only in capitals says which two, why, that nothing was changed, and what you can do instead.
- A remote whose name is not UTF-8 text counts with the built-in engine when you switch to a branch that only remotes have, or make a worktree from a remote branch: when it has the branch too, the choice is refused as Git refuses it, and a branch that would follow it is refused by name. Another remote was taken without a word. A remote whose fetch rule puts its branches elsewhere counts as well.
- Switching to a branch that only a remote has, with the built-in engine, honours `branch.autoSetupMerge`: with `false` or `inherit` the new branch follows nothing, as with Git. It followed the remote's branch. A negative fetch rule (`fetch = ^refs/heads/x`) counts there and for a new worktree, too: a remote that leaves the branch out no longer makes the choice unclear.
- A submodule on a branch whose name is not UTF-8 text showed no checked-out commit, and one whose repository is in such a folder showed as not initialized. Both are read now.
- Stashing with untracked files with the built-in engine deleted the empty folder of a submodule that is not checked out, which then showed as deleted; the folder stays now, as with Git. And a stash can be made while a submodule has new commits or changed files: those stay in the submodule, and only a submodule's commit that is staged goes into the stash. A submodule that was added or removed, or whose folder is gone, still stops the stash by name with nothing changed.
- A stash can be applied and popped with the built-in engine in a repository that has submodules, as Git does it: the submodule's folder is never touched, and a commit the stash has staged for it is staged again. Every such stash was refused, the one of "Stash and cherry-pick" too.
- Merge, cherry-pick and stash apply with the built-in engine compare the contents of a file as Git does: with the histogram diff, or the one `diff.algorithm` names. Near repeated lines a conflict was laid out differently, was missing or was there without need, and a merge without a conflict could have another text than Git's.
- A cherry-pick, its Skip and its Abort name the files they could not remove or write and left as they are, in the notice where a merge and a switch do. Only a merge and a switch did.
- With the built-in engine, `url.<base>.insteadOf` rules whose result matches a rule again (a mirror below the address it stands for) work as in Git: an address is rewritten once. Before, such a fetch, push or clone was refused. A clone from a `file://` address remembers it as you typed it.
- The conflict markers of an empty file keep their labels (`<<<<<<< HEAD`) with the built-in engine.
- Merge, cherry-pick and stash apply with the built-in engine are refused by name, with nothing changed, when a file has to be merged by a merge driver of your own (`merge.<name>.driver`, named by `merge.default` or an uncommitted `.gitattributes`). They merged the file as text without saying so. A `merge.default` without a value no longer ends the app.
- Merge, cherry-pick and stash apply with the built-in engine: when one side moved many files at once and the other side changed one of them, the merge is refused by name. A conflict was laid out at the file's old name, where Git uses the new one.
- After a commit in a linked worktree with the built-in engine, "Committed 1a2b3c4d · …" names the new commit. It named the commit the main folder is on.
- A merge with the built-in engine that has to leave a file as it is (a file it may not delete, for example) names it in the notice, as a switch and a pull do.
- Merge and stash apply with the built-in engine: files with converted line ends (CRLF) no longer show as modified after a merge or a stash that takes their line-end rule away.
- A diff in a repository with a sparse index (`git sparse-checkout init --sparse-index`) is shown instead of stopping with "cannot be read yet".
- A text file of more than 4 MiB now shows its diff instead of a "cannot be read yet" message, and a file above `core.bigFileThreshold` shows "Binary files differ", as Git prints it.
- The diff of a file whose name Git writes in quotes (a quote mark, a tab, a line feed, a backslash or another control character in it) is shown, with the quoted names Git prints, instead of stopping with "cannot be read yet".
- A repository opened through a link (a junction or symbolic link in its path) shows its branches, worktrees and branch tips like any other, with the real paths Git prints, instead of stopping with "cannot be read yet".
- History and the commit composer no longer stop with "cannot be read yet" when `log.showSignature` is on in the repository's Git settings.
- A new submodule whose first checkout is refused because another program put a file in its folder no longer loses that file: the take-back removes only files the app wrote.
- A merge that cannot make its commit (no name or email set, or a commit date the app cannot read) now changes nothing, as Git does: before, it left the merged files staged with no merge in progress. A cherry-pick with such a date is declined before it writes anything.
- Security: the built-in engine is on libgit2 2.0.0, which has every fix libgit2 1.9.8 made for its advisories of December 2026. A clone or new worktree of a tree with two entries of one name (a link and a folder) is refused instead of being checked out, and a remote whose address has an encoded control character in its user name or password (such as `%00` or a line break) is refused before anything is sent; both say why in plain words. (Git checks out such a tree, and connects with `%00` as the user name.) libgit2's other fixes cover writes and removals through links during a checkout, and pack objects above the size limit.
- Security: on macOS and Linux, a server could end the app with the built-in engine by putting an authentication challenge in an answer that refused nothing (beside a `200`, for example). Such a challenge is ignored now, as in Git.
- Security: with the built-in engine, a proxy that is set and cannot be used is refused by the name of its setting, and nothing is sent. Before, a `remote.<name>.proxy` that could not be read was left out and, on Windows, so was a proxy of a kind Windows does not know (SOCKS, for example): the server was then contacted directly. The proxy is now chosen as Git chooses it: `http.<url>.proxy` with wildcards and the closest address first, `all_proxy`, `no_proxy` also for the settings, and port 1080 when none is given. SOCKS proxies, which Git can use, and the proxy program of `core.gitProxy` are refused.
- Security: on Windows, with the built-in engine, a proxy set for a server on this computer (`localhost`, `127.0.0.1` and the like) is refused by the name of its setting. Windows passed the proxy by and contacted the server directly, without a word; Git uses the proxy. To connect without it, name the host in `no_proxy`.
- With the built-in engine, a push into a local bare repository no longer moves a branch that one of its linked worktrees has checked out (or is rebasing or bisecting): it is rejected, in Git's words. A linked worktree of a bare repository can now be the target of a push, as with Git, for branches that are not checked out.
- With the built-in engine, a push with `submodule.recurse` on is refused by name when the commits to push change a submodule. Git pushes the submodule first; the setting was ignored, so the submodule's commits stayed behind without a word.
- With the built-in engine, a fetch, pull or clone with a user name or address that is not UTF-8 text is refused by the name of the setting; the reflog named the computer's account instead. `committer.name` and `committer.email` count there, as in Git.
- With the built-in engine, a clone into a folder whose real path is not UTF-8 text is refused by name before the server is asked and before anything is made. It ended with a message about a missing folder.
- With the built-in engine, a remote whose name is not UTF-8 text is named in the repository settings as not usable; it was missing from the list without a word.
- With the built-in engine, an account name (`USER` and the like) that is not UTF-8 text is refused by the name of its variable where it is needed, and an SSH agent socket with such a path is used. They counted as not set, and another account name was offered.
- Security: on macOS and Linux, the built-in engine contacted the server directly for an `http://` address behind a proxy, and sent it the proxy's sign-in. The request goes to the proxy now, and the sign-in to the proxy only. A proxy that asks for a sign-in, or shows a certificate the system does not trust, is named in the message.
- Security: with the built-in engine, a setting or variable that forbids an address or names an SSH program, a client certificate or a certificate file, and whose value is not UTF-8 text, is refused by name. It counted as not set, and the connection was made. A word Git does not know (`protocol.allow=nevr`, `http.sslVerify=maybe`) is an error too, as in Git.
- Security: with the built-in engine, a push or a fetch no longer goes to another repository than Git's when an address, a push address, a `url.<base>.insteadOf` or `pushInsteadOf` rule or the remote a branch follows is not UTF-8 text. Such a setting counted as not set, and what was left was used. It is refused by name now, and only when it matters to the operation.
- Security: on Windows, the built-in engine no longer uses the machine's WinHTTP proxy (`netsh winhttp set proxy`) when Git has no proxy set. Git does not use that proxy, and it would have seen the sign-in of an `http://` address.
- Security: with the built-in engine, a saved password or token that is not UTF-8 text is not sent (it was sent with other characters), and an `IdentityFile`, host, user or other name in an SSH configuration that is not UTF-8 text is refused by its name.
- The built-in engine takes the `http.<url>.*` settings for an address as Git does: the closest one counts wherever it is in the file, `*` stands for a part of the host, and an empty `http.extraHeader` drops the headers before it.
- A push with the built-in engine into a local repository that sets `core.hooksPath` is refused only when that folder has a hook a push runs. Any such setting stopped it.
- On macOS and Linux, the built-in engine goes on when a server or a proxy closes a connection it had kept open: what only asks is sent again on a new connection, as Git does. What is pushed is never sent twice.
- On macOS and Linux, a server that stops answering over https is reported as a timeout by the built-in engine, as over http.
- On macOS and Linux, the built-in engine uses the user name and password (or token) with a server that offers a Windows or Kerberos sign-in beside it; before, it could not use such a server. A server or proxy that offers nothing else is refused by name, as that sign-in works on Windows only.
- With the built-in engine, an address, a redirect or a server's message that held `401` or `authentication` no longer asks for a sign-in: the real reason is shown.
- Test connection says that a remote of the other object format (SHA-256 and SHA-1) can't be used, in the words of Git's fetch.
- Clone, Fetch, Pull and Push say in one sentence that the remote repository uses SHA-256 object names, with the built-in engine. A clone from such a folder is refused before anything is made.
- When a `.gitmodules` with a mistake in it stops the status, the built-in engine names the file and the line.
- On Windows, a file changed in the moment the app starts to follow a repository's files is no longer missed by the next refresh, and a repository whose folder can no longer be followed is read again each time you return to the window.
- On Windows, a read-only file that a switch could not replace or remove keeps its read-only attribute (it was left writable).
- Switching to a branch with names that differ only in capitals, on a disk that holds only one of them, leaves the files that Git leaves: the last name in the index's order stays, also between a file, a folder and a link, whatever the number of writers. Each file left out is named.
- Renaming a branch moves the HEAD of each folder that had it after the branch itself is renamed, so a `reference-transaction` hook that refuses that move stops the rename there as it does in Git (the branch renamed, HEAD still on the old name, exit 128); before, the files were written first and the refusal was ignored.
- Submodule update with the built-in engine fails as Git does when the submodule's `post-checkout` hook fails (exit 1, the hook's output, the submodule left moved), and refuses by name when a hook of the submodule refuses the fetch (Git then fetches the commit by its id).
- Fetch with the built-in engine honours `remote.<name>.followRemoteHEAD = warn` and `warn-if-not-<branch>` and the fetch-wide `fetch.followRemoteHEAD`, with Git's hints (`advice.fetchRemoteHEADWarn`) and its "unrecognized followRemoteHEAD value" warning.
- Initialize, Check out recorded, Check out latest, Sync URL and Add submodule work with the built-in engine (they were refused by name until their review ended).
- Stash with the built-in engine converts the files it saves as `git add` does, on several threads, and refuses what `core.safecrlf=true` refuses with Git's words (`LF would be replaced by CRLF in <file>`, then `Cannot save the current worktree state` or `Cannot save the untracked files`); a cancelled stash leaves no lock and nothing staged.
- Taking "ours" or "theirs" for a conflicted file no longer stops under `core.safecrlf=true` on a file with mixed line endings, and no longer hashes the file twice.
- Pull with the built-in engine smudges a racily clean index entry after moving the branch forward, as Git does.
- Renaming a branch tells a `reference-transaction` hook what Git 2.56 tells it: the old name with the id it had, a HEAD update for the checked-out branch, and nothing for the new name.
- A branch name that is not valid in New worktree is refused with Git 2.56's words, including the `advice.refSyntax` hint.
- Staging an embedded repository that has no commit adds Git 2.56's `unable to index file` line to the error.
- Staging an ignored file ends its hint with `git config set advice.addIgnoredFile false`, as Git 2.56 words it.
- With Git 2.56 (the newest) the app's own commit, branch, switch, undo and squash announce their reference updates to a `reference-transaction` hook as Git does: a `preparing` call first, which can refuse the update, and `prepared` and `committed` naming the branch (older Git also listed a HEAD line).
- A clone shows the notice about a leftover temporary folder it could not be sure of (`.sgd-…` without a marker of this app): the clone's own notes had replaced it.
- A clone's reflogs are Git's: `clone: from <address>` for HEAD, the branch and `origin/HEAD`, and none for the remote branches and tags. With no `user.name` the entries are written by the Windows account (its display name and user principal name) as Git for Windows does, not by "unknown" or a made-up address.
- Cloning an empty repository gives the branch its settings (`branch.<name>.remote` and `.merge`) and says "You appear to have cloned an empty repository."; a server whose HEAD names a branch that is not there checks out the branch of your default name (`init.defaultBranch`) when the server has it, and otherwise checks nothing out and says "remote HEAD refers to nonexistent ref, unable to checkout." (Git with protocol 2 would name the server's own unborn branch; the built-in engine speaks protocol 0 and guesses as Git does with such a server.)
- A fetch that cannot write `packed-refs` (another program holds `packed-refs.lock`) lists the references it already wrote and the ones it did not. `packed-refs` also gets Git's peeled line for every reference to an annotated tag, not only for `refs/tags/`.
- A clone of a repository with `.gitattributes` rules (`* text=auto`, `eol=crlf`, `ident`) is faster: the pass that writes the files libgit2 does not convert as Git does runs on several threads (at most 8, never more than the machine has cores), and libgit2 no longer asks Windows for the long name of every file's folder when it looks up its attributes. The files, the index and the notice are the same as before; a new test clones random repositories with Git and with the app and compares every file and every index entry.
- A clone or fetch of a server with branches named `a<b`, `x|y` or `aux` (valid in Git, not as Windows file names), or with both `Main` and `main`, works as in Git: those references are kept in `packed-refs`. One that cannot be kept (its name differs only in capitals from a loose reference that is there already) is named in the notice, never dropped silently.
- A clone of a server with a branch whose name is not text now has `refs/remotes/origin/HEAD` and every tag, as Git's clone does, and downloads the pack once (it was downloaded twice, and a tag on a commit no branch reaches was missing).
- Pull with the built-in engine fetches the branch's remote, names the references the fetch left out beside "Pull completed", and answers up to date, diverged, no tracking information, a missing merge reference, several merge references and a detached HEAD in Git's own sentences.
- Pull with the built-in engine moves a branch forward itself, as `git pull --ff-only` does: the branch, the index and the working folder go to the fetched commit through the same checks and the same file writer as a branch switch. Changed, added and removed files, conversions (`core.autocrlf`, `eol`, `.gitattributes`), executable bits, links and submodule pointers come out as Git writes them; local work the pull does not touch is carried over; a changed file with local changes, an untracked file in the way or a staged change is refused in Git's words ("Your local changes to the following files would be overwritten by merge") with every file and the index as they were (`ORIG_HEAD` is left behind, as Git leaves it). `ORIG_HEAD`, the reflogs (`pull --progress --ff-only --no-rebase: Fast-forward`, and the same action in the fetch's reflog of `origin/<branch>`) and the `reference-transaction`, `post-index-change` and `post-merge` hooks are Git's. Unmerged files, an unfinished merge and an unfinished cherry-pick stop a pull in Git's words, the first two before the fetch. If the branch cannot be moved after the files were, the message says which half is done and a second pull finishes. A branch whose `branch.<name>.mergeoptions` holds anything but `--ff` or `--no-ff` (`--squash`, `--verify-signatures`, `--autostash`, ...), a fetch that would write the checked-out branch, or a branch moved by another program while the fetch ran is declined by name before anything is changed. A pull with nothing to bring writes `ORIG_HEAD` as Git does.
- A fetch with the built-in engine runs the `reference-transaction` hook as Git 2.56 does, with the same sequence of calls (`preparing`, `prepared`, then `committed`, or `aborted`). The Fetch button is `git fetch --atomic`: the pruned and the updated references are one transaction (with the extra calls of `packed-refs` when a pruned reference is packed), a hook that refuses writes no reference and leaves `FETCH_HEAD` empty, and a branch that is not a fast-forward stops it before anything is prepared. The fetch inside a pull is Git's plain `git fetch`: the pruned references are a transaction of their own, then every updated reference is one, a branch that is not a fast-forward is left out while the others are written, and a hook that refuses `prepared` leaves `FETCH_HEAD` complete and the references as they were. With nothing to write one empty transaction is announced. A saved remote's `refs/remotes/<name>/HEAD` is created when it is missing, announced as Git announces it, and follows `remote.<name>.followRemoteHEAD` (`never`, `create`, `always`). A `committed` hook that fails changes nothing. The pull's own moves announce `preparing` (ORIG_HEAD, and HEAD then the branch) as Git 2.56 does.
- Submodule update with the built-in engine moves a populated submodule, and the one inside it, to the commit the superproject records (or to the tip of the remote branch with `update --remote`), as `git submodule update` does: the files go through the same checks and writer as a branch switch, HEAD is detached with Git's reflog line, and a changed file, an untracked file in the way or a staged change is refused with the submodule as it was; the update goes on to the other submodules and ends with exit code 1 as Git does, naming the nested path from the superproject. A hook that refuses the move of HEAD stops the update (exit code 128). A submodule, or one inside it, whose update setting rebases or merges (also when the new `.gitmodules` of a library sets it) is declined by name before anything moves, except where it stays at its recorded commit; one whose new commit is not fetched yet says so. The files of a new submodule (add, initialize) are written the same way, a failed add takes back exactly what it made and a clone's staging folder name is shorter (17 characters less path), which lets three levels of nested submodules be cloned in a path of up to 230 characters on Windows (Git reaches at least 256; beyond 230 the engine still fails there).
- Fetch, pull, push and a clone work on a checkout opened through a junction or a folder link (a fetch there failed with "The file exists" where Git's succeeds): the built-in engine opens the resolved folder.
- Removing a clone's leftover temporary folder never changes anything outside it: a file in it that is also linked from elsewhere keeps its read-only attribute, and only a folder or marker whose whole name is a temporary-folder name is removed. The notice about a folder that only looks like one no longer says an earlier clone left it.
- A push that the server answers with an error (a 500, say) after you signed in shows that answer, not "failed to write final chunk: The parameter is incorrect".
- A server that redirects a clone, fetch, push or connection check to an address that does not end with the one asked for (`.../info/refs?service=...`) is refused at once with Git's sentence ("unable to update url base from redirection"), instead of sending the next requests to wrong addresses.
- An SSH agent that is running but cannot list its keys no longer stops the key file from being tried.
- A tracked file that was touched, or whose line endings or attributes changed, is judged as `git status` judges it: another size is modified without reading it, otherwise it is read through the same conversion Git applies and compared with the index. A file a filter converts, or one whose attributes cannot be read, is named as unread instead of guessed.
- Ignored files are decided by the app's own reader of `.gitignore`, `info/exclude` and the global ignore files (negations, ignored folders, omitted files), so a file inside an ignored folder that is tracked is still seen.
- Files the status could not read never count as "nothing changed" where something is deleted afterwards: Remove submodule, Delete worktree and the stash command say how many files could not be read and why.
- A commit in a character set the engine cannot convert (for example ISO-8859-15) no longer stops the whole History page: it is listed with replacement characters and a note on its subject. Searching the messages still refuses by name.
- `includeIf "hasconfig:remote.*.url:…"` matches as Git matches (`**/` may match no folder, `*` stays inside a path part).
- The first `branch.<name>.merge` value names the upstream, as Git reads it, and an LFS file whose mode changed is shown as modified.
- A failed refresh scan no longer blocks the next one, and an LFS file edited without changing its size or modification time is noticed.
- A worktree added from the app leaves the same files as `git worktree add` (including the empty `refs` folder and the index's cache-tree order). If adding fails, the branch it created is removed as well: a deliberate difference from Git, which leaves it behind.
- Adding a remote or changing its address rewrites the configuration file as Git does, also when the entry is written on its section's header line.
- A clone that was killed or lost to a crash left a hidden `.sgd-…` folder beside its destination. The next clone into the same folder removes it, but only when the app can be certain the folder is its own: the name and a marker file beside it match, and no running clone holds the marker. Folders from earlier versions have no marker; they are left, and the clone's notice names them.
- Cloning a repository whose server has a branch or tag with a name that is not valid text no longer fails: those references are left out, the clone is made, and the notice after "Repository cloned" names them. A fetch says the same after "Fetch completed" (it only showed in the progress before). If the default branch is one of them, no branch is checked out, and the notice says so.
- A sign-in you ticked "Save" for is saved only after the server answered a request that carried it with a success, as Git does. After a 500, a 403 or a lost connection nothing is saved, and the notice says so.
- A server that answers with a redirect to an address ending in `/info/refs` no longer ends the app (clone, fetch, push and Test connection); the operation fails with an error.
- SSH: `IdentityFile key.pub` with the private half only in your SSH agent (the usual way to pick one of several accounts on one host) works again: only the agent key that matches the file is offered, then, unless `IdentitiesOnly yes`, the rest of the agent. If the agent does not hold the key, or the file cannot be read, the message names the file.
- SSH: for an `IdentityFile` that is a key file whose public half is known (the `.pub` beside it), the matching key of your SSH agent is tried first, so a key that has a passphrase and is unlocked in the agent signs in without asking, as OpenSSH does. An agent without the key costs the server nothing.
- A server that takes a Windows account and also a name and password (NTLM) now offers both: the Windows account question has a button, "Use a name and password", and after a refused password you are asked for another one.
- SSH with `IdentitiesOnly yes` and an `IdentityFile` that names a public key (`key.pub`) whose private half only the agent holds no longer offers every key of the agent (another key could sign in as another account): the connection is refused by name, and says to name the private key file or drop `IdentitiesOnly`.
- A sign-in you ask to save is saved only if the server accepted it: a password the server refused is no longer saved over the old one because another saved account got in, and the tick is honoured (or its failure said) when the operation then fails for another reason, such as a refused push.
- A half-typed address (`https://`, `https:///x.git`) is refused with a sentence, and the Clone dialog says so while you type, instead of ending the app.
- The clone's attribute rewrite no longer follows a link: a repository with a link and a folder whose names differ only in capitals could overwrite a file outside the clone or `.git/config`. Files it cannot rewrite safely stay as checked out and are named in the notice.
- A branch name or a refusal text from a server that is not valid UTF-8 no longer ends the app. A reference whose name is not text is left out of a fetch and named in a warning (its name shown with replacement characters), and a refused push always shows the server's reason.
- A status Git could answer for most files no longer refuses everything: a file the built-in engine cannot read exactly (an index entry it does not read, an attribute rule it does not apply, an LFS file it cannot compare) is named in the status row with its reason, and every other row is listed and acts as Git's. The checkout opens even when the whole status is refused: History, branches and the stash list work, and Changes says why.
- An empty repository on any branch name, a file deleted from the index and still on disk, names that differ only in capitals on Windows and macOS, a repository with replace refs or grafts, and commits in Latin-1 or Windows-1252 are read as Git reads them (or refused by name).
- The built-in status reads Git's attribute files exactly (quoted patterns, a leading `!`, a trailing `# note`) with one parsed set per scan: a status with 5,000 changed files took 47 seconds and takes 35 ms.
- Renames in the status and in a commit's files are paired as Git pairs them (same content first, then the same file name, then the best match), with Git's limits, and no longer refused when two files could pair either way.
- `%PROGRAMDATA%\Git\config` is no longer read: Git for Windows ignores it.
- A cherry-pick whose state cannot be read now shows the reason in the status row instead of showing no banner.
- The comparison reads attributes exactly as Git does, for every attributes file: quoted patterns (`"my file.txt" -diff`) are understood, lines Git ignores (a leading `!`, a trailing `# note`) are ignored, `!diff` in a repository file stops the same attribute from your `core.attributesFile`, and the XDG attributes file is not read when `core.attributesFile` is set. A user attributes file with `* text=auto` no longer stops unstaged and untracked comparisons.
- A commit's comparison in a linked worktree uses that worktree's `.gitattributes`, not the main checkout's. Links and submodules get no diff attributes, as in Git.
- A submodule that moved without changing is shown as a rename, and `diff.submodule=log` no longer stops a submodule's comparison. Export patch declines where a multi-pack index could make Git print a longer object id.
- The diff of a file that an antivirus scan or an editor holds for a moment is read again for up to one second (the longest hold measured with Windows Defender on was 113 ms) before it says the file is in use; it used to give up after 120 ms.
- A long repository, worktree or branch list in the title bar opens on the current one, whole and only as far down as needed. It could open scrolled with the current branch cut off at the top and the first branches hidden.
- The repository, worktree and branch lists of the title bar keep a row's buttons while the pointer goes to them. The row under the pointer is highlighted, as in a menu, and keeps its buttons until the pointer enters another row, the arrows move on or the list closes; a click on a button never chooses the row. The row's tooltip no longer stays over its buttons.
- With the built-in engine, a switch, a pull, a stash or a submodule update that takes away the line-end rule the files were written by no longer shows unchanged files as modified, also files whose time changed or that were copied back.
- On Linux and macOS a conflicted file is no longer listed a second time as an untracked file, and an unchanged Git LFS pointer file that is not downloaded is no longer shown as modified after its time changed.
- A file or link that becomes a submodule in the commit you switch to, pull, merge or cherry-pick is replaced by the submodule's empty folder, as Git does. Before, the old file stayed. One you edited meanwhile stays and is named.
- With the built-in engine and `core.checkstat=minimal` or `core.trustctime=false`, staging or committing one file could hide an edit of another that kept its size and time from later statuses.
- Concluding a merge whose `MERGE_HEAD` has a line that is not a commit's id is refused with Git's words (`Corrupt MERGE_HEAD file`), and one that has a shortened id by name, before anything changes. Before, such a line was left out, and the merge could be committed without that parent.
- Staging a folder that holds another repository with SHA-256 object names is refused with Git's words (`cannot add a submodule of a different hash algorithm`). One that keeps its references in a reftable is staged as Git stages it. Before, staging such a folder reported success, and a file inside it was staged as if the folder were an ordinary one. Submodule commands and a push into a local folder also name the format, and say so before anything is written.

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
