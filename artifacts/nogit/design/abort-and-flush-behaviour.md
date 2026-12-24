# What Git does: flush settings, the options of a started cherry-pick, aborting a cherry-pick or a merge

Everything here was seen by running Git 2.56.1 on Linux in disposable repositories: exit codes, output, files before and
after, and `strace` for flushes and for the order in which files change. Nothing was run on Windows or macOS. Where the
text says "not run", it is open.

## 1. Which files are flushed

### 1.1 Method

One small repository per value, set with `git config`. `add`, `commit`, `repack -ad`, `commit-graph write --reachable` and
`pack-refs --all` were traced, and each flushed file was put in one of these kinds:

| Kind | Files |
|---|---|
| loose | loose objects |
| pack | `.pack` |
| pack-metadata | `.idx`, `.rev` |
| commit-graph | the commit-graph |
| index | the index |
| reference | branch files, `packed-refs`, `HEAD`, `ORIG_HEAD` |

Reflogs were never flushed. Without any setting: pack, pack-metadata, commit-graph ("the default" below).

### 1.2 `core.fsync`: the words

Each alone; flushed is the default plus:

| Value | Added |
|---|---|
| `loose-object`, `objects` | loose |
| `index` | index |
| `reference` | reference |
| `pack`, `pack-metadata`, `commit-graph`, `derived-metadata` | nothing (in the default already) |
| `committed` | loose, reference |
| `added` | loose, reference, index |
| `all` | everything |
| `none` | nothing is flushed, the default neither |
| empty | nothing: the default |
| `default` | not a word: warning, the default |

### 1.3 `core.fsync`: lists, minus, short forms

| Value | Flushed | Said |
|---|---|---|
| `loose-object,index` | default, loose, index | |
| `-pack` | commit-graph only (pack-metadata goes too) | |
| `-derived-metadata` | pack | |
| `-all` | nothing | |
| `-all,index` and `index,-all` | index | |
| `index,-index` and `-index,all`, `all,-index` | the named kinds stay: what is asked for wins over what is taken away, in any order | |
| `objects,-loose-object` | default and loose | |
| `index,none` | index only | |
| `none,index` | default and index | warning: unknown component 'none' |
| `none,none` | nothing | warning: unknown component 'none' (once) |
| `i`, `in`, `ref`, `loose`, `al` | as `index`, `reference`, `loose-object`, `all`: a beginning is enough | |
| `p` | default; the beginning fits `pack` and `pack-metadata` | |
| `c`, `commit` | as `committed` (the beginning fits `commit-graph` too) | |
| `pack-` | default | |
| `LOOSE-OBJECT` | default | warning: capitals count |
| `bogus`, `+index`, `no`, `-none`, `-default` | default | warning: ignoring unknown core.fsync component '...' (without the minus) |
| `bogus,index`, `index,bogus` | default and index | the same warning for `bogus` |
| `index,` and `,index` | default and index | |
| ` loose-object , index ` | default | two warnings: a blank before the comma belongs to the word |
| `index<tab>pack`, `loose-object index`, `loose-object;index` | default | warning: one unknown word |
| `-` and `-,index` | default (`index` is not taken) | warning: invalid value for variable core.fsync; exit 0 |
| no value (`fsync` alone on its line) | | exit 128: missing value for 'core.fsync', in every command tried |

Several `core.fsync` lines: only the last counts, and it starts from the default again (`all` then `index`: default and index;
`index` then `none`: nothing; `index` then `bogus`: default).

### 1.4 `core.fsyncMethod`

| Value | With the default kinds | With `core.fsync=all` |
|---|---|---|
| `fsync`, or not set | `fsync` | `fsync` |
| `writeout-only` | `sync_file_range` | `sync_file_range` for every kind |
| `batch` | as `fsync` | loose objects of `add` and the trees of `commit`: see 1.6; everything else `fsync` |
| `FSYNC`, `bogus`, empty | as not set | warning: ignoring unknown core.fsyncMethod value '...' |
| `batch`, then a line with `bogus` | | stays `batch`, with the warning |
| `batch`, then a line with `fsync` | | `fsync` |
| no value | | exit 128: missing value for 'core.fsyncmethod' |

### 1.5 `core.fsyncObjectFiles`

Every use warns that it is deprecated.

