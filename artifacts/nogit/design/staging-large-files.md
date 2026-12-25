# Staging Git LFS files

`stage()` refuses a file with `filter=lfs` today, the stash does not. After this both go the same way, and `native_stash_large.rs` goes.

## The way

1. **One question for each file.** `plans_in_order` asks for the attributes already, in Git's order, with the rules about a deleted
   `.gitattributes`. Its answer becomes `Way::AsGit(Plan)` or `Way::Large(Plan)`; the second plan (line ends, `ident`) is for the pointer.
   No second pass. `filter=lfs` counts as in `settings::foreign`: without `filter.lfs.*` too; another program there, or a
   `working-tree-encoding` beside it, is refused by name.
2. **All refusals before the first copy**: paths, `core.safecrlf`, special files, `StageDeletes`. A yes to `StageDeletes` is a second call, so
   nothing is copied for the first.
3. **Copy**: `Entering::all` for the large files of `plan.adds`, then `settle`. The other files go through `store_file` as now.
4. **Pointers** are blobs of the same batch as the other files' blobs; the index is written after both are on the disk. A kill at any point
   leaves the index as it was, and at most objects that nothing names.
5. **The entry** has the stat of the look that was read, so the status does not read the file again.

## Kinds of files

| File | Result |
|---|---|
| tracked and changed, new, in a folder, "stage everything" | object and pointer |
| empty; a pointer already; looks like one | as `lfs.md` has it from git-lfs 3.8.1 |
| a pointer that names an extension | staged as it stands, as Git does. (The stash still refuses it: it could not bring the file back.) |
| link, submodule, vanished, assume-unchanged | as today, never filtered |
| intent-to-add | the flag goes and the pointer comes in, as for any file |
| resolved conflict | pointer at stage 0; for line ends the index's copy is stage 2, as for other files |
| outside a sparse checkout | the same answer as for any file there, before anything is copied |
| lines of the file | refused by name, with "Stage the whole file" |

**Sizes.** No upper limit: the content is never held beyond 1 MB, and `READ_LIMIT` (files that Git converts) does not count, because only the
pointer is converted. The room on the disk is asked for before each copy, for all copies under way together.

## What the person sees

"Staging big.psd…", then "Storing large files" with megabytes, and Cancel until the index is written. After Cancel: "Cancelled. Nothing was
staged." Objects that were whole by then stay in the store, unnamed; staging again does not copy them again. A file that is written to all the time and a
full disk are refused by name, and nothing is staged, the other files of the request neither (Git stops at the first error too).
The public call: `Git::stage_with_progress(location, files, agreed, progress, cancel)`; `stage_agreed` calls it.

## Twins (Git 2.56.1 with git-lfs 3.8.1)

Index, store and status compared: every row above; modes; `text eol=crlf` and `ident` beside the filter; `.gitattributes` new, changed and
deleted in the same request; large and other files mixed, in a folder; the same content twice; touched but unchanged. By ourselves:
failure and SIGKILL at each `lfs:*` step and at the index; Cancel in the middle of a file; the status reads no large file afterwards.
Pairs: 1,000 of 4 KB, one of 500 MB, one stored already.

## Open

- Answered: a `.gitattributes` that a stash takes as deleted does not count for the files after it, as with Git (twins). Such a file
  goes into the stash as an ordinary blob.
- Stage and commit do not look for the objects of pointers that are staged as text. git-lfs does not either: its push does.
