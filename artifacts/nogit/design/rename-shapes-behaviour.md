# Moved files that meet: what Git does

Behaviour only, for whoever writes the code. Everything below was seen by running Git 2.56.1 on Linux; the script at the end
makes it again. It says nothing about how Git gets there. The code is `native_write/merge_compute/moved_names.rs`.

Rules for the code: write it from this sheet, the documentation of Git and the tests, not from Git's source.

## How to read the cases

Ten lines of text make a file: `old line 0` to `old line 9`. "ours" and "theirs" replace line 4 (in A3 and B2 theirs is line 8).
Runs of untouched lines are printed as `(old line 0 to 3)`. A file `k` that nobody touches is left out. Every case
shows the output, the exit code, the index (mode, id, stage, name), the content of each stage, the files in the
working folder, the tree `AUTO_MERGE` and `MERGE_MSG`. The command is `git merge --no-edit refs/heads/side`, or
`git cherry-pick side` with `advice.mergeConflict=false`.

The labels are the usual ones of a merge or a pick. In the `diff3` style the base is named by its short id.

## What must be refused

Refused means: by name, before anything is written, with nothing changed.

1. **R1 and R2**: one side moved `old` to `new`, the other has the same file at `new` and edited `old`. Git merges it with
   exit 0. The edit survives in R1 and is lost in R2, without a word. Both are refused. The refusal names both files and says that
   Git would drop that change. Test: `an_edit_that_git_can_lose_beside_a_move_is_refused`.
2. An attribute on any of the names that changes how it is merged or written: `conflict-marker-size`, a `merge` attribute (a
   driver, `union`, `-merge`), `filter`, `ident`. Also when the other name has it. Test:
   `a_moved_file_with_attributes_of_its_own_or_a_name_in_other_capitals_is_refused`.
3. Names that differ in capitals only, while `core.ignorecase` is on. Same test.
4. A file against a folder at the new name, and a file against a link or a submodule there. These stay refused as they are now.
5. The moved file is in conflict itself, and the other side has an empty file with the same mode at the new name (R3). Test:
   `a_conflict_that_git_would_commit_beside_an_empty_file_is_refused`.
6. A binary file that both sides changed, moved onto another file: with their file at the new name Git can stage our version
   as theirs.
7. All or nothing: when one conflict of a merge has to be refused, the whole merge is.

## What the person can do next

Taking our side, taking their side, committing the files as they are, and aborting end as with Git after each of the three
shapes. Test: `after_a_conflict_of_a_moved_file_a_side_a_commit_and_an_abort_are_gits`.

## The tests

In `crates/sgd_core/tests/native_merge_bases.rs`, they compare with Git itself, for a merge and a
cherry-pick, both ways round and in the styles `merge`, `diff3` and `zdiff3`:

- A: `a_file_moved_to_two_places_and_changed_is_laid_out_as_git_does`
- B: `a_file_moved_onto_an_added_one_is_laid_out_as_git_does`
- C: `two_files_moved_to_one_name_are_laid_out_as_git_does`

They hold more cases than this sheet (names that sort otherwise, an empty or a binary file beside the moved one, modes on both
sides). The tests decide where the sheet is silent. When the code is there, two cases of
`native_merge_cases.rs` that expect a refusal of a file moved to two places have to be looked at again.

## A: one file, moved to `a` by us and to `b` by them

### A1 one edit (merge `merge` style)

```text
CONFLICT (rename/rename): old renamed to a in HEAD and to b in refs/heads/side.
Automatic merge failed; fix conflicts and then commit the result.
exit 1
-- index
100644 7c2b690 2	a
100644 7c2b690 3	b
100644 c4edfa0 1	old
-- stage 2 of a
(old line 0 to 3)
ours
(old line 5 to 9)
-- stage 3 of b
(old line 0 to 3)
ours
(old line 5 to 9)
-- stage 1 of old
(old line 0 to 9)
-- file a
(old line 0 to 3)
ours
(old line 5 to 9)
-- file b
(old line 0 to 3)
ours
(old line 5 to 9)
-- AUTO_MERGE
100644 blob 7c2b690	a
100644 blob 7c2b690	b
-- MERGE_MSG
Merge branch 'refs/heads/side'

# Conflicts:
#	a
#	b
#	old
```

### A2 the same edit on both sides (merge `merge` style)

