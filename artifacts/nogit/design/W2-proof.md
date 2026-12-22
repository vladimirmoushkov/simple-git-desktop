# W2: the proof's disk look, in parallel (design note, nothing implemented)

## Why
Switch of 6,000 changed files, one writer, `perf/w-night-1220/w1-phases.log` (the run started at 28 % CPU, so I use the
shares, not the milliseconds): proof 1.3-1.6 s, apply 5.5-6.2 s. The proof is about 19 % of the move on one writer, and
it is **single-threaded at any writer count**. On the quiet machine with 8 writers the whole 6,000-file switch is 1,442 ms
(`s7.log`); last night's split put the proof at roughly 0.7-1.4 s of the old 7.5 s, so with fast writers the proof is now
about half of what is left. On a 3-4 core CI runner the writers scale less, and the proof matters in proportion.
Quiet 1-writer figures (`s7-w1.log`): 1.41x at 1,000 and 1.65x at 6,000 changed. The 2- and 4-writer quiet figures are
queued (`w2-sw2.log`, `w2-sw4.log`); under load earlier today the same cells read 0.64x (2) and 0.38x (4) at 6,000, not
usable as a verdict (CPU 88-100 % at start).

## What the proof's time is
`Disk::look` (`worktree_guard.rs`) is 85-90 % of `prove_move`: a `read_dir` listing per folder (kept in `listings`) and,
per file, `see(path)` (an lstat; since W it is one metadata call, not two). The rest (stat_check, can_replace, header,
plans) is 10-15 % and stays serial.

## Proposal
1. A pre-pass over the changes in path order, cut into chunks of whole folders (a chunk never splits a folder), run by
   `parallel_chunked` and `worker_count` (the writer's one rule). Each worker owns its own `Disk` (listings and parts
   caches are per worker, which is fine because chunks are whole folders) and returns `Look` per path.
2. The serial loop then takes the precomputed `Look` for a path instead of calling `disk.look(path)`. Everything the loop
   decides from a `Look` is unchanged.
3. Only paths the serial loop would reach are looked at: the loop skips staged conflicts, entries already staged and
   some removals before line 824. The pre-pass must use the same predicate (move it into a helper both use), so that
   `unreadable` (reported in first-seen order) and every message stay byte for byte what they are now. Workers return
   their `unreadable` lists and they are merged in chunk order, deduplicated as today.
4. Cancellation and errors: a worker that cannot read a folder returns `Look::Unreadable` like the serial code.
   `Look` and `Seen` are plain data, so they are `Send`.
5. Threshold: below about 256 paths the pre-pass is not worth the threads; stay serial (same bytes by construction).

## Not changed
- **The second look in the writer stays**: it is the race check against the user's own edits between the proof and the
  write. The proof's look is the first look.
- Index writes stay with the single owner of the index lock.

## The create-handle stat idea
The writer already takes the new file's stat from the open handle (`file.metadata()`), checked over 2,000 NTFS files
(permanent test `the_stat_of_the_open_handle_is_the_stat_of_the_path_for_two_thousand_files`: 0 differences). The
remaining cost there is the metadata call and the close (11 % of apply on one writer), and the close is the larger part;
the call itself is one syscall on a handle we already hold, so the idea gains little more than it has. I would not spend
time on it.

## Twins and tests
Every switch, pull, merge, stash and conflict-take twin (they all pass through `prove_move`) keeps its bytes. New: a test
that runs the same large move with the pre-pass off (below the threshold, by a test-only setting) and on and compares
the refusal text, the `unreadable` order and the token's jobs; the case-fold and short-name twins (`h1_aliases`,
`native_staging` capital cases) over a folder above the threshold.

## What I will measure
Switch at 1, 2, 4, 8 writers, 6,000 and 1,000 changed, against Git, 9 pairs each, start CPU at most 25 %; proof share
from a temporary timer. The target is at most 1.00x at 1, 2 and 4 writers.