- `true`, `yes`, `1`, and the name without a value (exit 0; what is flushed was not traced for this one): loose objects are flushed too.
- `false`, `0`, empty: no change.
- `bogus`, `maybe`: exit 128, bad boolean config value.
- With `core.fsync`, in either order, both count: `index` and `true` give default, index, loose; `none` and `true` give loose only;
  `loose-object` and `false` still flush loose objects.

**Git for Windows** has this setting on when it is not set ("now sets `core.fsyncObjectFiles = true` by default", its release notes for
2.14.2). So it flushes loose objects with every value of `core.fsync`, `none` too: seen with 2.56.1.windows.2 in 178 values, whose
other parts are those of the tables above. What it does with `false` is not known; `the_older_setting_is_added_to_core_fsync` prints
that on Windows. Until then the engine takes `false` for "what `core.fsync` says", and with nothing else set it flushes each object.

### 1.6 The order that can be seen (core.fsync=all)

| | `fsync` | `batch` |
|---|---|---|
| `add` of three files | each object, index, index in place | objects written out, one new file under `objects/` flushed, index, index in place |
| `commit` | trees, index, index in place, commit object, reference, branch in place | trees written out, one flush, index, index in place, commit object by its own `fsync`, reference, branch in place |
| `stash push` | objects between flushes of the index, reference, `refs/stash` in place, index in place, `ORIG_HEAD` in place | trees and files in batches, the commits by their own `fsync`, then the same |

So no index and no reference is put in place before the objects it names are flushed.

## 2. `.git/sequencer/opts` of a started cherry-pick

`git cherry-pick <options> A B C`, where A stops at a conflict. (The rows with `-n`, `-S` and the combination of all options were run
by the merge lane, with a stand-in for the signing program.)

### 2.1 What is written

The file exists only when an option differs from the plain call. It is a configuration file with one section, `[options]`, and a tab
before each name.

| Option | Line |
|---|---|
| `-n` | `no-commit = true` |
| `-e` / `--no-edit` | `edit = true` / `edit = false` |
| `--allow-empty` | `allow-empty = true` |
| `--allow-empty-message` | `allow-empty-message = true` |
| `--empty=drop` | `drop-redundant-commits = true` |
| `--empty=keep`, `--keep-redundant-commits` | `allow-empty = true` and `keep-redundant-commits = true` |
| `--empty=stop` | no file |
| `-s` | `signoff = true` |
| `-x` (also twice) | `record-origin = true` |
| `--ff` | `allow-ff = true` (with `-s`, `-x` or `-e`: exit 128, nothing is started) |
| `-m 2` | `mainline = 2` |
| `--strategy=ort`, `recursive`, `resolve` | `strategy = ` and the name as given |
| `-S`, or `commit.gpgSign` | `gpg-sign = ` (empty); `-Skey`: `gpg-sign = key` |
| `--no-gpg-sign` | no file |
| `-Xone -Xtwo` | one `strategy-option = ` line each, in their order |
| `--rerere-autoupdate` / `--no-` | `allow-rerere-auto = true` / `false` |
| `--cleanup=<mode>` | `default-msg-cleanup = <mode>`; `default` is written as `strip` |

Order in the file, as far as the combinations show it: no-commit, edit, allow-empty, allow-empty-message, drop- or keep-redundant-commits,
signoff, record-origin, allow-ff, mainline, strategy, gpg-sign, strategy-option, allow-rerere-auto, default-msg-cleanup. (`allow-ff` never stands
beside signoff, record-origin or `edit = true`: it follows allow-empty and drop-redundant-commits and comes before mainline.)

### 2.2 What Continue makes of it

The conflict is resolved and staged, then `git cherry-pick --continue`. The first commit is the resolved one, the others follow.

| Started with | Commits |
|---|---|
| `-x` | all with the "cherry picked from" line |
| `-s` | all with one Signed-off-by |
| `-x -s` | both lines, the origin first |
| `-e` | the editor opens for all |
| `--no-edit`, `--ff`, `--cleanup=verbatim`, `-Xours` | as a plain one (messages of one line, nothing where the options could matter) |

The file changed by hand between the stop and Continue:

| Content | Result |
|---|---|
| empty, or only `[options]` | goes on as a plain one |
| `record-origin = yes`, `Record-Origin = true` | the line is added to the picks after the resolved one, not to that one: its message was written when it stopped |
| `signoff = true`, then `signoff = false` | the last counts |
| `mainline = 0` | goes on |
| `strategy-option = nonsense` | goes on |
| `no-commit = true` | the resolved one is committed, the others are only staged; the sequence is over, `MERGE_MSG` stays |
| `strategy = nothing` | the resolved one is committed, the next stops: 'merge-nothing' is not a git command |
| a line that is no setting, a name without a value (`record-origin`, `gpg-sign`), an unknown name, another section, `maybe` for a yes or no, `x` for the mainline, an unknown cleanup mode | exit 128, no commit, index and files unchanged, the sequence stays |

`--skip` reads the file too: with `record-origin`, `signoff` or `edit` set, the picks after the skipped one have it.

## 3. `git cherry-pick --abort`

"One": `cherry-pick A` that stopped; the state is `CHERRY_PICK_HEAD`, `MERGE_MSG`, `AUTO_MERGE`. "Several": A was picked, B stopped, C is
left; the folder `sequencer` with `head`, `abort-safety`, `todo` is there too. HEAD goes back to before B for "one", to before A for "several".

### 3.1 Files

The same for one and several, but for the last line of a refusal (3.3).

| Before the abort | Result |
|---|---|
| nothing touched; the file in conflict edited, or staged | back as before |
| a file the pick changed: edited and staged | back as before, the edit is lost |
| a file the pick changed: edited, not staged | exit 128, nothing changed: `Entry 'x' not uptodate. Cannot merge.` |
| the file in conflict staged, then edited again | the same refusal |
| a file the pick did not touch: edited | goes back, the edit stays |

### 3.2 State files

| Before the abort | One | Several |
|---|---|---|
| `CHERRY_PICK_HEAD` missing | exit 128: no cherry-pick or revert in progress | goes back |
| `CHERRY_PICK_HEAD` empty or no id | the same refusal | goes back; the broken file stays |
| `MERGE_MSG` missing | goes back | goes back |
| `git reset --hard` before | exit 128: none in progress | goes back to before A |
| `todo` missing, empty, rubbish, with blank lines, or a revert's | | goes back |
| `opts` empty or rubbish | | goes back |
| `head` missing | | exit 0: only B is taken back, A stays, and `sequencer` stays without `head` |
| `head` empty | | exit 128, nothing changed: unexpected end of file |
| `head` with no id, or text after the id | | exit 128, nothing changed: ... is corrupt |
| `head` without a line end | | goes back |
| `head` names a commit that is not there | | exit 128, nothing changed: Could not parse object |
| `head` names another commit | | goes to that commit |
| `abort-safety` missing, or names another commit than HEAD | | exit 0, "You seem to have moved HEAD. Not rewinding, check your HEAD!": files, HEAD, index, `CHERRY_PICK_HEAD`, `MERGE_MSG` stay, `sequencer` goes |
| `abort-safety` empty or no id | | exit 128, nothing changed: could not parse |
| `abort-safety` with text after the id | | goes back |
| resolved and committed by hand | exit 128: none in progress | the "moved HEAD" answer |
| HEAD's branch set to its parent | goes to that commit | the "moved HEAD" answer |
| a sequence with `-n` (no `CHERRY_PICK_HEAD`) | | goes back |

### 3.3 Words, locks, traces

- Refusals of several end with an additional `fatal: cherry-pick failed`; those of one do not, but for "none in progress". (Unreadable `abort-safety`: without that line.)
- `index.lock` there: exit 128, nothing changed.
- `HEAD.lock` or the branch's lock there: files and index go back all the same. One: exit 1, the state files are gone. Several: exit 128, the branch did not
  move, `CHERRY_PICK_HEAD`, `MERGE_MSG` and `AUTO_MERGE` are gone, `sequencer` stays.
- HEAD's log gets `reset: moving to <full id>`, also when HEAD stays where it is; the branch's log only when it moves. `ORIG_HEAD` is the old HEAD.
- Hooks: `post-index-change 1 0`, and `reference-transaction` for `ORIG_HEAD`, the branch, `CHERRY_PICK_HEAD`, `AUTO_MERGE`. No others.
- Order on the disk: files, index, `ORIG_HEAD`, logs, branch, `CHERRY_PICK_HEAD`, `AUTO_MERGE`, `MERGE_MSG`, `sequencer`. A kill in between was not run.

## 4. `git merge --abort`

