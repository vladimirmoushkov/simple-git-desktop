# What Git does: core.sharedRepository

Seen by running Git 2.56.1 on Linux in disposable repositories. "umask" is that of the call. Nothing was run with a second user; a
change of the mode that the system refuses was made with a library that lets `chmod` and `fchmod` fail for chosen files.

## 1. The value

| Value | Meaning |
|---|---|
| not set, `umask`, `false`, `no`, `0`, empty | the umask decides |
| `group`, `true`, `yes`, `1`, the name without a value | group |
| `all`, `world`, `everybody`, `2` | everybody |
| an octal number with read and write for the owner: `0660`, `660`, `0640`, `0600`, `0666`, `0755`, `0777`, `02770` | this mode; the bits for running a file count for nothing |
| an octal number without them: `3`, `0400`, `0440`, `0460` | exit 128: problem with core.sharedRepository filemode value (0400). The owner of files must always have read and write permissions. |
| anything else: `bogus`, `GROUP`, `08`, `0o660` | exit 128: bad boolean config value |
| `-1` | as `0666` |

## 2. The modes

| | umask 022 / 027 / 077, not set | group | everybody | `0660` | `0640` | `0600` | `0666` |
|---|---|---|---|---|---|---|---|
| index, branch, `HEAD`, `ORIG_HEAD`, `packed-refs`, a new log, `MERGE_MSG` of a cherry-pick, `AUTO_MERGE`, `CHERRY_PICK_HEAD`, a reftable's tables and list | 644 / 640 / 600 | 664 / 660 / 660 | 664 | 660 | 640 | 600 | 666 |
| object, `.pack`, `.idx`, `.rev` | 444 / 440 / 400 | 444 / 440 / 440 | 444 | 440 | 440 | 400 | 444 |
| folder below `objects`, `refs` and `logs` | 755 / 750 / 700 | 2775 / 2770 / 2770 | 2775 | 2770 | 2750 | 700 | 2777 |

- `group` and "everybody" add to what the umask gives. An octal number takes the place of it: `0660` also takes away.
- A file that nobody may write (an object) gets no right to write.
- A folder can be entered by whom may read it, and has the set-group-ID bit unless it is for its owner alone.
- A log that is there already gets its mode when a line is added.
- Mode of the umask, whatever the setting: `MERGE_HEAD`, `MERGE_MODE`, `MERGE_MSG` and `SQUASH_MSG` of a merge, `FETCH_HEAD`; the folder `sequencer`
  and `abort-safety` in it (`todo`, `head` and `opts` have the setting's); `locked` of a worktree and `gitdir` after `worktree move`.
- The repository of a submodule in `.git/modules` follows its own configuration, not that of the project around it.
- A renamed branch's log is the old file: it keeps its mode, and the setting adds to it.
- Not touched: `config` when a setting is written, `COMMIT_EDITMSG`, a hook, the files of the working folder. In an added worktree: the `.git` file,
  `commondir` and `gitdir` have the mode of the umask; `HEAD`, `ORIG_HEAD`, `index`, `logs` and `refs` that of the setting; the new
  working folder itself has it too (umask 022 and `0660`: 2770), the folder in `.git/worktrees` keeps its mode with the set-group-ID bit added (2755).
- The locks (`index.lock`, `HEAD.lock`, `main.lock`, `packed-refs.lock`) have the mode before anything is written into them.

## 3. When the system refuses the mode

| File | Result |
|---|---|
| a lock of the index, of `HEAD` or of a branch | exit 128, or 1 for `stash`: cannot fix permission bits on ...; nothing is changed by that step |
| an object | exit 128: unable to create temporary file |
| the folder for a new branch or its log | exit 128: unable to create directory |
| a log that is there already | nothing is said, exit 0, the line is added |
| `ORIG_HEAD`, or `packed-refs` in a commit or a switch | the error is shown, exit 0 |

A mode that is right already is not set again.

## 4. New repositories

- `git init` with the setting in the global file: every file and folder in `.git` has the mode, `.git` itself too (2770); the working folder has that of the
  umask (755). `config` gets `sharedrepository = 0660` (as an octal number; `group` as 1, everybody as 2) and `[receive] denyNonFastforwards = true`.
- `git init --shared=group`: the same with 2775 and 664.
- `git clone` with the setting in the global file: as `init`, with logs, index, `packed-refs` and packs. The files of the working folder have the mode of
  the umask.

## 5. Not run

A second user, access control lists, SHA-256 repositories, `git lfs`, Windows and macOS.