```text
CONFLICT (rename/rename): old renamed to a in HEAD and to b in refs/heads/side.
Automatic merge failed; fix conflicts and then commit the result.
exit 1
-- index
100644 7c2b690 2	a
100644 7c2b690 3	b
100644 c4edfa0 1	old
-- stage 2 of a
(old line 0 to 3)
ours
(old line 5 to 9)
-- stage 3 of b
(old line 0 to 3)
ours
(old line 5 to 9)
-- stage 1 of old
(old line 0 to 9)
-- file a
(old line 0 to 3)
ours
(old line 5 to 9)
-- file b
(old line 0 to 3)
ours
(old line 5 to 9)
-- AUTO_MERGE
100644 blob 7c2b690	a
100644 blob 7c2b690	b
-- MERGE_MSG
Merge branch 'refs/heads/side'

# Conflicts:
#	a
#	b
#	old
```

### A3 two edits that merge (merge `merge` style)

```text
Auto-merging old
CONFLICT (rename/rename): old renamed to a in HEAD and to b in refs/heads/side.
Automatic merge failed; fix conflicts and then commit the result.
exit 1
-- index
100644 3e321fa 2	a
100644 3e321fa 3	b
100644 c4edfa0 1	old
-- stage 2 of a
(old line 0 to 3)
ours
(old line 5 to 7)
theirs
old line 9
-- stage 3 of b
(old line 0 to 3)
ours
(old line 5 to 7)
theirs
old line 9
-- stage 1 of old
(old line 0 to 9)
-- file a
(old line 0 to 3)
ours
(old line 5 to 7)
theirs
old line 9
-- file b
(old line 0 to 3)
ours
(old line 5 to 7)
theirs
old line 9
-- AUTO_MERGE
100644 blob 3e321fa	a
100644 blob 3e321fa	b
-- MERGE_MSG
Merge branch 'refs/heads/side'

# Conflicts:
#	a
#	b
#	old
```

### A4 two edits in one place (merge `merge` style)

```text
Auto-merging old
CONFLICT (rename/rename): old renamed to a in HEAD and to b in refs/heads/side.
Automatic merge failed; fix conflicts and then commit the result.
exit 1
-- index
100644 240259d 2	a
100644 240259d 3	b
100644 c4edfa0 1	old
-- stage 2 of a
(old line 0 to 3)
<<<<<<<< HEAD:a
ours
========
theirs
>>>>>>>> refs/heads/side:b
(old line 5 to 9)
-- stage 3 of b
(old line 0 to 3)
<<<<<<<< HEAD:a
ours
========
theirs
>>>>>>>> refs/heads/side:b
(old line 5 to 9)
-- stage 1 of old
(old line 0 to 9)
-- file a
(old line 0 to 3)
<<<<<<<< HEAD:a
ours
========
theirs
>>>>>>>> refs/heads/side:b
(old line 5 to 9)
-- file b
(old line 0 to 3)
<<<<<<<< HEAD:a
ours
========
theirs
>>>>>>>> refs/heads/side:b
(old line 5 to 9)
-- AUTO_MERGE
100644 blob 240259d	a
100644 blob 240259d	b
-- MERGE_MSG
Merge branch 'refs/heads/side'

# Conflicts:
#	a
#	b
#	old
```

### A4 two edits in one place (pick `merge` style)

```text
Auto-merging old
CONFLICT (rename/rename): old renamed to a in HEAD and to b in 98ae3af (their work).
error: could not apply 98ae3af... their work
exit 1
-- index
100644 44a5746 2	a
100644 44a5746 3	b
100644 c4edfa0 1	old
-- stage 2 of a
(old line 0 to 3)
<<<<<<<< HEAD:a
ours
========
theirs
>>>>>>>> 98ae3af (their work):b
(old line 5 to 9)
-- stage 3 of b
(old line 0 to 3)
<<<<<<<< HEAD:a
ours
========
theirs
>>>>>>>> 98ae3af (their work):b
(old line 5 to 9)
-- stage 1 of old
(old line 0 to 9)
-- file a
(old line 0 to 3)
<<<<<<<< HEAD:a
ours
========
theirs
>>>>>>>> 98ae3af (their work):b
(old line 5 to 9)
-- file b
(old line 0 to 3)
<<<<<<<< HEAD:a
ours
========
theirs
>>>>>>>> 98ae3af (their work):b
(old line 5 to 9)
-- AUTO_MERGE
100644 blob 44a5746	a
100644 blob 44a5746	b
-- MERGE_MSG
their work

# Conflicts:
#	a
#	b
#	old
```

### A4 two edits in one place (merge `diff3` style)

