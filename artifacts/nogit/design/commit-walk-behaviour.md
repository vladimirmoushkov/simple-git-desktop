# Questions about commits: what the answers have to be

For the part of the engine that answers questions about history without a commit-graph file. It says what is asked, what Git 2.56.1
answered in runs, and what it costs. It says nothing about how to build it. Everything below was seen in runs in disposable
repositories, 2026-12-23. The twins are `crates/sgd_core/tests/native_commit_walks.rs` (ignored until the code is there) and
`native_pushed_commits.rs` (runs now).

## 1. What is asked

| Question | The Git command with the same answer | Who asks |
| --- | --- | --- |
| count | `git rev-list --count <tip>` | History's total |
| ahead and behind | `git rev-list --left-right --count <one>...<two>` | status, the branch list, the sync card, submodules |
| range, in order, with a limit | `git rev-list [--max-count=<n>] <tip> --not <other>...` | commits to push, to pull, not on any remote |
| bases | `git merge-base --all <one> <two>` | how a merge would go |
| ancestor | `git merge-base --is-ancestor <old> <new>` (0 yes, 1 no, other: error) | whether a commit was pushed |

Every question can be cancelled. Many pairs are asked in a row (one for each branch), often with the same commits.

## 2. The rules seen

1. **Order of a list**: the newest committer date first, of the commits whose child is listed already. A child always comes before
   its parent on the way it was found, also when it is older. Among equal dates the one found first comes first; parents are found
   in the order the commit names them. (`M` = merge of `A` and `B` with one date: `M A B R`; merge of `B` and `A`: `N B A R`.)
2. A commit is its own ancestor. Two histories without a common commit: no base (exit 1), "ancestor" is no, ahead and behind are
   the whole of each side.
3. A commit that names one parent twice has it once: `D(A, A)`, `A(R)` count as 3.
4. Criss-cross merges have several bases: all are given.
5. **Dates.** Only the committer's date counts, its time zone does not. A committer line without a number after the last `>` counts
   as the oldest date (no number, `abc`, no brackets). `-5`, and 99999999999999999999, count as very new. `0500` is 500.
   `p <p> x> 800` is 800: the last `>` decides.

## 3. Dates out of order

The right answer follows from the parents alone. Git gives it for "ancestor" and for bases whatever the dates are. Its lists and
numbers can have too many commits, never too few, when a commit has a much newer date than its descendants:

`H` has the date 2100000000, and a chain of children `U1 ... U12` with the dates 1 to 12.

| | `H --not U4`, `U5`, `U6` | `H --not U7` to `U12` | left-right `H...U12` | is `H` in `U12` | base |
| --- | --- | --- | --- | --- | --- |
| Git | nothing | `H` (wrong) | 0, 12 | yes | `H` |

In 900 generated pairs with one date in ten wrong by up to some hours, Git's ahead and behind were too high in 13 without a
commit-graph and in 6 with one, not always the same pairs. "Nothing ahead" was never shown for a branch that is ahead, nor the
other way round.

**Decided 2026-12-23**: the engine gives the right numbers, always, with and without a commit-graph. The twins compute them from the
parents. Where Git's are higher the twins count that and print it. This is a known difference from Git, for `docs/ARCHITECTURE.md`
when the walk is in. The order of a list is Git's (section 2).

Measured with the twin `many_branches_are_as_far_from_their_upstream_as_the_parents_say` (40 histories of 200 commits, dates out of
order, 6,000 pairs): Git's numbers are too high in 68, today's engine (libgit2) in 242. Neither is ever too low, and in no pair did
the engine count some where there are none.

## 4. Damaged and missing commits

A chain `G1 ... G8`, a side commit `S` on `G7`, and `G4` taken away or spoiled:

| Question | `G4` missing | `G4` spoiled |
| --- | --- | --- |
| count of `G8` | error, names `G4` | error, names `G4` |
| `G7..G8` | 1 | error, names `G4` |
| `G2..G8` | error | error |
| left-right `S...G8` | 1, 1 | error, names `G4` |
| is `G6` in `G8`; is `S` in `G8`; base of `S` and `G8` | yes; no; `G7` | the same |
| is `G2` in `G8`; is `G8` in `G2`; is `G4` in `G8` | error | error |

Wanted: a number only when it is right, otherwise an error that names the commit. An answer where Git stops only because of a spoiled
commit it did not need is welcome. "Ancestor" that cannot be known is an error, never yes or no.

## 5. Shallow histories, replaced and grafted commits

- A commit in the file `shallow` has no parents for every question, also when its parents are there. Clones of two branches of 6
  commits that part after the third:

| Depth | count of HEAD | left-right with the other branch | bases |
| --- | --- | --- | --- |
| 1 | 1 | 1, 1 | none |
| 2 | 2 | 2, 2 | none |
| 5 | 5 | 3, 3 | 1 |

- A line in `shallow` that is no name: Git ends with `fatal: bad shallow line: x`.
- `git replace` and `info/grafts` change what Git counts. The engine refuses such a repository by name today; an answer has to be
  Git's or that refusal, never the number of the history as it was written.

## 6. Names

SHA-1 (20 bytes) and SHA-256 (32 bytes); one repository has one kind.

## 7. Cost

One history of 1,000,000 commits, a merged side commit after every seventh, one pack of 230 MB with an index of 26 MB, no
commit-graph, on the memory disk of the shared test server (load 9 to 12 on 8 cores, three rounds each). "Private" is the process's
own memory at its peak, "all" includes the mapped pack. `near` is 10 behind and 5 ahead of HEAD's side, `old` is half the history.

| Question | Git, private | Git, all | Git, time |
| --- | --- | --- | --- |
| count | 93 MB | 351 MB | 6.4 to 6.7 s |
| ahead and behind, `near` | under 1 MB | under 1 MB | 0.01 to 0.03 s |
| ahead and behind, `old` | 265 MB | 407 MB | 3.8 to 4.5 s |
| first 2,001 of the range, `old` | 79 MB | 221 MB | 3.6 to 4.3 s |
| count of the range, `old` | 79 MB | 222 MB | 3.2 to 3.6 s |
| is HEAD in `near` | under 1 MB | under 1 MB | 0.00 to 0.01 s |
| is HEAD in `old`, is `old` in `near` | 251 MB | 394 MB | 3.5 to 3.7 s |
| does no remote have HEAD (`near` and `old` are there) | under 1 MB | 1 MB | 0.00 to 0.02 s |

Goals: not slower than Git, at most 120 MB private for 1,000,000 commits, `near` without a cost that grows with the history, and an
end within 100 ms of Cancel. The engine without the walk needed 476 MB private for the count.
Through libgit2, today, "is HEAD in `old`" takes 292 MB and 5.3 to 6.6 s (one round 13.6 s), and `near` 0.00 s. Without an upstream
the exact question to all remotes costs the same as `old`, so there the list is used, which can say "not published" wrongly.
`native_count_memory.rs` measures all of it, Git beside the engine.
