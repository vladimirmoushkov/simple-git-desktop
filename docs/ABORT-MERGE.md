# Aborting a merge

`Git::abort_merge` does what `git merge --abort` does without starting Git. `Git::count_lost_with_merge` says before it which files would lose something. Both are in `crates/sgd_core/src/native_write/abort.rs`; the step that takes files and index back (`go_back`) also serves the Abort and Skip of a cherry-pick. The twin tests are in `crates/sgd_core/tests/native_abort.rs`.

## What Git does

Measured with Git 2.56.1. It takes the stash out of `MERGE_AUTOSTASH`, runs `git reset --merge HEAD`, and applies the stash.

| State | Result |
|---|---|
| Conflict, resolved or not; a clean merge not committed yet | file and index as HEAD |
| Changed before or after, not staged, not touched by the merge | stays |
| Staged, and the file is what the index has | back to HEAD, or deleted if HEAD has none, without a word |
| Merged or staged, then edited again; `git add -N` | `Entry 'x' not uptodate. Cannot merge.`, exit 128, nothing changed |
| Untracked file where one of HEAD's comes back | `Untracked working tree file 'x' would be overwritten by merge.`, nothing changed; an ignored one is overwritten |
| Folder with files where a file in conflict was | `Updating 'x' would lose untracked files in it`, nothing changed |
| Untracked file `x` where the folder of a file in conflict `x/y` was | `x` is deleted without a word, and `x/y` comes back |
| Added by the merge; the extra names of a rename or `x~HEAD` | removed; a folder with other files in it stays |
| Submodule | its folder is never touched; one that the merge added stays as an untracked folder, with a warning |
| Changes that `--autostash` put aside | applied without the index; if that fails, they become the stash `autostash` |
| Detached HEAD | works, without a reflog line |
| No `MERGE_HEAD`, also after `merge --squash` | `There is no merge to abort (MERGE_HEAD missing).`, exit 128 |

Git loses work without a word in five places: files that `git add -A` staged along with a resolution, the resolution itself, an ignored file in the way, an untracked file in the place of the folder of a file in conflict, and the autostash when the reset after it is refused.

## What the engine does

1. Under the repository's write lock: `MERGE_HEAD` is there, `MERGE_AUTOSTASH` (if any) names a stash that can be read, `HEAD.lock` and `index.lock` are taken.
2. The files in conflict are taken over as they are, what would be lost is counted again, and the whole move is proved. A file saved before the count is counted, and one saved after it is not what was taken over, so the proof refuses. Up to here nothing has changed.
3. The files, with a record of what was written, then the index.
4. `ORIG_HEAD` and HEAD's reflog.
5. The state files, `MERGE_HEAD` last. A stop before that is finished by another abort.
6. The autostash is applied, or goes to the stash list. Only then `MERGE_AUTOSTASH` goes. This follows step 5 because a repeated abort would take the new files that the stash brought back for the merge's. After a stop here, the next commit brings the changes back, or the next switch of branches puts the stash in the list.

## Differences from Git

- **An ignored file in the way is refused by name.** Git overwrites it.
- **An untracked file in the place of the folder of a file in conflict is refused by name.** Git deletes it. (Where the merge took the folder away without a conflict, Git refuses, too.)
- **`MERGE_AUTOSTASH` stays until its changes are back or in the stash list.**
- **An abort that stopped halfway can be repeated.** Git refuses a file that already is as HEAD has it. The engine accepts it when its own record says that it wrote the file, and the content and the kind (file, executable, link) are HEAD's. Without the record it refuses like Git: such a file can also be the person's own doing, over a staged version that would be lost.
- **After Git's words a refusal says what to do.**
- **Files that lose something are named first, and the abort refuses when there are others by the time it runs.** The paths are compared, not their number. The app also refuses when HEAD, the branch, the merge, what is staged or a file in conflict is no longer what was counted (`abort_merge_as_seen`), and asks again.
- **A staged file below a file in conflict is named, and the abort goes on.** An example is `a.txt/b` in the index while `a.txt` is in conflict. Git refuses the abort when `a.txt/b` is not in the folder as it was staged ("Entry 'a.txt/b' not uptodate"). The engine names `a.txt/b` among the files that would be lost, and ends at HEAD. The app stages no such file. The abort of a cherry-pick and Skip do the same.

Refused by name, with nothing changed: a sparse checkout where a link stands in the place of a folder outside, a `reference-transaction` hook, a name in the index that is not UTF-8 text (among the files in conflict or staged; for one that another program staged, the refusal says to unstage it there, which keeps the file), an autostash that cannot be read, a branch without a commit, SHA-256 and reftable repositories.

## What counts as lost

- A file in conflict that is neither what the merge left (`AUTO_MERGE`) nor what HEAD has.
- A staged file that is neither what the merge staged nor what HEAD has.

What a file in conflict holds goes into the object store before the file is replaced, as `git add` would store it. A file that is still what the merge left has nothing of the person's in it: its object is there from the merge, and does not get a new time. (Git stores nothing in an abort.)

Content is compared as `git add` would read it, so converted line ends are no difference. A deleted file and a submodule do not count: the file is in HEAD, and the folder is not touched. A file that was edited after it was staged is not in the count either, because it stops the abort.

`AUTO_MERGE` can have been replaced from outside. It is not used when it cannot be read, when it was written more than 10 seconds before or after `MERGE_HEAD`, or when it has no entry for a file in conflict. Then every file in conflict and every staged file that is not HEAD's counts. What stays open: an `AUTO_MERGE` that another program writes within those 10 seconds, with an entry for every file in conflict, is believed. A file that equals it is then not counted.

## `git merge --abort`

It does not look at what was confirmed, so the app never runs it.