```text
Auto-merging old
CONFLICT (rename/rename): old renamed to a in HEAD and to b in refs/heads/side.
Automatic merge failed; fix conflicts and then commit the result.
exit 1
-- index
100644 0e3f6de 2	a
100644 0e3f6de 3	b
100644 c4edfa0 1	old
-- stage 2 of a
(old line 0 to 3)
<<<<<<<< HEAD:a
ours
|||||||| 807b0da:old
old line 4
========
theirs
>>>>>>>> refs/heads/side:b
(old line 5 to 9)
-- stage 3 of b
(old line 0 to 3)
<<<<<<<< HEAD:a
ours
|||||||| 807b0da:old
old line 4
========
theirs
>>>>>>>> refs/heads/side:b
(old line 5 to 9)
-- stage 1 of old
(old line 0 to 9)
-- file a
(old line 0 to 3)
<<<<<<<< HEAD:a
ours
|||||||| 807b0da:old
old line 4
========
theirs
>>>>>>>> refs/heads/side:b
(old line 5 to 9)
-- file b
(old line 0 to 3)
<<<<<<<< HEAD:a
ours
|||||||| 807b0da:old
old line 4
========
theirs
>>>>>>>> refs/heads/side:b
(old line 5 to 9)
-- AUTO_MERGE
100644 blob 0e3f6de	a
100644 blob 0e3f6de	b
-- MERGE_MSG
Merge branch 'refs/heads/side'

# Conflicts:
#	a
#	b
#	old
```

### A5 made a program on our side (merge `merge` style)

```text
CONFLICT (rename/rename): old renamed to a in HEAD and to b in refs/heads/side.
Automatic merge failed; fix conflicts and then commit the result.
exit 1
-- index
100755 c4edfa0 2	a
100755 c4edfa0 3	b
100644 c4edfa0 1	old
-- stage 2 of a
(old line 0 to 9)
-- stage 3 of b
(old line 0 to 9)
-- stage 1 of old
(old line 0 to 9)
-- file a
(old line 0 to 9)
-- file b
(old line 0 to 9)
-- AUTO_MERGE
100755 blob c4edfa0	a
100755 blob c4edfa0	b
-- MERGE_MSG
Merge branch 'refs/heads/side'

# Conflicts:
#	a
#	b
#	old
```

### A6 made a program on our side, two edits in one place (merge `merge` style)

```text
Auto-merging old
CONFLICT (rename/rename): old renamed to a in HEAD and to b in refs/heads/side.
Automatic merge failed; fix conflicts and then commit the result.
exit 1
-- index
100755 240259d 2	a
100755 240259d 3	b
100644 c4edfa0 1	old
-- stage 2 of a
(old line 0 to 3)
<<<<<<<< HEAD:a
ours
========
theirs
>>>>>>>> refs/heads/side:b
(old line 5 to 9)
-- stage 3 of b
(old line 0 to 3)
<<<<<<<< HEAD:a
ours
========
theirs
>>>>>>>> refs/heads/side:b
(old line 5 to 9)
-- stage 1 of old
(old line 0 to 9)
-- file a
(old line 0 to 3)
<<<<<<<< HEAD:a
ours
========
theirs
>>>>>>>> refs/heads/side:b
(old line 5 to 9)
-- file b
(old line 0 to 3)
<<<<<<<< HEAD:a
ours
========
theirs
>>>>>>>> refs/heads/side:b
(old line 5 to 9)
-- AUTO_MERGE
100755 blob 240259d	a
100755 blob 240259d	b
-- MERGE_MSG
Merge branch 'refs/heads/side'

# Conflicts:
#	a
#	b
#	old
```

### A7 binary, one edit (merge `merge` style)

```text
CONFLICT (rename/rename): old renamed to a in HEAD and to b in refs/heads/side.
Automatic merge failed; fix conflicts and then commit the result.
exit 1
-- index
100644 46fc603 2	a
100644 46fc603 3	b
100644 8c954a4 1	old
-- stage 2 of a
^@binary line 1
(binary line 2 to 12)
ours
-- stage 3 of b
^@binary line 1
(binary line 2 to 12)
ours
-- stage 1 of old
^@binary line 1
(binary line 2 to 12)
-- file a
^@binary line 1
(binary line 2 to 12)
ours
-- file b
^@binary line 1
(binary line 2 to 12)
ours
-- AUTO_MERGE
100644 blob 46fc603	a
100644 blob 46fc603	b
-- MERGE_MSG
Merge branch 'refs/heads/side'

# Conflicts:
#	a
#	b
#	old
```

