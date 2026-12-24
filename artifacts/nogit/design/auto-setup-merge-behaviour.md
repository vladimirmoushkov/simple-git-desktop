# What a new branch follows: `branch.autoSetupMerge` in Git 2.56.1

Every line was recorded by running Git 2.56.1 on Linux in disposable repositories; nothing here comes from Git's source.

"follows `refs/heads/side` of `two`": `branch.<name>.merge` and `branch.<name>.remote` were written. `.` as the remote is this
repository. "follows nothing": neither was written. "(**the branch was made**)" beside an exit code: the command failed, and
the branch is there all the same.

The repository has the remote `two` with `+refs/heads/*:refs/remotes/two/*`, the tracking references `two/main` and `two/side`,
`refs/remotes/two/HEAD` (to `two/main`), the local branches `main` (checked out) and `local`, the tag `v1`, and
`refs/remotes/stray/side`, which no rule writes. `local` and `v1` are at the commit of `two/side`.

## What the lines have in common

1. Not set, set without a value, `true`, `yes` and `1` are the same: a branch from a tracking reference follows the remote's
   branch, any other starting point nothing (a01, a02, a04 to a06).
2. With `false`, `no`, `0` and the empty value it follows nothing (a03, a07 to a09).
3. `always` adds local branches as starting points (a10, s08, s10 to s13); HEAD stands for the branch that is checked out.
4. `simple` follows only a remote's branch of the same name as the new one (a11); a local starting point never.
5. `inherit` copies what the starting point itself follows (a12, the column "it follows two"). A tracking reference follows
   nothing, so a branch made from one follows nothing.
6. The words are lower case only. Anything else is an error, and no branch is made (a13).
7. A starting point counts by the reference it names, not by its commit: with `~0` or `^{commit}` after it, as an id, as a tag or
   as FETCH_HEAD it is no branch (s06, s07, s14 to s16). `two` and `two/HEAD` stand for `two/main` (s04, s05).
8. `--track` asks for it whatever the setting says, and fails where there is nothing to follow; no branch is made then
   (but see 10).
9. What is followed is the left side of the rule that writes the reference, whatever it is called (u4), also when it is no branch
   (u8, u9). `simple` compares with that name (u3 to u5, u8, u9).
10. Two remotes that write one reference are ambiguous: exit 128, no upstream, and the branch is made (u1). Two rules of one
    remote are not: the first in the settings counts (u2, u3).
11. `git switch side` refuses that case earlier, by another message, and makes nothing (u1).

## The setting and the command

`<id>` is a commit id; "it follows two": `local` follows `refs/heads/side` of `two`.

