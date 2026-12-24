# Hooks named in the configuration: what Git 2.56.1 does

Every line was run on Linux with `git version 2.56.1` (printed by each script; each stops at another version), in
disposable repositories with their own HOME and configuration files. "Doc" marks what only the documentation says
(`git-hook`, `githooks`, `config/hook` of 2.56.1). Git's C source was not opened. "File" is a hook file of the hooks folder.

## Which hooks count

| Setting | What the run showed |
|---|---|
| `hook.a.event = pre-commit` and `hook.a.command = ...` | runs at `git commit`; section and key in any case, the name and the event exactly as written (`A` is not `a`; `Pre-Commit` and `"pre-commit "` start nothing) |
| Name | dots are allowed (`hook.a.b.c`), the empty name too (`[hook ""]`); `[hook]` without a name is nothing |
| Several `event` lines | one hook for several events; the same event twice runs it once |
| `event =` | takes back the events before it, those of an earlier level too; later lines count again |
| Several `command` lines | the last one |
| `command =` | the hook counts, Git cannot start it, the commit fails (1) |
| `command = "  "` | runs, succeeds |
| `enabled` | `false`, `0`, `off`, empty: off. The last usable value counts; a value that is neither yes nor no changes nothing |
| `hook.pre-commit.enabled = false` | no hook of the configuration runs for the event. **The file still runs**, although the documentation says that no hook fires |
| Unknown event | starts nothing (but see below when it has no command) |

**Settings that stop Git (exit 128) at any hook lookup, whatever the event.** `git add`, `commit`, `fetch`, `push`, `merge`,
`cherry-pick`, `stash push` and `drop`, `branch <new>`, `worktree add`, `tag` and `reset` were run with one of them and all ended so (`git add` with
nothing to stage, `status` and `log` do not look for a hook and work). `cherry-pick` left
a new file behind:

- a hook with an event and no command, unless the hook itself is off (then a warning). `hook.<event>.enabled = false` does not help;
- an `event` that is not empty for a hook with the name of one of the 28 events of githooks(5) (each was run), also when it is off or emptied later;
- any `hook.<name>.<key>` without a value (`command`, `event`, `enabled`, `parallel`, `jobs`, an unknown key). `[hook] jobs` without a value is fine.

A name that equals its own unknown event is only a warning.

## Levels and order

- System, global, local, worktree (`extensions.worktreeConfig`), `-c`, `GIT_CONFIG_COUNT`, and `include.path` (also a file in the
  work tree) were each run. All levels add up: one commit ran system, global, local, worktree, `-c`, file, in this order.
- The place of a hook is its **last** line for that event: `b`, `a`, `b` runs `a`, then `b`. The command's place does not matter.
- The file runs last.
- A lower level cannot remove a hook of an upper one, but `enabled = false`, `event =` or another `command` for the same name work.
- The configuration is read once: a `pre-commit` hook that changed the command of a `commit-msg` hook had no effect on the same commit.
- A hook in the configuration of one worktree runs only there.

## Running