### A8 binary, two edits, ours made a program (merge `merge` style)

```text
warning: Cannot merge binary files: old (HEAD:a vs. refs/heads/side:b)
Auto-merging old
CONFLICT (rename/rename): old renamed to a in HEAD and to b in refs/heads/side.
Automatic merge failed; fix conflicts and then commit the result.
exit 1
-- index
100755 46fc603 2	a
100644 e4d5e04 3	b
100644 8c954a4 1	old
-- stage 2 of a
^@binary line 1
(binary line 2 to 12)
ours
-- stage 3 of b
^@binary line 1
(binary line 2 to 12)
theirs
-- stage 1 of old
^@binary line 1
(binary line 2 to 12)
-- file a
^@binary line 1
(binary line 2 to 12)
ours
-- file b
^@binary line 1
(binary line 2 to 12)
theirs
-- AUTO_MERGE
100755 blob 46fc603	a
100644 blob e4d5e04	b
-- MERGE_MSG
Merge branch 'refs/heads/side'

# Conflicts:
#	a
#	b
#	old
```

### A9 binary, two edits, and the modes

Eight runs with a base of mode 644 and eight with 755: ours moved to `a` or to `d`, their side to the other name, and each side with
either mode. The names make no difference. "ours" and "theirs" is whose content is staged.

| Base | Ours | Theirs | At our name (stage 2) | At their name (stage 3) |
|---|---|---|---|---|
| 644 | 644 | 644 | 644 ours | 644 theirs |
| 644 | 644 | 755 | **755** ours | 755 **ours** |
| 644 | 755 | 644 | 755 ours | 644 theirs |
| 644 | 755 | 755 | 755 ours | 755 theirs |
| 755 | 755 | 755 | 755 ours | 755 theirs |
| 755 | 755 | 644 | **644** ours | 644 **ours** |
| 755 | 644 | 755 | 644 ours | 755 theirs |
| 755 | 644 | 644 | 644 ours | 644 theirs |

So each name keeps its side's version, but where only their side changed the mode, both names have our content with their
mode. Their content is then in no stage, only in their commit. The output is that of A8 every time. (Ours adds a line behind the
conflict in this case: that the other version is only in that commit, with its short id.)
Tests: the binary cases of `a_file_moved_to_two_places_and_changed_is_laid_out_as_git_does`, and
`content_that_is_only_in_the_other_commit_is_named` for a changed mode.

## B: `old` moved to `new` by one side, another file added as `new` by the other

### B1 only moved (merge `merge` style)

```text
Auto-merging new
CONFLICT (add/add): Merge conflict in new
Automatic merge failed; fix conflicts and then commit the result.
exit 1
-- index
100644 c4edfa0 2	new
100644 970fc1e 3	new
-- stage 2 of new
(old line 0 to 9)
-- stage 3 of new
(added line 0 to 9)
-- file new
<<<<<<< HEAD
(old line 0 to 9)
=======
(added line 0 to 9)
>>>>>>> refs/heads/side
-- AUTO_MERGE
100644 blob f7e1767	new
-- MERGE_MSG
Merge branch 'refs/heads/side'

# Conflicts:
#	new
```

### B2 two edits of the moved file that merge (merge `merge` style)

```text
Auto-merging new
CONFLICT (add/add): Merge conflict in new
Auto-merging old
Automatic merge failed; fix conflicts and then commit the result.
exit 1
-- index
100644 3e321fa 2	new
100644 970fc1e 3	new
-- stage 2 of new
(old line 0 to 3)
ours
(old line 5 to 7)
theirs
old line 9
-- stage 3 of new
(added line 0 to 9)
-- file new
<<<<<<< HEAD
(old line 0 to 3)
ours
(old line 5 to 7)
theirs
old line 9
=======
(added line 0 to 9)
>>>>>>> refs/heads/side
-- AUTO_MERGE
100644 blob 413ec22	new
-- MERGE_MSG
Merge branch 'refs/heads/side'

# Conflicts:
#	new
```

### B3 two edits of the moved file in one place (merge `merge` style)

