# What a negative fetch rule (`^refs/heads/side`) takes out, in Git 2.56.1

Every line was recorded by running Git 2.56.1 on Linux in disposable repositories; nothing here comes from Git's source.

The server has the branches `main`, `side`, `secret-1` and `other`. Unless a column says otherwise, the local repository
has the tracking references `refs/remotes/two/side`, `refs/remotes/two/moved` and `refs/remotes/two/x/side` from earlier (all at
the server's `side`), one local branch `main`, and the remote `two` with the rules of the third column, in that order.

- "switch": `git switch side`, with no local branch `side`.
- "--track": `git branch --track new refs/remotes/two/side`.
- "upstream": `git rev-parse --abbrev-ref main@{upstream}`, with `main` set to follow `refs/heads/side` of `two`.
- "fetch writes": `git fetch --no-tags two` in a repository without tracking references.
- "prune deletes": `git fetch --prune --no-tags two`, with `refs/remotes/two/gone` beside the three references.

"follows nothing": neither `branch.<name>.remote` nor `.merge` was written, and Git said nothing about it.

## What the lines have in common

1. A fetch leaves out every branch that a negative rule names, wherever the rule stands (n02 to n05, n09 to n13,
   n15, n16). In n14 the fetch was refused for another reason: a mirror writes to the branch that is checked out.
2. The positions of the rules make no difference (n02, n03).
3. For a branch asked for by its own name (switch, upstream), a negative rule counts only where another rule names that branch
   without a `*` (n09 to n12, n15). Beside a pattern alone the branch is still found (n02 to n05, n13, n16).
   A mirror is the exception: its pattern has the same text on both sides, and the branch is not found (n14).
4. For a tracking reference (what a new branch follows, `--track`), it is the reverse: beside a pattern the reference counts
   as nobody's (n02 to n05, n11, n16), beside a rule that only names the branch it counts (n09, n10).
5. So a switch can make a branch that follows nothing (n02): the branch is found by rule 3, and its upstream is not, by rule 4.
6. A negative rule is compared with the server's names in full: a short name, a tracking reference's name or a plus after the
   `^` match nothing, and are no error (n07, n08, n19).
7. A right side, nothing after the `^`, and an object id are errors: no command that reads the rules runs (n18, n20, n21).
8. A prune keeps the old tracking reference of a branch that is left out beside a pattern (n02) and deletes it beside a rule that
   only names the branch (n09, n10, n12). With everything left out beside a pattern, nothing is deleted at all (n05).
9. A remote that leaves the branch out by rule 4 is not counted when Git asks which remote a tracking reference belongs to, so
   what would be ambiguous is clear (m4; without the rule m5). For a switch it is still counted (m1, m4).

## One remote

| id | what | rules of `two` | switch | --track | upstream | fetch writes | prune deletes |
| --- | --- | --- | --- | --- | --- | --- | --- |
| n01 | no negative rule | `+refs/heads/*:refs/remotes/two/*` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | `two/side` | `refs/remotes/two/HEAD`, `refs/remotes/two/main`, `refs/remotes/two/other`, `refs/remotes/two/secret-1`, `refs/remotes/two/side` | `refs/remotes/two/gone`, `refs/remotes/two/moved`, `refs/remotes/two/x/side` |
| n02 | the branch by name | `+refs/heads/*:refs/remotes/two/*` <br> `^refs/heads/side` | made, follows nothing | exit 128: `fatal: cannot set up tracking information; starting point 'refs/remotes/two/side' is not a branch` | `two/side` | `refs/remotes/two/HEAD`, `refs/remotes/two/main`, `refs/remotes/two/other`, `refs/remotes/two/secret-1` | `refs/remotes/two/gone`, `refs/remotes/two/moved`, `refs/remotes/two/x/side` |
| n03 | before the rule it limits | `^refs/heads/side` <br> `+refs/heads/*:refs/remotes/two/*` | made, follows nothing | exit 128: `fatal: cannot set up tracking information; starting point 'refs/remotes/two/side' is not a branch` | `two/side` | `refs/remotes/two/HEAD`, `refs/remotes/two/main`, `refs/remotes/two/other`, `refs/remotes/two/secret-1` | `refs/remotes/two/gone`, `refs/remotes/two/moved`, `refs/remotes/two/x/side` |
| n04 | by a pattern | `+refs/heads/*:refs/remotes/two/*` <br> `^refs/heads/s*` | made, follows nothing | exit 128: `fatal: cannot set up tracking information; starting point 'refs/remotes/two/side' is not a branch` | `two/side` | `refs/remotes/two/HEAD`, `refs/remotes/two/main`, `refs/remotes/two/other` | `refs/remotes/two/gone`, `refs/remotes/two/moved`, `refs/remotes/two/x/side` |
| n05 | a pattern that leaves out everything | `+refs/heads/*:refs/remotes/two/*` <br> `^refs/heads/*` | made, follows nothing | exit 128: `fatal: cannot set up tracking information; starting point 'refs/remotes/two/side' is not a branch` | `two/side` | nothing | nothing |
| n06 | another branch only | `+refs/heads/*:refs/remotes/two/*` <br> `^refs/heads/other` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | `two/side` | `refs/remotes/two/HEAD`, `refs/remotes/two/main`, `refs/remotes/two/secret-1`, `refs/remotes/two/side` | `refs/remotes/two/gone`, `refs/remotes/two/moved`, `refs/remotes/two/x/side` |
| n07 | the short name (no refs/heads/) | `+refs/heads/*:refs/remotes/two/*` <br> `^side` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | `two/side` | `refs/remotes/two/HEAD`, `refs/remotes/two/main`, `refs/remotes/two/other`, `refs/remotes/two/secret-1`, `refs/remotes/two/side` | `refs/remotes/two/gone`, `refs/remotes/two/moved`, `refs/remotes/two/x/side` |
| n08 | the name of the tracking reference | `+refs/heads/*:refs/remotes/two/*` <br> `^refs/remotes/two/side` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | `two/side` | `refs/remotes/two/HEAD`, `refs/remotes/two/main`, `refs/remotes/two/other`, `refs/remotes/two/secret-1`, `refs/remotes/two/side` | `refs/remotes/two/gone`, `refs/remotes/two/moved`, `refs/remotes/two/x/side` |
| n09 | the branch has a rule of its own, and is left out | `+refs/heads/side:refs/remotes/two/side` <br> `^refs/heads/side` | exit 128: `fatal: invalid reference: side` | made, follows `refs/heads/side` of `two` | exit 128: `fatal: upstream branch 'refs/heads/side' not stored as a remote-tracking branch` | nothing | `refs/remotes/two/side` |
| n10 | own rule, left out by a pattern | `+refs/heads/side:refs/remotes/two/side` <br> `^refs/heads/s*` | exit 128: `fatal: invalid reference: side` | made, follows `refs/heads/side` of `two` | exit 128: `fatal: upstream branch 'refs/heads/side' not stored as a remote-tracking branch` | nothing | `refs/remotes/two/side` |
| n11 | own rule after a pattern, left out | `+refs/heads/*:refs/remotes/two/*` <br> `+refs/heads/side:refs/remotes/two/side` <br> `^refs/heads/side` | exit 128: `fatal: invalid reference: side` | exit 128: `fatal: cannot set up tracking information; starting point 'refs/remotes/two/side' is not a branch` | exit 128: `fatal: upstream branch 'refs/heads/side' not stored as a remote-tracking branch` | `refs/remotes/two/HEAD`, `refs/remotes/two/main`, `refs/remotes/two/other`, `refs/remotes/two/secret-1` | `refs/remotes/two/gone`, `refs/remotes/two/moved`, `refs/remotes/two/x/side` |
| n12 | own rule to another place, left out | `+refs/heads/side:refs/remotes/two/moved` <br> `^refs/heads/side` | exit 128: `fatal: invalid reference: side` | exit 128: `fatal: cannot set up tracking information; starting point 'refs/remotes/two/side' is not a branch` | exit 128: `fatal: upstream branch 'refs/heads/side' not stored as a remote-tracking branch` | nothing | `refs/remotes/two/moved` |
| n13 | a pattern to another place, left out | `+refs/heads/*:refs/remotes/two/x/*` <br> `^refs/heads/side` | made, follows nothing | exit 128: `fatal: cannot set up tracking information; starting point 'refs/remotes/two/side' is not a branch` | `two/x/side` | `refs/remotes/two/x/main`, `refs/remotes/two/x/other`, `refs/remotes/two/x/secret-1` | nothing |
| n14 | a mirror (both sides alike), left out | `+refs/heads/*:refs/heads/*` <br> `^refs/heads/side` | exit 128: `fatal: invalid reference: side` | exit 128: `fatal: cannot set up tracking information; starting point 'refs/remotes/two/side' is not a branch` | exit 128: `fatal: upstream branch 'refs/heads/side' not stored as a remote-tracking branch` | exit 128: `fatal: refusing to fetch into branch 'refs/heads/main' checked out at '<folder>'`; written: nothing | nothing |
| n15 | a rule without a right side, left out | `refs/heads/side` <br> `+refs/heads/*:refs/remotes/two/*` <br> `^refs/heads/side` | exit 128: `fatal: invalid reference: side` | exit 128: `fatal: cannot set up tracking information; starting point 'refs/remotes/two/side' is not a branch` | exit 128: `fatal: upstream branch 'refs/heads/side' not stored as a remote-tracking branch` | `refs/remotes/two/HEAD`, `refs/remotes/two/main`, `refs/remotes/two/other`, `refs/remotes/two/secret-1` | `refs/remotes/two/gone`, `refs/remotes/two/moved`, `refs/remotes/two/x/side` |
| n16 | a pattern in the middle of a name | `+refs/heads/*:refs/remotes/two/*` <br> `^refs/heads/s*e` | made, follows nothing | exit 128: `fatal: cannot set up tracking information; starting point 'refs/remotes/two/side' is not a branch` | `two/side` | `refs/remotes/two/HEAD`, `refs/remotes/two/main`, `refs/remotes/two/other`, `refs/remotes/two/secret-1` | `refs/remotes/two/gone`, `refs/remotes/two/moved`, `refs/remotes/two/x/side` |
| n17 | only negative rules | `^refs/heads/side` | exit 128: `fatal: invalid reference: side` | exit 128: `fatal: cannot set up tracking information; starting point 'refs/remotes/two/side' is not a branch` | exit 128: `fatal: upstream branch 'refs/heads/side' not stored as a remote-tracking branch` | nothing | nothing |
| n18 | a negative rule with a right side | `+refs/heads/*:refs/remotes/two/*` <br> `^refs/heads/side:refs/remotes/two/side` | exit 128: `fatal: invalid refspec '^refs/heads/side:refs/remotes/two/side'` | exit 128: `fatal: invalid refspec '^refs/heads/side:refs/remotes/two/side'` | exit 128: `fatal: invalid refspec '^refs/heads/side:refs/remotes/two/side'` | exit 128: `fatal: invalid refspec '^refs/heads/side:refs/remotes/two/side'`; written: nothing | nothing |
| n19 | a negative rule with a plus | `+refs/heads/*:refs/remotes/two/*` <br> `^+refs/heads/side` | made, follows `refs/heads/side` of `two` | made, follows `refs/heads/side` of `two` | `two/side` | `refs/remotes/two/HEAD`, `refs/remotes/two/main`, `refs/remotes/two/other`, `refs/remotes/two/secret-1`, `refs/remotes/two/side` | `refs/remotes/two/gone`, `refs/remotes/two/moved`, `refs/remotes/two/x/side` |
| n20 | an empty negative rule | `+refs/heads/*:refs/remotes/two/*` <br> `^` | exit 128: `fatal: invalid refspec '^'` | exit 128: `fatal: invalid refspec '^'` | exit 128: `fatal: invalid refspec '^'` | exit 128: `fatal: invalid refspec '^'`; written: nothing | nothing |
| n21 | an object id | `+refs/heads/*:refs/remotes/two/*` <br> `^1111111111111111111111111111111111111111` | exit 128: `fatal: invalid refspec '^1111111111111111111111111111111111111111'` | exit 128: `fatal: invalid refspec '^1111111111111111111111111111111111111111'` | exit 128: `fatal: invalid refspec '^1111111111111111111111111111111111111111'` | exit 128: `fatal: invalid refspec '^1111111111111111111111111111111111111111'`; written: nothing | nothing |

## Two remotes

`origin` has `+refs/heads/*:refs/remotes/origin/*`; `two` has `+refs/heads/*:refs/remotes/two/*`, or writes to
`refs/remotes/origin/*` as well where the line says "one place". Starting point of the last two columns:
`refs/remotes/origin/side`. "Left out by name" is `^refs/heads/side`.

| id | what | `git switch side` | `git branch new <start>` | `git worktree add -b new <folder> <start>` |
| --- | --- | --- | --- | --- |
| m1 | two leaves the branch out by name, beside a pattern | exit 128: `fatal: 'side' matched multiple (2) remote tracking branches` | made, follows `refs/heads/side` of `origin` | made, follows `refs/heads/side` of `origin` |
| m2 | two leaves it out, and has a rule that names it | made, follows `refs/heads/side` of `origin` | made, follows `refs/heads/side` of `origin` | made, follows `refs/heads/side` of `origin` |
| m3 | as before, and checkout.defaultRemote = two | made, follows `refs/heads/side` of `origin` | made, follows `refs/heads/side` of `origin` | made, follows `refs/heads/side` of `origin` |
| m4 | both write one place, two leaves the branch out | exit 128: `fatal: 'side' matched multiple (2) remote tracking branches` | made, follows `refs/heads/side` of `origin` | made, follows `refs/heads/side` of `origin` |
| m5 | both write one place, nobody leaves it out | exit 128: `fatal: 'side' matched multiple (2) remote tracking branches` | exit 128: `fatal: not tracking: ambiguous information for ref 'refs/remotes/origin/side'` (**the branch was made**) | exit 255: `fatal: not tracking: ambiguous information for ref 'refs/remotes/origin/side'` (**the branch was made**) |
| m6 | both write one place, both leave it out | exit 128: `fatal: 'side' matched multiple (2) remote tracking branches` | made, follows nothing | made, follows nothing |

In m5 Git makes the branch, writes no upstream, and still ends with an error; for the worktree the exit code is 255. What is left of the folder was not looked at.

## Twins that cover this today

- `crates/sgd_core/tests/native_odd_remotes.rs`, `a_negative_rule_leaves_out_what_git_leaves_out`: n02 and n04 (switch), n09 and
  n10 (switch), m1 and m2, and m4 for a new worktree, each with a name and with a pattern, and with the rules in both orders.
- `crates/sgd_core/tests/native_fetch_differences.rs`, `negative_refspecs_leave_references_out_of_fetch_and_prune`: fetch and
  prune beside a pattern (n04, with `secret-*`).

Not covered by a twin: n03, n05 to n08, n11 to n21, the columns "--track" and "upstream", m3, m6, and a prune beside a rule that
only names the branch (n09, n10, n12).

## Run later, for the engine's own rules (Git 2.56.1, Linux)

**What is no rule.** `git rev-parse main@{upstream}` with the value beside `+refs/heads/*:refs/remotes/two/*`. "Stops" is
exit 128, `fatal: invalid refspec '<value>'`.

- Taken: `^HEAD`, `^@`, `^-x`, `^side`, `^*`, `^+`, `^` and 39 or 64 digits, `^` and 39 digits and `*`, `+`, `:`, the empty
  value, `:refs/remotes/two/x`, an object id with a right side.
- Stops: two `*` in one name, `^refs/heads/side:`, `^:`, a name that no reference can have (`a..b`, `a b`, `side.lock`,
  `refs/heads/`, `/x`, `^^refs/heads/side`, `~x`), 40 letters `A` after the `^`, `refs/heads/*` without a right side,
  `refs/heads/*:x`, `refs/heads/a b:refs/x`, `refs/heads/*:refs/remotes/two/a..b*`.

**Other patterns.** `all` is `+refs/heads/*:refs/remotes/two/*`; `main` follows `side`; "--track" as above.

| rules | upstream | --track |
| --- | --- | --- |
| `refs/heads/side`, all | `two/side` | follows `side` |
| `+refs/heads/s*:refs/heads/s*`, all, `^refs/heads/side` | none | exit 128 |
| `+refs/heads/a/*:refs/heads/*`, all, `^refs/heads/a/side` | none | follows `side` |
| `+refs/heads/a/*:refs/heads/*`, all, `^refs/heads/side` | `two/side` | exit 128 |
| `+refs/heads/other:refs/heads/side`, all, `^refs/heads/other` | `two/side` | follows `side` |
| all, `+refs/heads/other:refs/remotes/two/side`, `^refs/heads/other` | `two/side` | follows `side` |
| `+refs/heads/other:refs/remotes/two/side`, all, `^refs/heads/side` | `two/side` | exit 128 |
| `+refs/heads/*:refs/remotes/x/*`, all, `^refs/heads/side` | `x/side` | exit 128 |
| `+refs/heads/a/*:refs/remotes/two/*`, all, `^refs/heads/a/side` | `two/side` | exit 128 |

So the mirror of point 3 is one case of a wider one: a branch is not found where a pattern writes a reference of the branch's
own name from a branch that is left out.

**A named branch the server doesn't have** stops the fetch (`couldn't find remote ref`), also when a negative rule leaves it out.

**`refs/remotes/two/HEAD`** (the server's HEAD is `main`) was written when a rule had `main` on its left side, also when a
negative rule left it out, and `refs/remotes/two/main` was there after the fetch, whoever wrote it. The right side made no
difference: with `+refs/heads/*:refs/remotes/x/*` alone there was no HEAD anywhere; with `refs/remotes/two/main` from earlier it
was written, also for `+refs/heads/main:refs/remotes/two/moved`. With only `side`, only tags, only a negative rule or no rule it
was not written, even with an old `refs/remotes/two/main`; with only `side` it was, when `branch.main.merge` was `refs/heads/main`.

**Deleting a branch** (`git branch -d`) stops, too, when a rule of the remote it follows is none; the branch stays.

**A followed branch without an upstream** (`git status --branch` exits 0 and names none): `merge` without `remote`, `remote`
without `merge`, a remote that is not there, a `merge` that no rule takes (`side`, `refs/tags/v1`).

Not looked at: a negative rule on the command line of `git fetch`.

## What a prune keeps (24 December, Git 2.56.1, Linux)

All pairs of twelve rules (the same names on both sides, another name, a pattern onto itself, onto the tracking references and
across: `refs/heads/copy/*:refs/heads/s*`), each alone and with each of eleven negative rules, in a repository with 14 references:
715 fetches with `--prune` that Git carried out. One sentence explains every deletion: a reference goes when a rule would write it
and nothing that was fetched does, and it stays in two cases,

1. a pattern writes it from a branch that is left out;
2. a rule names the reference itself as a branch to fetch, whatever that rule writes, and a negative rule leaves it out.

"The reference's own name is left out" is not enough (`refs/heads/side:refs/heads/copy` with `^refs/heads/*` loses `copy`), and "a
rule writes it from a branch of the same name" is too little (`side:copy`, `copy/*:s*`, `^side` keeps `side`). These are the two
cases in which a branch has no upstream above, so it is one question.

Local branches `side`, `copy`, `s1`, `gone` and `refs/remotes/two/side` are there; the server has `side`:

| | rules | deleted |
| --- | --- | --- |
| s1 | `side:side`, `^side` | nothing |
| s2 | `side:side`, `^s*` | nothing |
| s4 | `side:side`, `^copy` | nothing |
| s5 | `s*:s*`, `^side` | `s1` |
| s6 | `s*:s*`, `^s*` | nothing |
| s8 | `*:*`, `^*` | nothing |
| s9 | `side:copy`, `^side` | `copy` |
| s11 | `copy/*:s*`, `^side` | `s1`, `side` |
| s12 | `copy/*:s*`, `side:copy`, `^side` | `copy`, `s1` |
| s13 | `copy/*:s*`, `side:refs/remotes/two/side`, `^side` | `s1`, `refs/remotes/two/side` |

(short for `+refs/heads/…`.) Twins: `a_prune_leaves_the_local_branches_that_git_leaves` and, with rules made at random,
`tests/native_fetch_rules_generated.rs`.

## Tags, FETCH_HEAD and a pull, a push, and odd rules (25 December, Git 2.56.1, Linux)

**g1. `pruneTags`** (`remote.<name>.pruneTags`, `fetch.pruneTags`) is one more rule, `refs/tags/*:refs/tags/*`. All tags come with
every `tagOpt`, also with `--no-tags`, and without `prune`. A tag the server lacks goes only with `prune`. `^refs/tags/*` keeps the
tags out of both. Without any other rule only the tags are fetched, and not HEAD.

**g2. The branch a pull merges when the current branch follows none** of the remote it fetches from: the one the first rule names.
FETCH_HEAD has it without `not-for-merge`. There is none when the first rule is a pattern or a negative one, or when a negative
rule leaves its branch out, also when a second rule names another branch. Of several remotes the pull asks `branch.<name>.remote`,
then `origin`; without either it stops. A branch that two rules store in the same reference has one line in FETCH_HEAD, one that
they store in two references, or nowhere, has two.

**Two branches for one reference** stop the fetch (exit 128, "Cannot fetch both"), and nothing is written. When a negative rule
leaves one of them out, the other is stored.

**p. A push of `side`** updates the reference in which the first rule stores `side`, a pattern or a name; the ones of later rules
stay (`p10`, `p13`). A negative rule changes nothing beside patterns (`p02` to `p04`, `p07`). When a rule names `side` and a
negative one leaves it out, no reference is updated (`p05`, `p06`, `p08`, `p12`). `-u` writes what the branch follows in every
case. `--force-with-lease` is refused where there is no such reference. A value that is no rule stops the push (`p14`).

**h1. A value of `remote.<name>.fetch` or `.push` that is no rule**, of any remote, stops `rev-parse @{upstream}`, `status -sb`,
`branch -d`, a new branch, `fetch`, `pull` and `push` (exit 128, "invalid refspec"), also for a branch that follows nothing. With
`branch.autoSetupMerge = false` a new branch is made. `git switch old` moves HEAD first and then ends with 128.

**h2. `refs/heads/side:`** (an empty right side) is the answer for `side`: when it stands before a pattern, `side` has no upstream,
and `git switch side` finds no branch. After the pattern it changes nothing.

**h3. With `remote = .`** a short `merge` stands for the one reference of this repository that it names (`main`, `heads/main`, `v1`,
`two/main`). When there is none, or two, the upstream is shown as it is written, and is gone.

**h4. `@`** on the left side is HEAD; on the right side it makes the value no rule. For `:refs/remotes/two/x` a new branch from
`two/x` gets `remote = two` and an empty `merge`.

**h5. A remote without a fetch rule:** a fetch brings what the branch follows, or else HEAD, and makes no `refs/remotes/two/HEAD`,
also beside an old `refs/remotes/two/main`.

Twins: `tests/native_tracking_behaviour.rs`, by these letters.
