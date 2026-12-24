# The sparse index: what Git 2.56.1 leaves in the index file

Every line below was recorded by running Git 2.56.1 on Linux in disposable repositories. Nothing here comes from Git's source.

**The repository.** `main` holds `top.txt` (text `top`), `in/a.txt` (`a`), `in/deep/b.txt` (`b`), `out/c.txt` (`c`), `out/d.txt` (`d`), `out/deep/e.txt` (`e`), `far/g.txt` and `far/x/f.txt`.
`core.sparseCheckout` and `core.sparseCheckoutCone` are on, the pattern file is `/*`, `!/*/`, `/in/`; so `out/` is left out: its entries have the
skip-worktree bit and its files are not on the disk.
`index.sparse` is on unless a case says otherwise. The branches begin at `main`: `many` (`in/a.txt` is `a2`, `out/c.txt` is `c2`, new `out/new.txt`), `clash`
(`in/a.txt` and `out/deep/e.txt` are `theirs`), `clashout` (`out/c.txt` is `theirs`).

**How to read a case.** Each command line that does not begin with "Then" starts from a fresh copy of the state under "Before". Listed are only the
parts that a command changed: files (`name='text'`, `\n` is a new line), index (`bit`: the entry has the skip-worktree bit in the index file; `stage`: a
conflict), `git status --porcelain -uall`, HEAD (branch and the subject of its commit), and what is left in the Git folder. `mine` is a person's text.
`<id>` and `<folder>` stand for a commit and a path. The list of changed files that a merge prints is left out. "The same" in a title means the case before it.
"The patterns now hold" or "no longer hold" means that the pattern file was replaced afterwards, without `git sparse-checkout reapply`.

**CHANGED OR GONE** marks a command after which a person's file or link is no longer there with its content, and is in no stash either.

"In the index file" was read from the bytes of the file (version 2 or 3), not asked of Git. "Marked as sparse": the file has the extension `sdir`.


## 1. `index.sparse` is on: what each command leaves in the index file

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

`git status --short`: exit 0
- nothing changed
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

`git switch many`: exit 0
- files `in/a.txt='a2'  in/deep/b.txt='b'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a2'  in/deep/b.txt='b'  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- HEAD: many many
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

`git merge --ff-only many`: exit 0
- standard output:
```
Updating <id>..<id>
Fast-forward
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a2'  in/deep/b.txt='b'  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- HEAD: main many
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

`git read-tree --reset HEAD`: exit 0
- nothing changed
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

`git stash push`: exit 0
- standard output:
```
No local changes to save
```
- nothing changed
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

`git merge --no-edit clash`: exit 0
- standard output:
```
Updating <id>..<id>
Fast-forward
```
- files `in/a.txt='theirs'  in/deep/b.txt='b'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='theirs'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='theirs' bit  top.txt='top'`
- HEAD: main clash
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

`git cherry-pick clash`: exit 0
- standard output:
```
[main <id>] clash
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- files `in/a.txt='theirs'  in/deep/b.txt='b'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='theirs'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='theirs' bit  top.txt='top'`
- HEAD: main clash
- in the Git folder: AUTO_MERGE
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

## 2. `in/a.txt` is edited

Before: files `in/a.txt='mine'  in/deep/b.txt='b'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M in/a.txt']`
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

`git add -A`: exit 0
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='mine'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['M  in/a.txt']`
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

Then `git commit -qm x`: exit 0
- status `[]`
- HEAD: main x
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

`git add -A -- in/a.txt`: exit 0
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='mine'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['M  in/a.txt']`
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- status `[]`
- stashes: 1
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

Then `git stash apply --index stash@{0}`: exit 0
- files `in/a.txt='mine'  in/deep/b.txt='b'  top.txt='top'`
- status `[' M in/a.txt']`
- in the Git folder: AUTO_MERGE
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

## 3. `in/a.txt` is staged

Before: files `in/a.txt='mine'  in/deep/b.txt='b'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='mine'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['M  in/a.txt']`
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

`git restore --staged in/a.txt`: exit 0
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M in/a.txt']`
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

`git commit -qm x`: exit 0
- status `[]`
- HEAD: main x
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

## 4. `out/c.txt` is there again and edited

Before: files `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='mine'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M out/c.txt']`
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