```text
CONFLICT (rename involved in collision): rename of old -> new has content conflicts AND collides with another path; this may result in nested conflict markers.
Auto-merging new
CONFLICT (add/add): Merge conflict in new
Auto-merging old
Automatic merge failed; fix conflicts and then commit the result.
exit 1
-- index
100644 e93964b 2	new
100644 970fc1e 3	new
-- stage 2 of new
(old line 0 to 3)
<<<<<<<< HEAD:new
ours
========
theirs
>>>>>>>> refs/heads/side:old
(old line 5 to 9)
-- stage 3 of new
(added line 0 to 9)
-- file new
<<<<<<< HEAD
(old line 0 to 3)
<<<<<<<< HEAD:new
ours
========
theirs
>>>>>>>> refs/heads/side:old
(old line 5 to 9)
=======
(added line 0 to 9)
>>>>>>> refs/heads/side
-- AUTO_MERGE
100644 blob a47164f	new
-- MERGE_MSG
Merge branch 'refs/heads/side'

# Conflicts:
#	new
```

### B3 two edits of the moved file in one place (pick `merge` style)

```text
CONFLICT (rename involved in collision): rename of old -> new has content conflicts AND collides with another path; this may result in nested conflict markers.
Auto-merging new
CONFLICT (add/add): Merge conflict in new
Auto-merging old
error: could not apply 67cc764... their work
exit 1
-- index
100644 90ff272 2	new
100644 970fc1e 3	new
-- stage 2 of new
(old line 0 to 3)
<<<<<<<< HEAD:new
ours
========
theirs
>>>>>>>> 67cc764 (their work):old
(old line 5 to 9)
-- stage 3 of new
(added line 0 to 9)
-- file new
<<<<<<< HEAD
(old line 0 to 3)
<<<<<<<< HEAD:new
ours
========
theirs
>>>>>>>> 67cc764 (their work):old
(old line 5 to 9)
=======
(added line 0 to 9)
>>>>>>> 67cc764 (their work)
-- AUTO_MERGE
100644 blob 6f09cc0	new
-- MERGE_MSG
their work

# Conflicts:
#	new
```

### B4 as B3, moved by their side (merge `merge` style)

```text
CONFLICT (rename involved in collision): rename of old -> new has content conflicts AND collides with another path; this may result in nested conflict markers.
Auto-merging new
CONFLICT (add/add): Merge conflict in new
Auto-merging old
Automatic merge failed; fix conflicts and then commit the result.
exit 1
-- index
100644 970fc1e 2	new
100644 8f0d1fb 3	new
-- stage 2 of new
(added line 0 to 9)
-- stage 3 of new
(old line 0 to 3)
<<<<<<<< HEAD:old
theirs
========
ours
>>>>>>>> refs/heads/side:new
(old line 5 to 9)
-- file new
<<<<<<< HEAD
(added line 0 to 9)
=======
(old line 0 to 3)
<<<<<<<< HEAD:old
theirs
========
ours
>>>>>>>> refs/heads/side:new
(old line 5 to 9)
>>>>>>> refs/heads/side
-- AUTO_MERGE
100644 blob 5ee8aa7	new
-- MERGE_MSG
Merge branch 'refs/heads/side'

# Conflicts:
#	new
```

### B3 two edits of the moved file in one place (merge `diff3` style)

```text
CONFLICT (rename involved in collision): rename of old -> new has content conflicts AND collides with another path; this may result in nested conflict markers.
Auto-merging new
CONFLICT (add/add): Merge conflict in new
Auto-merging old
Automatic merge failed; fix conflicts and then commit the result.
exit 1
-- index
100644 595a4c0 2	new
100644 970fc1e 3	new
-- stage 2 of new
(old line 0 to 3)
<<<<<<<< HEAD:new
ours
|||||||| 807b0da:old
old line 4
========
theirs
>>>>>>>> refs/heads/side:old
(old line 5 to 9)
-- stage 3 of new
(added line 0 to 9)
-- file new
<<<<<<< HEAD
(old line 0 to 3)
<<<<<<<< HEAD:new
ours
|||||||| 807b0da:old
old line 4
========
theirs
>>>>>>>> refs/heads/side:old
(old line 5 to 9)
||||||| 807b0da
=======
(added line 0 to 9)
>>>>>>> refs/heads/side
-- AUTO_MERGE
100644 blob 7221354	new
-- MERGE_MSG
Merge branch 'refs/heads/side'

# Conflicts:
#	new
```

### B5 deleted on their side (merge `merge` style)