A merge with one conflict in a file, one file changed here and deleted there, and clean changes: a file changed, two added, one deleted. The
state is `MERGE_HEAD`, `MERGE_MSG`, `MERGE_MODE`, `AUTO_MERGE`, `ORIG_HEAD`; only `ORIG_HEAD` is left.

### 4.1 Files

| The file | edited | edited and staged | staged, edited again | deleted, staged or not | a folder with a file in its place |
|---|---|---|---|---|---|
| in conflict | back, edit lost | back, edit lost | refused | back | refused (untracked files in it) |
| changed by the merge | refused | back, edit lost | refused | back | refused (not uptodate) |
| added by the merge | refused | gone, edit lost | refused | gone | refused (untracked files in it) |
| changed only on our side | stays edited | back, edit lost | refused | not staged: stays deleted; staged: back | the folder stays, goes on |

Changed here and deleted there: edited, or removed and staged, it comes back as ours. A new file staged during the merge is deleted; staged and then edited:
refused. An untracked file elsewhere stays.

A file the merge deleted: made again untracked (also with its old content), refused (`Untracked working tree file ... would be overwritten by
merge`); made again and staged, back; a folder with an untracked file in its place, refused; an empty folder, back.

Only the mode changed: in conflict, back; changed only on our side, the changed mode stays; changed by the merge, refused. A file changed by the merge whose
time alone is another: refused, though its content is the merge's. (`git status` was not run before.)

Every refusal: exit 128, nothing changed, one path named, then `fatal: Could not reset index file to revision 'HEAD'.`

### 4.2 State files

| Before the abort | Result |
|---|---|
| `MERGE_HEAD` missing; committed, or `git reset --hard` before | exit 128, nothing changed: There is no merge to abort (MERGE_HEAD missing) |
| `MERGE_HEAD` empty or rubbish | goes back |
| `MERGE_MSG`, `MERGE_MODE` or `AUTO_MERGE` missing | goes back |
| `MERGE_RR`, `SQUASH_MSG` there | they go |
| `CHERRY_PICK_HEAD`, `REVERT_HEAD` there | with an id they go, with rubbish they stay |
| a merge with `--no-commit` that had no conflict | goes back |

### 4.3 HEAD moved

- The branch set to a new commit of the same tree: goes back to that commit's files; the branch is not moved.
- HEAD pointed at the other branch: files and index become that branch's.
- HEAD detached at the same commit: goes back, stays detached.

### 4.4 `--autostash`

| Case | Result |
|---|---|
| a file edited before the merge | the edit is back, `Applied autostash.` |
| a file edited and staged before | the edit is back, not staged |
| a new file staged before | back, and staged |
| the same file edited during the merge | exit 0, the later edit stays; "could not apply autostash; your changes are safe in the stash": one stash, `autostash` |
| the same file edited and staged during the merge | the later edit is lost, the first is back |
| the abort is refused (a file, or `index.lock`) | exit 128, and `MERGE_AUTOSTASH` is gone: no stash in the list. The changes are then in no file and no list |
| `MERGE_AUTOSTASH` empty or rubbish | goes back without a word, the broken file stays, the changes are not put back |
| it names a commit that is no stash | goes back; "is not a stash-like commit"; the file goes |
| it is missing | goes back without a word |

After an autostash that was applied, `AUTO_MERGE` is there.

### 4.5 Locks, traces

- `index.lock`: exit 128, nothing changed. `HEAD.lock` or the branch's lock: exit 1, but files, index and state files are done.
  `ORIG_HEAD.lock`: an error is shown, exit 0, all done.
- HEAD's log gets `reset: moving to HEAD`; the branch's log nothing.
- Hooks: `post-index-change 1 0` and `reference-transaction` (`MERGE_AUTOSTASH` first when there is one, `ORIG_HEAD`, the branch, `AUTO_MERGE`).
- Order on the disk: `MERGE_AUTOSTASH` away, files, index, HEAD's log, `AUTO_MERGE`, `MERGE_HEAD`, `MERGE_MSG`, `MERGE_MODE`, then the autostash's
  files. A kill in between was not run.

## 5. Not run

Submodules, linked worktrees, SHA-256 repositories, reftable, sparse checkouts, filters and line ends, `core.fileMode=false`, files that cannot be deleted,
Windows and macOS. For some of these there are twins against Git (native_abort.rs, t5d_pick.rs).