`git status --short`: exit 0
- standard output:
```
M out/c.txt
```
- standard error:
```
(Git's advice that the sparse index is expanding)
```
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/c.txt  out/d.txt bit  out/deep/ (folder entry) bit  top.txt`, marked as sparse

`git add -A`: exit 0
- standard error:
```
(Git's advice that the sparse index is expanding)
```
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/c.txt  out/d.txt bit  out/deep/ (folder entry) bit  top.txt`, marked as sparse

`git switch many`: exit 1
- standard error:
```
(Git's advice that the sparse index is expanding)
error: Your local changes to the following files would be overwritten by checkout:
	out/c.txt
Please commit your changes or stash them before you switch branches.
Aborting
```
- nothing changed
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- standard error:
```
(Git's advice that the sparse index is expanding)
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- status `[]`
- stashes: 1
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/c.txt bit  out/d.txt bit  out/deep/ (folder entry) bit  top.txt`, marked as sparse

Then `git stash apply --index stash@{0}`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='mine'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M out/c.txt']`
- in the Git folder: AUTO_MERGE
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/c.txt  out/d.txt bit  out/deep/ (folder entry) bit  top.txt`, marked as sparse

## 5. `out/deep/e.txt` is there again and clean

Before: files `in/a.txt='a'  in/deep/b.txt='b'  out/deep/e.txt='e'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

`git add -A`: exit 0
- standard error:
```
(Git's advice that the sparse index is expanding)
```
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e'  top.txt='top'`
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/c.txt bit  out/d.txt bit  out/deep/e.txt  top.txt`, marked as sparse

`git switch many`: exit 0
- standard error:
```
(Git's advice that the sparse index is expanding)
Switched to branch 'many'
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a2'  in/deep/b.txt='b'  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- HEAD: many many
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

## 6. On `many`: a merge with `clash` conflicts in `in/a.txt` and changes `out/deep/e.txt`

Before: files `in/a.txt='a2'  in/deep/b.txt='b'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a2'  in/deep/b.txt='b'  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

`git merge --no-edit clash`: exit 1
- standard output:
```
Auto-merging in/a.txt
CONFLICT (content): Merge conflict in in/a.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='<<<<<<< HEAD\na2\n=======\ntheirs\n>>>>>>> clash'  in/deep/b.txt='b'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a' stage 1  in/a.txt='a2' stage 2  in/a.txt='theirs' stage 3  in/deep/b.txt='b'  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='theirs' bit  out/new.txt='new' bit  top.txt='top'`
- status `['UU in/a.txt', 'M  out/deep/e.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE
- in the index file: `far/ (folder entry) bit  in/a.txt stage 1  in/a.txt stage 2  in/a.txt stage 3  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

Then `git checkout --theirs -- in/a.txt`: exit 0
- files `in/a.txt='theirs'  in/deep/b.txt='b'  top.txt='top'`
- in the index file: `far/ (folder entry) bit  in/a.txt stage 1  in/a.txt stage 2  in/a.txt stage 3  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

Then `git add -A -- in/a.txt`: exit 0
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='theirs'  in/deep/b.txt='b'  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='theirs' bit  out/new.txt='new' bit  top.txt='top'`
- status `['M  in/a.txt', 'M  out/deep/e.txt']`
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

Then `git commit --no-edit`: exit 0
- standard output:
```
[many <id>] Merge branch 'clash' into many
```
- status `[]`
- HEAD: many Merge branch 'clash' into many
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

`git merge --no-edit clash`: exit 1
- standard output:
```
Auto-merging in/a.txt
CONFLICT (content): Merge conflict in in/a.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='<<<<<<< HEAD\na2\n=======\ntheirs\n>>>>>>> clash'  in/deep/b.txt='b'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a' stage 1  in/a.txt='a2' stage 2  in/a.txt='theirs' stage 3  in/deep/b.txt='b'  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='theirs' bit  out/new.txt='new' bit  top.txt='top'`
- status `['UU in/a.txt', 'M  out/deep/e.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE
- in the index file: `far/ (folder entry) bit  in/a.txt stage 1  in/a.txt stage 2  in/a.txt stage 3  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

Then `git merge --abort`: exit 0
- files `in/a.txt='a2'  in/deep/b.txt='b'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a2'  in/deep/b.txt='b'  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

## 7. On `many`: a merge with `clashout` conflicts in `out/c.txt`

Before: files `in/a.txt='a2'  in/deep/b.txt='b'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a2'  in/deep/b.txt='b'  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

`git merge --no-edit clashout`: exit 1
- standard output:
```
Auto-merging out/c.txt
CONFLICT (content): Merge conflict in out/c.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- standard error:
```
(Git's advice that the sparse index is expanding)
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  out/c.txt='<<<<<<< HEAD\nc2\n=======\ntheirs\n>>>>>>> clashout'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a2'  in/deep/b.txt='b'  out/c.txt='c' stage 1  out/c.txt='c2' stage 2  out/c.txt='theirs' stage 3  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `['UU out/c.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE
- in the index file: `far/g.txt bit  far/x/f.txt bit  in/a.txt  in/deep/b.txt  out/c.txt stage 1  out/c.txt stage 2  out/c.txt stage 3  out/d.txt bit  out/deep/e.txt bit  out/new.txt bit  top.txt`

Then `git merge --abort`: exit 0
- files `in/a.txt='a2'  in/deep/b.txt='b'  out/c.txt='c2'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a2'  in/deep/b.txt='b'  out/c.txt='c2'  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/c.txt  out/d.txt bit  out/deep/ (folder entry) bit  out/new.txt bit  top.txt`, marked as sparse

Then `git add -A`: exit 0
- nothing changed
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/c.txt  out/d.txt bit  out/deep/ (folder entry) bit  out/new.txt bit  top.txt`, marked as sparse

`git merge --no-edit clashout`: exit 1
- standard output:
```
Auto-merging out/c.txt
CONFLICT (content): Merge conflict in out/c.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- standard error:
```
(Git's advice that the sparse index is expanding)
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  out/c.txt='<<<<<<< HEAD\nc2\n=======\ntheirs\n>>>>>>> clashout'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a2'  in/deep/b.txt='b'  out/c.txt='c' stage 1  out/c.txt='c2' stage 2  out/c.txt='theirs' stage 3  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `['UU out/c.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE
- in the index file: `far/g.txt bit  far/x/f.txt bit  in/a.txt  in/deep/b.txt  out/c.txt stage 1  out/c.txt stage 2  out/c.txt stage 3  out/d.txt bit  out/deep/e.txt bit  out/new.txt bit  top.txt`

Then `git add -A --sparse -- out/c.txt`: exit 0
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a2'  in/deep/b.txt='b'  out/c.txt='<<<<<<< HEAD\nc2\n=======\ntheirs\n>>>>>>> clashout'  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `['M  out/c.txt']`
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/c.txt  out/d.txt bit  out/deep/ (folder entry) bit  out/new.txt bit  top.txt`, marked as sparse

Then `git commit --no-edit`: exit 0
- standard output:
```
[many <id>] Merge branch 'clashout' into many
```
- status `[]`
- HEAD: many Merge branch 'clashout' into many
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/c.txt  out/d.txt bit  out/deep/ (folder entry) bit  out/new.txt bit  top.txt`, marked as sparse

## 8. The index is full although `index.sparse` is on (the setting came later)

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`
- in the index file: `far/g.txt bit  far/x/f.txt bit  in/a.txt  in/deep/b.txt  out/c.txt bit  out/d.txt bit  out/deep/e.txt bit  top.txt`

`git status --short`: exit 0
- nothing changed
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

`git add -A`: exit 0
- nothing changed
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

`git switch many`: exit 0
- files `in/a.txt='a2'  in/deep/b.txt='b'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a2'  in/deep/b.txt='b'  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- HEAD: many many
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

## 9. The index is collapsed although `index.sparse` is off now

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

`git status --short`: exit 0
- standard error:
```
(Git's advice that the sparse index is expanding)
```
- nothing changed
- in the index file: `far/g.txt bit  far/x/f.txt bit  in/a.txt  in/deep/b.txt  out/c.txt bit  out/d.txt bit  out/deep/e.txt bit  top.txt`

`git add -A`: exit 0
- standard error:
```
(Git's advice that the sparse index is expanding)
```
- nothing changed
- in the index file: `far/g.txt bit  far/x/f.txt bit  in/a.txt  in/deep/b.txt  out/c.txt bit  out/d.txt bit  out/deep/e.txt bit  top.txt`

`git switch many`: exit 0
- standard error:
```
(Git's advice that the sparse index is expanding)
Switched to branch 'many'
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a2'  in/deep/b.txt='b'  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- HEAD: many many
- in the index file: `far/g.txt bit  far/x/f.txt bit  in/a.txt  in/deep/b.txt  out/c.txt bit  out/d.txt bit  out/deep/e.txt bit  out/new.txt bit  top.txt`

## 10. The index is collapsed and the patterns are no longer cone patterns

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

`git status --short`: exit 0
- standard error:
```
(Git's advice that the sparse index is expanding)
```
- nothing changed
- in the index file: `far/g.txt bit  far/x/f.txt bit  in/a.txt  in/deep/b.txt  out/c.txt bit  out/d.txt bit  out/deep/e.txt bit  top.txt`

`git switch many`: exit 0
- standard error:
```
(Git's advice that the sparse index is expanding)
Switched to branch 'many'
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a2'  in/deep/b.txt='b'  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- HEAD: many many
- in the index file: `far/g.txt bit  far/x/f.txt bit  in/a.txt  in/deep/b.txt  out/c.txt bit  out/d.txt bit  out/deep/e.txt bit  out/new.txt bit  top.txt`

## 11. A worktree is added

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `far/g.txt='g' bit  far/x/f.txt='f' bit  in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

`git worktree add -q -b new <folder>/wt HEAD`: exit 0
- nothing changed
- in the index file: `far/ (folder entry) bit  in/a.txt  in/deep/b.txt  out/ (folder entry) bit  top.txt`, marked as sparse

## Not shown by a run, so not in this sheet

Index version 4, a split index, SHA-256 and reftable repositories, submodules, a partial clone, Windows and macOS.