```text
CONFLICT (rename/delete): old renamed to new in HEAD, but deleted in refs/heads/side.
Auto-merging new
CONFLICT (add/add): Merge conflict in new
Automatic merge failed; fix conflicts and then commit the result.
exit 1
-- index
100644 7c2b690 2	new
100644 970fc1e 3	new
-- stage 2 of new
(old line 0 to 3)
ours
(old line 5 to 9)
-- stage 3 of new
(added line 0 to 9)
-- file new
<<<<<<< HEAD
(old line 0 to 3)
ours
(old line 5 to 9)
=======
(added line 0 to 9)
>>>>>>> refs/heads/side
-- AUTO_MERGE
100644 blob 628c0aa	new
-- MERGE_MSG
Merge branch 'refs/heads/side'

# Conflicts:
#	new
```

### B6 the added file is nearly the moved one (merge `merge` style)

```text
Auto-merging new
CONFLICT (add/add): Merge conflict in new
Automatic merge failed; fix conflicts and then commit the result.
exit 1
-- index
100644 c4edfa0 2	new
100644 a5f08ad 3	new
-- stage 2 of new
(old line 0 to 9)
-- stage 3 of new
(old line 0 to 5)
near
(old line 7 to 9)
-- file new
(old line 0 to 5)
<<<<<<< HEAD
old line 6
=======
near
>>>>>>> refs/heads/side
(old line 7 to 9)
-- AUTO_MERGE
100644 blob dc1f384	new
-- MERGE_MSG
Merge branch 'refs/heads/side'

# Conflicts:
#	new
```

### B7 the added file is the moved one (merge `merge` style)

```text
Merge made by the 'ort' strategy.
exit 0
-- index
100644 c4edfa0 0	new
-- file new
(old line 0 to 9)
```

### B8 the moved file a program (merge `merge` style)

```text
Auto-merging new
CONFLICT (add/add): Merge conflict in new
Automatic merge failed; fix conflicts and then commit the result.
exit 1
-- index
100755 c4edfa0 2	new
100644 970fc1e 3	new
-- stage 2 of new
(old line 0 to 9)
-- stage 3 of new
(added line 0 to 9)
-- file new
<<<<<<< HEAD
(old line 0 to 9)
=======
(added line 0 to 9)
>>>>>>> refs/heads/side
-- AUTO_MERGE
100755 blob f7e1767	new
-- MERGE_MSG
Merge branch 'refs/heads/side'

# Conflicts:
#	new
```

### B9 the added file a program (merge `merge` style)

```text
Auto-merging new
CONFLICT (add/add): Merge conflict in new
Automatic merge failed; fix conflicts and then commit the result.
exit 1
-- index
100644 c4edfa0 2	new
100755 970fc1e 3	new
-- stage 2 of new
(old line 0 to 9)
-- stage 3 of new
(added line 0 to 9)
-- file new
<<<<<<< HEAD
(old line 0 to 9)
=======
(added line 0 to 9)
>>>>>>> refs/heads/side
-- AUTO_MERGE
100644 blob f7e1767	new
-- MERGE_MSG
Merge branch 'refs/heads/side'

# Conflicts:
#	new
```

## C: `old` moved to `new` by us, `old2` moved to `new` by them

The lines of `old2` are `two line 0` to `two line 9`.

### C1 only moved (merge `merge` style)

```text
Auto-merging new
CONFLICT (add/add): Merge conflict in new
Automatic merge failed; fix conflicts and then commit the result.
exit 1
-- index
100644 c4edfa0 2	new
100644 eed6387 3	new
-- stage 2 of new
(old line 0 to 9)
-- stage 3 of new
(two line 0 to 9)
-- file new
<<<<<<< HEAD
(old line 0 to 9)
=======
(two line 0 to 9)
>>>>>>> refs/heads/side
-- AUTO_MERGE
100644 blob 7959225	new
-- MERGE_MSG
Merge branch 'refs/heads/side'

# Conflicts:
#	new
```

### C2 both edited in one place on both sides (merge `merge` style)

