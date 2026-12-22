# S4 clone: does W's in-place write and chunking apply to `network_clone_files.rs`? (note, no code)

## What the file is

`network_clone_files.rs` is not the clone's writer. It is a pass that runs after the checkout (`after_checkout`,
called from `network_native.rs` ~1361, right after `repository.checkout_head(CheckoutBuilder::new().safe().recreate_missing(true))`).
The files of a clone are written by libgit2's `checkout_head`, one thread, with a progress callback per file
(`options.progress`, ~1342). The pass only rewrites files whose attributes (`text`, `eol`, `crlf`, `ident`) ask for more than libgit2
did, leaves `filter` / `working-tree-encoding` files as stored, and names them in a notice.

## Where W's ideas land

| Idea | Applies to `network_clone_files.rs`? | Why |
| --- | --- | --- |
| In-place write (remove, `create_new`, stat from the open handle) | No | `rewrite()` already opens the file it checked and writes into it (`set_len(0)`, seek, write), after checking that it is the file the checkout wrote (`Stat`). It touches only files with conversion attributes, so on a plain tree it writes nothing. |
| Chunking (`parallel_chunked`, `worker_count`) | Already done | `run_jobs` takes blocks of files on up to 8 threads, one repository handle each. Moving it to `parallel_chunked` would change nothing measurable. |
| Per-folder listing cache | Already done | `Disk::lists` reads a folder once. |

So the 1.38-1.46x at 20,000 files is not in this file's rewrite work. Two places could be:

1. **`checkout_head` itself (libgit2, single thread).** Per file: blob lookup and decompress, mkdir checks, create, write, stat for the
   index, the progress callback. Same shape as the S7 apply phase before W, which was 1.4-1.65x at one writer. This is the likely bulk.
2. **The serial attribute loop in `examine`** (`attributes.resolve(&path, &index_blobs)` for every one of the ~20,000 index entries,
   one reader, before `run_jobs` starts). With no attributes this is 20,000 resolves, each walking the rules of every folder above the file.
   The jobs run in parallel only after this loop; for a tree without `text`/`eol` rules the loop finds nothing and the result is no work.
   `clone_phases` / `checkout_pieces` should tell its share.

## What to do (plan, needs your approval)

1. Phase split first (night, quiet): `clone_phases` and `checkout_pieces` at 20,000 files: fetch, index build, `checkout_head`,
   `examine` resolve loop, `run_jobs`, index write. Name which of 1 and 2 holds the 0.38-0.46 over 1.00 (1.38-1.46x).
2. If `checkout_head` holds it: a clone checkout through the engine's own writer. An empty worktree needs no proof (no `prove_move`;
   only the case-collision and name rules the engine already has for a switch), then `worktree_writer`'s in-place write plus
   `parallel_chunked` per folder, blobs read on the workers, one index write at the end with the stats. That is the W path with the proof
   removed, and it would also fold the attribute pass in (the converter writes Git's bytes the first time, no rewrite after). Risks: libgit2's
   checkout does things the writer must match for the twins (executable bit, symlinks, submodule folders, sparse and case-collision notices,
   `core.protectNTFS`/HFS names, `.git` names never written), so every twin in `native_clone*` runs against it.
3. If the resolve loop holds it: resolve per folder chunk on the workers (the reader is per thread) or skip folders with no rule files in the
   chain; much smaller.

Not started; no measurement has been taken. Ask for step 1 tonight only if S3/S7/S6 finish early.
