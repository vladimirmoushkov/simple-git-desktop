# S3b: deleting the files of one held folder (record)

Measured (quiet machine, CPU 3 % at start, `perf/s3-1220/walk-phases.log`, `ref.log`), 20,000 files in `ign/`:
- the pinned walk's own per-entry work is small: strings 0.03 s, failpoint 0.002 s, `path.join` + `wide()` 0.06 s,
  listing 0.01 s, anchor ~0 s. The delete call is 3.3-3.7 s of the 3.56 s `ignored-gone` phase.
- reference, same files: `std::fs::remove_dir_all` (handle-relative) 3.4-3.6 s; a plain `remove_file` loop 3.9-4.4 s.
  Git's whole removal is 2.8 s. So (a) handle-relative deletes gain about 10 %, (b) trimming the strings gains under 3 %.

Decision (lead): (c) delete the files and links of one held folder in parallel chunks.

What it is (Windows, `path_removal::empty_pinned`):
- Folders stay serial and pinned exactly as before: depth first, each folder held, the anchor and parent checks unchanged.
- In a held folder with at least 256 files and links (`PARALLEL_ENTRIES`), those are removed in chunks of 64 consecutive
  entries by the writer's `parallel_chunked` and its one `worker_count` rule. The folder's handle stays open until every
  chunk is joined; `anchor.holds()` and the parent check run after the join, before `remove_dir`.
- Folders inside it are entered afterwards, one at a time, as before.
- Determinism: each entry's notes are kept and told in the listing's order, so they read as the serial walk's. A hook set
  with `set_failpoint` belongs to its thread, so with one set (a test) the walk runs entirely in order on the calling
  thread (`failpoint_armed`); the twins' failpoint order is unchanged.
- A file that cannot be removed gives the same note and stays; the folder then is not removed (`all_gone`).
- Unix: unchanged (`delete_folder_checked`, the per-entry check). It could take the same chunking only if the
  per-entry check were also kept per chunk; not done, CI only.
- No new crate and no new windows-sys feature.

Tests: `a_big_folder_is_removed_in_parallel_with_the_serial_walks_answer` (1,500 files, two held open: same removed list,
same notes, same files left as the serial walk), `a_big_folder_cannot_be_swapped_while_workers_empty_it` (a second thread
renames the folder all through a 6,000-file removal: at most one rename wins, before the pin; nothing outside is touched),
and the existing twins (g2fix8, h1_aliases, native_worktree_remove) unchanged.