```text
CONFLICT (rename involved in collision): rename of old -> new has content conflicts AND collides with another path; this may result in nested conflict markers.
CONFLICT (rename involved in collision): rename of old2 -> new has content conflicts AND collides with another path; this may result in nested conflict markers.
Auto-merging new
CONFLICT (add/add): Merge conflict in new
Auto-merging old
Auto-merging old2
Automatic merge failed; fix conflicts and then commit the result.
exit 1
-- index
100644 e93964b 2	new
100644 2cb0e9d 3	new
-- stage 2 of new
(old line 0 to 3)
<<<<<<<< HEAD:new
ours
========
theirs
>>>>>>>> refs/heads/side:old
(old line 5 to 9)
-- stage 3 of new
(two line 0 to 3)
<<<<<<<< HEAD:old2
ours2
========
theirs2
>>>>>>>> refs/heads/side:new
(two line 5 to 9)
-- file new
<<<<<<< HEAD
(old line 0 to 3)
<<<<<<<< HEAD:new
ours
========
theirs
>>>>>>>> refs/heads/side:old
(old line 5 to 9)
=======
(two line 0 to 3)
<<<<<<<< HEAD:old2
ours2
========
theirs2
>>>>>>>> refs/heads/side:new
(two line 5 to 9)
>>>>>>> refs/heads/side
-- AUTO_MERGE
100644 blob f04030a	new
-- MERGE_MSG
Merge branch 'refs/heads/side'

# Conflicts:
#	new
```

### C3 each side deleted the other file (merge `merge` style)

```text
CONFLICT (rename/delete): old renamed to new in HEAD, but deleted in refs/heads/side.
CONFLICT (rename/delete): old2 renamed to new in refs/heads/side, but deleted in HEAD.
Auto-merging new
CONFLICT (add/add): Merge conflict in new
Automatic merge failed; fix conflicts and then commit the result.
exit 1
-- index
100644 c4edfa0 2	new
100644 eed6387 3	new
-- stage 2 of new
(old line 0 to 9)
-- stage 3 of new
(two line 0 to 9)
-- file new
<<<<<<< HEAD
(old line 0 to 9)
=======
(two line 0 to 9)
>>>>>>> refs/heads/side
-- AUTO_MERGE
100644 blob 7959225	new
-- MERGE_MSG
Merge branch 'refs/heads/side'

# Conflicts:
#	new
```

## R: refused here, though Git merges

### R1 we moved it; they have the same file at the new name and edited the old one (merge `merge` style)

```text
Merge made by the 'ort' strategy.
 new | 2 +-
 1 file changed, 1 insertion(+), 1 deletion(-)
exit 0
-- index
100644 99a5da4 0	new
-- file new
(old line 0 to 3)
EDITED
(old line 5 to 9)
```

### R2 we have the same file at the new name and edited the old one; they moved it (merge `merge` style)

```text
Merge made by the 'ort' strategy.
 old | 10 ----------
 1 file changed, 10 deletions(-)
 delete mode 100644 old
exit 0
-- index
100644 c4edfa0 0	new
-- file new
(old line 0 to 9)
```

### R3 the moved file in conflict (as B3), an empty file at the new name

Git takes the empty file for nothing: it ends with exit 0 and commits `new` with the markers in it, in each of the three styles.
The border is zero bytes and the same mode. These at the new name are a conflict with exit 1: a line end, a blank, `x` with and
without a line end, a NUL, a byte order mark, CR LF, the first line, the first four lines or the last line of the moved file, its
first marker line, the moved file without the edited line, its old version; an empty file with another mode too. When `old` was
deleted instead of edited, the conflict stays (rename/delete, without an add/add line), and that is laid out.

## The script