| id | `branch.autoSetupMerge` | `switch side` | `switch -c new two/side` | `switch -c side two/side` | `branch new two/side` | `branch new local` | `branch new local (it follows two)` | `switch -c new (from main)` | `branch new v1` | `branch new <id>` |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| a01 | not set | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing |
| a02 | no value | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing |
| a03 | empty | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing |
| a04 | true | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing |
| a05 | yes | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing |
| a06 | 1 | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing |
| a07 | false | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing |
| a08 | no | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing |
| a09 | 0 | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing |
| a10 | always | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/local` of `.` | made, follows `refs/heads/local` of `.` | made, follows `refs/heads/main` of `.` | made, follows nothing | made, follows nothing |
| a11 | simple | made, follows `refs/heads/side` of `two` | made, follows nothing | made, follows `refs/heads/side` of `two` | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing |
| a12 | inherit | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | made, follows `refs/heads/side` of `two` | made, follows nothing | made, follows nothing | made, follows nothing |
| a13 | `ALWAYS`, `Simple`, `Inherit`, `perhaps` | all nine: exit 128: `fatal: bad boolean config value '<value>' for 'branch.autosetupmerge'`, no branch | | | | | | | | |

## The starting point

`git branch new <starting point>`, with the setting of the column, or with the option and no setting. `@{-1}` is `local` here.

| id | starting point | not set | `always` | `simple` | `inherit` | `--track` | `--no-track` |
| --- | --- | --- | --- | --- | --- | --- | --- |
| s01 | `two/side` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows nothing | made, follows nothing | made, follows `refs/heads/side` of `two` | made, follows nothing |
| s02 | `refs/remotes/two/side` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows nothing | made, follows nothing | made, follows `refs/heads/side` of `two` | made, follows nothing |
| s03 | `remotes/two/side` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows nothing | made, follows nothing | made, follows `refs/heads/side` of `two` | made, follows nothing |
| s04 | `two` | made, follows `refs/heads/main` of `two` | made, follows `refs/heads/main` of `two` | made, follows nothing | made, follows nothing | made, follows `refs/heads/main` of `two` | made, follows nothing |
| s05 | `two/HEAD` | made, follows `refs/heads/main` of `two` | made, follows `refs/heads/main` of `two` | made, follows nothing | made, follows nothing | made, follows `refs/heads/main` of `two` | made, follows nothing |
| s06 | `two/side~0` | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | exit 128: `fatal: cannot set up tracking information; starting point 'two/side~0' is not a branch` | made, follows nothing |
| s07 | `two/side^{commit}` | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | exit 128: `fatal: cannot set up tracking information; starting point 'two/side^{commit}' is not a branch` | made, follows nothing |
| s08 | `@{-1}` | made, follows nothing | made, follows `refs/heads/local` of `.` | made, follows nothing | made, follows nothing | made, follows `refs/heads/local` of `.` | made, follows nothing |
| s09 | `refs/remotes/stray/side` | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | exit 128: `fatal: cannot set up tracking information; starting point 'refs/remotes/stray/side' is not a branch` | made, follows nothing |
| s10 | `local` | made, follows nothing | made, follows `refs/heads/local` of `.` | made, follows nothing | made, follows nothing | made, follows `refs/heads/local` of `.` | made, follows nothing |
| s11 | `refs/heads/local` | made, follows nothing | made, follows `refs/heads/local` of `.` | made, follows nothing | made, follows nothing | made, follows `refs/heads/local` of `.` | made, follows nothing |
| s12 | `heads/local` | made, follows nothing | made, follows `refs/heads/local` of `.` | made, follows nothing | made, follows nothing | made, follows `refs/heads/local` of `.` | made, follows nothing |
| s13 | `HEAD` | made, follows nothing | made, follows `refs/heads/main` of `.` | made, follows nothing | made, follows nothing | made, follows `refs/heads/main` of `.` | made, follows nothing |
| s14 | `v1` | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | exit 128: `fatal: cannot set up tracking information; starting point 'v1' is not a branch` | made, follows nothing |
| s15 | `refs/tags/v1` | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | exit 128: `fatal: cannot set up tracking information; starting point 'refs/tags/v1' is not a branch` | made, follows nothing |
| s16 | `FETCH_HEAD` | made, follows nothing | made, follows nothing | made, follows nothing | made, follows nothing | exit 128: `fatal: cannot set up tracking information; starting point 'FETCH_HEAD' is not a branch` | made, follows nothing |

## Which remote's rule

The reference is at the commit of the server's `side`. The last column is `git branch side <tracking reference>`.

| id | rules | `switch side` | `branch new <tracking reference>` | `branch --track new <tracking reference>` | `branch new …` with `always` | with `simple`, the branch named `side` |
| --- | --- | --- | --- | --- | --- | --- |
| u1 | two remotes write one place: `[remote "one"]` <br> `fetch = +refs/heads/*:refs/remotes/x/*` <br> `[remote "two"]` <br> `fetch = +refs/heads/*:refs/remotes/x/*` | exit 128: `fatal: 'side' matched multiple (2) remote tracking branches` | exit 128: `fatal: not tracking: ambiguous information for ref 'refs/remotes/x/side'` (**the branch was made**) | exit 128: `fatal: not tracking: ambiguous information for ref 'refs/remotes/x/side'` (**the branch was made**) | exit 128: `fatal: not tracking: ambiguous information for ref 'refs/remotes/x/side'` (**the branch was made**) | exit 128: `fatal: not tracking: ambiguous information for ref 'refs/remotes/x/side'` (**the branch was made**) |
| u2 | one remote, two rules, one place: `[remote "two"]` <br> `fetch = +refs/heads/*:refs/remotes/x/*` <br> `fetch = +refs/heads/side:refs/remotes/x/side` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` |
| u3 | one remote, two branches to one place: `[remote "two"]` <br> `fetch = +refs/heads/other:refs/remotes/x/side` <br> `fetch = +refs/heads/side:refs/remotes/x/side` | made, follows `refs/heads/other` of `two` | made, follows `refs/heads/other` of `two` | made, follows `refs/heads/other` of `two` | made, follows `refs/heads/other` of `two` | made, follows nothing |
| u4 | the rule gives another name: `[remote "two"]` <br> `fetch = +refs/heads/side:refs/remotes/x/renamed` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` |
| u5 | the rule writes below refs/heads: `[remote "two"]` <br> `fetch = +refs/heads/*:refs/heads/two/*` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` |
| u6 | no rule writes it: `[remote "two"]` <br> `fetch = +refs/heads/main:refs/remotes/two/main` | exit 128: `fatal: invalid reference: side` | made, follows nothing | exit 128: `fatal: cannot set up tracking information; starting point 'refs/remotes/two/side' is not a branch` | made, follows nothing | made, follows nothing |
| u7 | a remote without rules beside one: `[remote "one"]` <br> `[remote "two"]` <br> `fetch = +refs/heads/*:refs/remotes/x/*` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` |
| u8 | the rule takes no branch (refs/pull): `[remote "two"]` <br> `fetch = +refs/pull/*:refs/remotes/x/*` | exit 128: `fatal: invalid reference: side` | made, follows `refs/pull/side` of `two` | made, follows `refs/pull/side` of `two` | made, follows `refs/pull/side` of `two` | made, follows nothing |
| u9 | the rule takes tags: `[remote "two"]` <br> `fetch = +refs/tags/*:refs/remotes/x/*` | exit 128: `fatal: invalid reference: side` | made, follows `refs/tags/side` of `two` | made, follows `refs/tags/side` of `two` | made, follows `refs/tags/side` of `two` | made, follows nothing |

## With `branch.autoSetupRebase`

"rebase=true": `branch.<name>.rebase` was written, too.

| id | `branch.autoSetupRebase` | `switch side` | `branch new two/side` | `branch new local`, autoSetupMerge=always |
| --- | --- | --- | --- | --- |
| r1 | always | made, follows `refs/heads/side` of `two`, rebase=true | made, follows `refs/heads/side` of `two`, rebase=true | made, follows `refs/heads/local` of `.`, rebase=true |
| r2 | remote | made, follows `refs/heads/side` of `two`, rebase=true | made, follows `refs/heads/side` of `two`, rebase=true | made, follows `refs/heads/local` of `.` |
| r3 | local | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/local` of `.`, rebase=true |
| r4 | never | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/local` of `.` |
| r5 | perhaps | exit 128: `error: malformed value for branch.autosetuprebase / fatal: unable to parse 'branch.autosetuprebase' from command-line config` | exit 128: `error: malformed value for branch.autosetuprebase / fatal: unable to parse 'branch.autosetuprebase' from command-line config` | exit 128: `error: malformed value for branch.autosetuprebase / fatal: unable to parse 'branch.autosetuprebase' from command-line config` |

## Run later: `inherit`, words and HEAD (Git 2.56.1, Linux)

**`git branch new local` with `inherit`;** `git worktree add -b` wrote the same.

| what `local` has | `autoSetupRebase` not set | `always` or `remote` | `local` |
| --- | --- | --- | --- |
| follows `side` of `two` | the same | the same, rebase=true | the same |
| ... and `rebase = true`, or `pushRemote` and `description` | only remote and merge | the same, rebase=true | only remote and merge |
| follows `main` of `.` | the same | the same, rebase=true | the same (no rebase) |
| two `merge` lines | both, in their order | exit 128 (255 for the worktree), `cannot inherit upstream tracking configuration of multiple refs when rebasing is requested`; the branch was made (looked at for `git branch`) | both |
| a remote that is not there | the same | the same, rebase=true | the same |
| only `remote`, or only `merge` | follows nothing, with a warning | the same | the same |

**Words.** `autoSetupRebase` without a value, empty, `Always` and `true` stop Git (exit 128). `autoSetupMerge` takes every boolean:
`2`, `ON`, `TRUE`, `-1` and `1k` are true, `00` is false. A bad word stops Git also when a later value replaces it, and also for
`git switch` to a branch that is there (the engine doesn't read the setting for that switch).

**`git switch -c new` from `main`, beside rules that write local branches.** With the mirror `+refs/heads/*:refs/heads/*` of `two`
it follows `main` of `two` (not set, `always`), and nothing with `false`, `simple` or `inherit`. With `^refs/heads/main` as well:
nothing, and `main` of `.` with `always`. With `+refs/tags/*:refs/tags/*`, `git branch new v1` follows `refs/tags/v1` of `two`.

## Twins that cover this today

- `crates/sgd_core/tests/native_odd_remotes.rs`, `a_switch_that_makes_a_branch_honours_auto_setup_merge`: the column "switch side"
  for a01 to a04, a07, a09 to a13. `a_new_worktree_counts_a_remote_whose_name_is_not_utf8`: u1 for a new worktree. The
  engine refuses there before anything is made, where Git leaves the branch behind.
- `crates/sgd_core/tests/native_local_writes/g2_part2.rs`, `create_honours_auto_setup_merge`: "switch -c new (from main)" for a10
  and a12. `a_name_on_two_remotes_is_refused_by_name`: a switch with two remotes that have the branch.

Not covered by a twin: `simple` with another name on the remote's side (u3, u4, u8, u9 last column), u2, u3, u5 to u9 for a switch,
and the starting points s04 to s09 and s14 to s16. The engine makes a branch at a switch, from HEAD, and for a new worktree;
whether the other starting points can be reached in the app was not looked at.
