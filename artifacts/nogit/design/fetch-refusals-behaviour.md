# A fetch in which one reference cannot be written

What Git 2.56.1 did in runs, 2026-12-23. For the part of `network_refs.rs` that writes the fetched references. It says nothing about
how to build it. Twins: `native_fetch_unchanged.rs`, `native_fetch_differences.rs`, `native_fetch_hooks.rs`.

**The setting.** The server has moved `a`, `b`, `c` and `main`, has a new branch `new` and a new tag `v1`, has deleted `gone`, and
its HEAD went from `main` to `c`. The clone has `fetch.prune=true` and `remote.origin.followRemoteHEAD=always`. One thing is wrong
with the clone in each row. "Fetch" is `git fetch --atomic`, what the app's Fetch does; "pull" is `git pull --ff-only --no-rebase`.
Without `--atomic`, `git fetch` ended as the fetch of the pull did, in every row.

| What is wrong | Fetch | The fetch of a pull |
| --- | --- | --- |
| nothing | everything written, `gone` pruned, `origin/HEAD` follows | the same, and `main` moves |
| `origin/b.lock` is there | exit 253; nothing written or pruned, FETCH_HEAD empty, `origin/HEAD` stays | exit 1; `b` stays, everything else as above, `gone` pruned, `origin/HEAD` follows; `main` stays |
| the rule of the refspec has no `+` and `b` is no fast-forward | exit 1; the same as above | exit 1; `b` stays, everything else written; **`origin/HEAD` stays**; `main` stays |
| `origin/new/x` is there, in the way of `origin/new` (prune off) | exit 254; the same as above | exit 1; `new` is not made, everything else written, `origin/HEAD` follows; `main` stays |
| the hook `reference-transaction` refuses every `prepared` | exit 128; the same as above | exit 1; nothing written; FETCH_HEAD empty; `main` stays |
| the hook refuses only the `prepared` that has `origin/b` | exit 128; nothing written or pruned, though `[deleted] origin/gone` is said; FETCH_HEAD empty | exit 1; `gone` is pruned, nothing else written; **FETCH_HEAD is full**; `origin/HEAD` stays; `main` stays |

In every row of the pull with exit 1 for one reference, FETCH_HEAD has a line for each branch and the tag, for the refused one too.

**What is said.**

- The lock: `error: cannot lock ref 'refs/remotes/origin/b': Unable to create '<file>': File exists.`, and in the pull a line
  `! <old>..<new>  b  -> origin/b  (unable to update local ref)`.
- No fast-forward: `! [rejected]  b  -> origin/b  (non-fast-forward)`.
- In the way: `error: cannot lock ref 'refs/remotes/origin/new': 'refs/remotes/origin/new/x' exists; cannot create
  'refs/remotes/origin/new'`; in the pull `error: some local refs could not be updated; try running` and the advice to prune, with
  `! [new branch]  new  -> origin/new  (unable to update local ref)`.
- The hook: `fatal: in 'prepared' phase, update aborted by the reference-transaction hook`.

**Also seen in the twins**

- A reference that already is what the server has takes no part: a lock on it, or a name in its way, does not matter.
- A reference that another program moves between the look at it and its lock is not overwritten; it counts as one that cannot be
  written.
- Fetch into a branch that is checked out in another worktree is refused.
