# A `.gitattributes` that is deleted in the same step as files of its folder

Found by runs of Git 2.56.1 in disposable repositories. The file looked at was one with `$Id: … $` under a rule `ident`: the
object holds `$Id$` where the rule applied.

## `git add -A`, `git add -u`, `git add <paths>`, `git commit -a`

Tracked files and deletions are taken by path, then the new files by path. The order of the request does not matter.

- Nobody asked for the rules of the folder before the deletion has its turn: they don't apply to anything after it.
- Somebody did (a file whose name sorts before `.gitattributes`): the rules stay in force after the deletion, until Git reads
  a plain file outside the folder.
- Such a file ends them: one of a parent folder, of the root, of a sibling (`subway/` for `sub/`); changed, touched, with
  another executable bit, or written in the second of the index; tracked or new.
- Also read, and so an end of the rules: an emptied file, an unmerged one, one added with `git add -N`, one whose change time
  alone is another (not with `core.trustctime=false` or `core.checkStat=minimal`), one with another executable bit also with
  `core.filemode=false` (its change time is another; with both settings it is not read).
- Such a file does not: one of a deeper folder, a link, an unchanged file, an assume-unchanged or skip-worktree file whatever
  it holds, another repository, a deleted file, a file that the request does not name.
- The rules of the top folder never end: no file is outside.
- With `s/.gitattributes` and `s/t/.gitattributes` each folder is judged for itself: `s/z.txt` ends the rules of `s/t`, not
  those of `s`.

## `git stash`

- Tracked files and deletions as above.
- The app refuses a stash where such a rule takes something out of a file (what stood in its `$Id: … $`): when the file is put
  back, no rule says any more that this does not count. Git goes on.
- `git stash -u` puts the new files into an index of their own, which has no `.gitattributes`: a deleted one applies to none.

Tests: `native_staging/attributes_gone.rs`, `native_stash_push.rs` (`a_deleted_attributes_file_is_read_as_git_reads_it`).