```sh
# usage: GIT=<git program> W=<empty folder> bash this
export HOME=$W GIT_CONFIG_NOSYSTEM=1 GIT_AUTHOR_NAME=a GIT_AUTHOR_EMAIL=a@example.com GIT_COMMITTER_NAME=a GIT_COMMITTER_EMAIL=a@example.com GIT_AUTHOR_DATE="1700000000 +0000" GIT_COMMITTER_DATE="1700000000 +0000"
g(){ "$GIT" "$@"; }
# runs of untouched lines are printed in one line
short(){ LC_ALL=C awk 'function out(){ if(w!="") print (a==b)? w" line "a : "("w" line "a" to "b")"; w="" }
 /^[a-z]+ line [0-9]+$/{ if($1==w && $3==b+1){b=$3;next} out(); w=$1;a=b=$3; next } { out(); print } END{ out() }' | cat -v; }
t(){ for i in 0 1 2 3 4 5 6 7 8 9; do eval "x=\${L$i:-}"; echo "${x:-$P line $i}"; done; } # P prefix, L<i> replaced lines
f(){ local n=$1; shift; mkdir -p "$(dirname "$n")"; ( P=old; for a; do export "$a"; done; t ) > "$n"; }
shape(){ # name, base fn, ours fn, theirs fn
 for how in merge pick; do
 rm -rf $W/r; g init -q -b main $W/r; cd $W/r; g config merge.conflictstyle ${STYLE:-merge}; echo k>k
 $2; g add -A; g commit -qm base; g switch -qc side; $4; g add -A; g commit -qm "their work"; g switch -q main; $3; g add -A; g commit -qm ours
 echo "######## $1 ($how, ${STYLE:-merge})"
 if [ $how = merge ]; then g merge --no-edit refs/heads/side 2>&1; else g -c advice.mergeConflict=false cherry-pick side 2>&1; fi; echo "exit $?"
 echo "-- index"; g ls-files -s | grep -v "	k$" | sed 's/^\(......\) \(.......\)[0-9a-f]*/\1 \2/'
 g ls-files -u | while read m id s n; do echo "-- stage $s of $n"; g cat-file blob $id | short; done
 for x in $(g ls-files -o --exclude-standard; g ls-files | sort -u); do [ -f "$x" ] && [ "$x" != k ] && { echo "-- file $x"; short < "$x"; }; done
 [ -e .git/AUTO_MERGE ] && { echo "-- AUTO_MERGE"; g ls-tree -r --abbrev=7 AUTO_MERGE | grep -v "	k$"; }
 [ -e .git/MERGE_MSG ] && { echo "-- MERGE_MSG"; cat .git/MERGE_MSG; }
 [ $how = merge ] && [ -n "$NOPICK" ] && break
 done; }
b_old(){ f old; }
b_two(){ f old; f old2 P=two; }
mv_b(){ g mv old b; }
a4(){ g mv old a; f a L4=ours; }; b4(){ g mv old b; f b L4=theirs; }; b8(){ g mv old b; f b L8=theirs; }; bsame(){ g mv old b; f b L4=ours; }
NOPICK=1
shape "A1 one edit" b_old a4 mv_b
shape "A2 the same edit on both sides" b_old a4 bsame
shape "A3 two edits that merge" b_old a4 b8
NOPICK= shape "A4 two edits in one place" b_old a4 b4
STYLE=diff3 shape "A4 two edits in one place" b_old a4 b4
x1(){ g mv old a; chmod +x a; }; x2(){ g mv old b; chmod +x b; }; x4(){ a4; chmod +x a; }
shape "A5 made a program on our side" b_old x1 mv_b
shape "A6 made a program on our side, two edits in one place" b_old x4 b4
bb(){ (f old; printf '\0'; for i in 1 2 3 4 5 6 7 8 9 10 11 12; do echo "binary line $i"; done) > old.tmp; mv old.tmp old; }
ba(){ g mv old a; echo ours >> a; }; bt(){ g mv old b; echo theirs >> b; }; bax(){ ba; chmod +x a; }
shape "A7 binary, one edit" bb ba mv_b
shape "A8 binary, two edits, ours made a program" bb bax bt
mvn(){ g mv old new; }; mvn4(){ g mv old new; f new L4=ours; }
add(){ f new P=added; }; add4(){ add; f old L4=theirs; }; add8(){ add; f old L8=theirs; }; addrm(){ add; g rm -q old; }
shape "B1 only moved" b_old mvn add
shape "B2 two edits of the moved file that merge" b_old mvn4 add8
NOPICK= shape "B3 two edits of the moved file in one place" b_old mvn4 add4
shape "B4 as B3, moved by their side" b_old add4 mvn4
STYLE=diff3 shape "B3 two edits of the moved file in one place" b_old mvn4 add4
shape "B5 deleted on their side" b_old mvn4 addrm
near(){ f new L6=near; }; shape "B6 the added file is nearly the moved one" b_old mvn near
same(){ f new; }; shape "B7 the added file is the moved one" b_old mvn same
x(){ mvn; chmod +x new; }; shape "B8 the moved file a program" b_old x add
xa(){ add; chmod +x new; }; shape "B9 the added file a program" b_old mvn xa
n1(){ g mv old new; f new L4=ours; f old2 P=two L4=ours2; }; n2(){ g mv old2 new; f new P=two L4=theirs2; f old L4=theirs; }
n1c(){ g mv old new; }; n2c(){ g mv old2 new; }
shape "C1 only moved" b_two n1c n2c
shape "C2 both edited in one place on both sides" b_two n1 n2
d1(){ g mv old new; g rm -q old2; }; d2(){ g mv old2 new; g rm -q old; }
shape "C3 each side deleted the other file" b_two d1 d2
both(){ f new; f old L4=EDITED; }
shape "R1 we moved it; they have the same file at the new name and edited the old one" b_old mvn both
shape "R2 we have the same file at the new name and edited the old one; they moved it" b_old both mvn
```