| Topic | What the run showed |
|---|---|
| One fails | the others and the file **still run**, for `pre-commit`, `pre-push`, `post-commit` and `reference-transaction`; then the operation is refused. Exit 1 from `commit` whatever the hook's code (7 was run) |
| `post-commit` fails | the commit stays, exit 0 |
| Exit codes | several that fail are joined bit by bit (3 and 5 give 7); one that cannot be started counts as 1, a signal as 128 and its number. `commit` ends with 1 all the same, `restore --staged` with the code of `post-checkout` |
| `reference-transaction` refuses `prepared` | all hooks see `prepared`, then all see `aborted`; exit 128 |
| Command line | a shell reads it when it has something for a shell (`~`, quotes, spaces, `;`, a pipe): `~/s.sh`, `"$HOME/with space.sh" x` work, `~/with space.sh` does not. The arguments of the event come after the text, so with `a; b` only `b` gets them. The characters that make it a shell's: `| & ; < > ( ) $ backquote \ " '`, space, tab, line break, `* ? [ # ~ = %`; not `! { } ^ ,`. `$0` is the command's text |
| A plain word | is looked for in PATH and started without a shell (`s.sh`: "cannot run"); with a `/` it is relative to the folder hooks run in. It must be executable; without a `#!` line it still runs. An empty or `.` entry of PATH finds a file of the work tree |
| `%(prefix)/`, `:(optional)` | mean nothing here (a syntax error of the shell) |
| Folder | the top of the work tree, also when Git was started below it |
| Arguments | those of the file: none for `pre-commit`; the message file for `commit-msg`; `<remote> <address>` for `pre-push`; the state for `reference-transaction`; `amend` for `post-rewrite` |
| Standard input | each hook gets **all of it**, the file too (`pre-push`, `reference-transaction`, `post-rewrite` with two hooks); empty and no terminal for the others. A `pre-push` hook that does not read is no error |
| Environment | as for the file: `GIT_INDEX_FILE` for the commit hooks, `GIT_PREFIX`, `GIT_EDITOR`; in a linked worktree `GIT_DIR`. No variable tells a hook its name or its event |
| Output | goes to standard error. `pre-push` keeps its standard output, unless it runs side by side |
| `commit-msg` | a second hook reads what the first has written, and that is what is committed |
| `--no-verify` | `commit -n` leaves out `pre-commit` and `commit-msg`, not `prepare-commit-msg` and `post-commit`; `push --no-verify` leaves out `pre-push` |
| `core.hooksPath` | changes where the file is looked for (also to nothing), and nothing for hooks of the configuration |
| A signal | "died of signal 9", exit 1 |
| A child left in the background that holds the output | Git did not wait for it (83 ms, the child slept 2 s) |

## Side by side

Three hooks of 0.3 s each:

- `hook.jobs` unset: one after the other (0.93 s). `hook.jobs = 3` and `parallel = true` for each: together (0.32 s). One without
  `parallel`: one after the other. `hook.<event>.jobs = 3` counts more than `hook.jobs = 1`. `-1`: together, the file with them.
- The output comes hook by hook, in their order, not mixed.
- One fails: the others are not stopped (0.34 s, exit 4 from `git hook run`).
- `pre-commit` with the same settings: one after the other (0.94 s). Doc: also `prepare-commit-msg`, `commit-msg`,
  `post-commit`, `post-checkout`, `push-to-checkout`, `applypatch-msg`.
- `reference-transaction` runs together: three states in 1.0 s.
- `jobs = 0`, `jobs = x`, `parallel = x`: a warning, and the value is ignored.

## Which events a command runs

`tests/native_configured_hooks.rs` asks Git for each operation of the app and prints the list (`EVIDENCE|configured hooks`).
Not what one may expect: `restore --staged` runs `post-checkout`; `cherry-pick` runs neither `pre-commit` nor `commit-msg`, but
`cherry-pick --continue` runs both; a push runs `reference-transaction` for the remote-tracking branch; a stash runs
`post-index-change` and `reference-transaction`; `clone` runs `post-checkout`, `post-index-change` and `reference-transaction`, and
`init` runs `reference-transaction`, when a level outside the repository names a hook for them.

## From which folder

Where Git takes a relative `core.hooksPath`, and the `gitdir` condition of an `includeIf` that sets it or a hook:

| Command | Taken from | Runs in |
|---|---|---|
| `switch`, `commit`, `pull` in a linked worktree (also from a subfolder, or with `-C`) | the linked worktree | the linked worktree |
| `switch` to a branch that brings the folder | the files just checked out | the checkout |
| `submodule update` | the submodule, with the files just checked out; not the superproject | the submodule |
| `worktree add`, `post-checkout` | the checkout it was started in | the new worktree. A `./x` in `hook.<name>.command` is therefore a file of the new one |
| `worktree add`, `reference-transaction` for the new branch and HEAD | the checkout it was started in | that checkout |
| `worktree add`, `post-index-change`, and `reference-transaction` for the updates after it, which change nothing | the new worktree | the new worktree, with `GIT_DIR` |
| `clone`, `reference-transaction` | a relative path: the folder it was started in; a condition: the new clone | the folder it was started in |
| `clone`, `post-index-change` and `post-checkout` | the new clone, with the files just checked out | the new clone |

## A clone and a new repository

`reference-transaction` in a clone: `preparing` and `prepared` for all remote-tracking branches and tags together (sorted, zeros for
the old id), this twice and never an end; then `refs/remotes/origin/HEAD` and `HEAD` as `ref:` lines, three states each; then the
branch (`preparing` names `HEAD`, the others the branch). A source with a detached HEAD: only `HEAD`, with its id. An empty source:
only the `ref:` line of `HEAD`. After it `post-index-change 1 0` and `post-checkout <zeros> <id> 1`. `init`: the `ref:` line of `HEAD`,
three states; nothing for a repository that is there. The hooks of the template folder run, and a `[hook]` section of its `config` counts.
A submodule that is cloned goes through the same with `.git/modules/<name>` as `GIT_DIR`.

## `reference-transaction`: stash, worktree, merge, cherry-pick

Runs with Git 2.56.1. "0" is the id of zeros. An update is told as `preparing`, `prepared`, `committed`; one that ends a
reference (`0 0`) as `preparing`, `aborted`, `prepared`, `committed`. Of a checked-out branch `preparing` names `HEAD`.

| Command | Told, in order | A no to it |
|---|---|---|
| `stash push` | `0 <id> refs/stash` (also when there is a stash), before the files; then `ORIG_HEAD`, HEAD to itself, `0 0 AUTO_MERGE` twice | 128, nothing changed |
| `worktree add -b` | `0 <id>` of the new branch | 255, nothing made |
| `worktree add` | `0 ref:<branch> HEAD`; then as for a stash | 128, no worktree; the branch of `-b` and an empty `worktrees` stay |
| `merge` | `0 <head> ORIG_HEAD` | 128, nothing changed |
| | the files, then `0 <tree> AUTO_MERGE`, then the index | 128, files written, no merge in progress |
| | `<old> <new>` of the branch | 128, files staged, the merge in progress |
| | after `post-merge`: `0 0 AUTO_MERGE` | 128, the merge is made, the file stays |
| `merge`, a conflict | `ORIG_HEAD`, `AUTO_MERGE` | 128, files written, no merge in progress |
| `merge`, a fast-forward | `ORIG_HEAD`; the files and the index; the branch; after `post-merge` `0 0 AUTO_MERGE`, though there is none | the branch: 128, files and index changed, HEAD old |
| `cherry-pick` | the files, `0 <tree> AUTO_MERGE`, the index | 128, files written |
| | `0 <picked> CHERRY_PICK_HEAD` | 128, staged, `MERGE_MSG` there, no pick in progress |
| | the branch | 128, staged, the pick in progress |
| | after `post-commit`: `0 0 CHERRY_PICK_HEAD` | 128, the commit is made, the pick shows as in progress; the list still begins with it. `--skip` goes on |
| `cherry-pick -n` | `AUTO_MERGE` | |
| `cherry-pick --continue`, `commit` in a pick or merge | the branch; `0 0` of `CHERRY_PICK_HEAD`, then of `AUTO_MERGE`; then `post-commit` | an end: 128, the commit is made, the file stays |
| `cherry-pick --skip`, `--abort` | the files and the index; `<old> <head> ORIG_HEAD`; the branch, also to itself; `0 0` of `CHERRY_PICK_HEAD`, of `AUTO_MERGE` twice | 128, the files are back, the pick in progress |
| `merge --abort` | the same without `CHERRY_PICK_HEAD` | 128, the files are back, the merge in progress |

`core.hooksPath` of `.` or `./`: Git looks for the hook's bare name in `PATH` and fails (`cannot run pre-commit`, exit code 1);
`./.` and an absolute path run the file.

## After a push, when the remote-tracking reference cannot be read

`preparing` once and no end; the file stays, the push is done, exit 0. A second refspec that fits is not used.

## Safety

- **With a relative `core.hooksPath` or a relative program in the person's global configuration, a clone runs a file of the
  repository it has just brought.** The engine does not (docs/ARCHITECTURE.md).

- A hook of the repository's own configuration runs exactly like one of the person's: no question, no message.
- A clone does not bring the source's hooks along (0 `[hook]` sections in the new configuration). They come with a folder that is
  copied or unpacked with its `.git`, as hook files do, and through an `include.path` that names a tracked file: then a pull can
  change what runs.

## Not run

Windows and macOS; a repository of another owner (`safe.directory`); time limits (Git has none for hooks); `git am`, `rebase` and
the hooks of `receive-pack`; Git 2.98.0 (it changes `hook.<event>.enabled`).
