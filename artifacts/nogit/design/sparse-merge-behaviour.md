# Merge and cherry-pick in a sparse checkout: what Git 2.56.1 does

Every line below was recorded by running Git 2.56.1 on Linux in disposable repositories. Nothing here comes from Git's source.

**The repository.** `main` holds `top.txt` (text `top`), `in/a.txt` (`a`), `in/deep/b.txt` (`b`), `out/c.txt` (`c`), `out/d.txt` (`d`), `out/deep/e.txt` (`e`), and `in/m.txt` and `out/m.txt` (the lines 1 to 5).
`core.sparseCheckout` and `core.sparseCheckoutCone` are on, the pattern file is `/*`, `!/*/`, `/in/`; so `out/` is left out: its entries have the
skip-worktree bit and its files are not on the disk.

After that start `main` got a commit `ours`: line 1 of `in/m.txt` and of `out/m.txt` is `ours`, and `out/both.txt` (`ours`) is new. The other branches begin at the start:

| Branch | Its one commit |
| --- | --- |
| `plain` | `in/a.txt` is `a2`, `out/c.txt` is `c2`, new `in/new.txt` and `out/new.txt`, without `out/d.txt` |
| `content` | line 5 of `in/m.txt` and `out/m.txt` is `theirs` |
| `outside` | line 1 of `out/m.txt` is `theirs`, `in/a.txt` is `a2` |
| `inside` | line 1 of `in/m.txt` is `theirs`, `out/c.txt` is `c2` |
| `deleted` | without `out/m.txt` |
| `added` | new `out/both.txt` (`theirs`) |
| `movedin`, `movedout` | `out/m.txt` moved to `in/r.txt`; `in/m.txt` moved to `out/r.txt` |

**How to read a case.** Each command line that does not begin with "Then" starts from a fresh copy of the state under "Before". Listed are only the
parts that a command changed: files (`name='text'`, `\n` is a new line), index (`bit`: the entry has the skip-worktree bit in the index file; `stage`: a
conflict), `git status --porcelain -uall`, HEAD (branch and the subject of its commit), and what is left in the Git folder. `mine` is a person's text.
`<id>` and `<folder>` stand for a commit and a path. The list of changed files that a merge prints is left out. "The same" in a title means the case before it.
"The patterns now hold" or "no longer hold" means that the pattern file was replaced afterwards, without `git sparse-checkout reapply`.

**CHANGED OR GONE** marks a command after which a person's file or link is no longer there with its content, and is in no stash either.


## 1. `plain`: no conflict, new, changed and deleted files on both sides of the border

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --ff --no-edit plain`: exit 0
- standard output:
```
Merge made by the 'ort' strategy.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/new.txt='new' bit  top.txt='top'`
- HEAD: main Merge branch 'plain'

`git cherry-pick plain`: exit 0
- standard output:
```
[main <id>] plain
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/new.txt='new' bit  top.txt='top'`
- HEAD: main plain
- in the Git folder: AUTO_MERGE

## 2. `content`: both sides changed other lines of `in/m.txt` and `out/m.txt`

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --ff --no-edit content`: exit 0
- standard output:
```
Auto-merging in/m.txt
Auto-merging out/m.txt
Merge made by the 'ort' strategy.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\ntheirs'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\ntheirs'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\ntheirs' bit  top.txt='top'`
- HEAD: main Merge branch 'content'

`git cherry-pick content`: exit 0
- standard output:
```
Auto-merging in/m.txt
Auto-merging out/m.txt
[main <id>] content
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\ntheirs'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\ntheirs'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\ntheirs' bit  top.txt='top'`
- HEAD: main content
- in the Git folder: AUTO_MERGE

## 3. `outside`: a conflict in the left-out `out/m.txt`

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --ff --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then `git merge --abort`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- status `[]`

`git cherry-pick outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
```
- standard error:
```
error: could not apply <id>... outside
(Git's advice on how to go on after a conflict)
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> 550be44 (outside)\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: CHERRY_PICK_HEAD, AUTO_MERGE

Then `git cherry-pick --abort`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- status `[]`

## 4. The same, and then it is resolved the way the app does it: take a side, stage, commit

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --ff --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then `git checkout --ours -- out/m.txt`: exit 0
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`

Then `git add -A -- out/m.txt`: exit 1
- standard error:
```
The following paths and/or pathspecs matched paths that exist
outside of your sparse-checkout definition, so will not be
updated in the index:
out/m.txt
hint: If you intend to update such entries, try one of the following:
hint: * Use the --sparse option.
hint: * Disable or modify the sparsity rules.
hint: Disable this message with "git config set advice.updateSparsePath false"
```
- nothing changed

Then `git commit --no-edit`: exit 128
- standard output:
```
U	out/m.txt
```
- standard error:
```
error: Committing is not possible because you have unmerged files.
hint: Fix them up in the work tree, and then use 'git add/rm <file>'
hint: as appropriate to mark resolution and make a commit.
fatal: Exiting because of an unresolved conflict.
```
- nothing changed

`git merge --ff --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then `git checkout --theirs -- out/m.txt`: exit 0
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='theirs\n2\n3\n4\n5'  top.txt='top'`

Then `git add -A -- out/m.txt`: exit 1
- standard error:
```
The following paths and/or pathspecs matched paths that exist
outside of your sparse-checkout definition, so will not be
updated in the index:
out/m.txt
hint: If you intend to update such entries, try one of the following:
hint: * Use the --sparse option.
hint: * Disable or modify the sparsity rules.
hint: Disable this message with "git config set advice.updateSparsePath false"
```
- nothing changed

Then `git add -A --sparse -- out/m.txt`: exit 0
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='theirs\n2\n3\n4\n5'  top.txt='top'`
- status `['M  in/a.txt', 'M  out/m.txt']`

Then `git commit --no-edit`: exit 0
- standard output:
```
[main <id>] Merge branch 'outside'
```
- status `[]`
- HEAD: main Merge branch 'outside'

`git merge --ff --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person writes `resolved` into `out/m.txt`

Then `git add -A --sparse -- out/m.txt`: exit 0
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='resolved'  top.txt='top'`
- status `['M  in/a.txt', 'M  out/m.txt']`

Then `git commit --no-edit`: exit 0
- standard output:
```
[main <id>] Merge branch 'outside'
```
- status `[]`
- HEAD: main Merge branch 'outside'

`git cherry-pick outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
```
- standard error:
```
error: could not apply <id>... outside
(Git's advice on how to go on after a conflict)
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> 550be44 (outside)\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: CHERRY_PICK_HEAD, AUTO_MERGE

Then a person writes `resolved` into `out/m.txt`

Then `git add -A --sparse -- out/m.txt`: exit 0
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='resolved'  top.txt='top'`
- status `['M  in/a.txt', 'M  out/m.txt']`

Then `git cherry-pick --continue`: exit 0
- standard output:
```
[main <id>] outside
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- status `[]`
- HEAD: main outside

`git cherry-pick outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
```
- standard error:
```
error: could not apply <id>... outside
(Git's advice on how to go on after a conflict)
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> 550be44 (outside)\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: CHERRY_PICK_HEAD, AUTO_MERGE

Then `git cherry-pick --skip`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- status `[]`

## 5. `inside`: a conflict in `in/m.txt`, and the left-out `out/c.txt` changes

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --ff --no-edit inside`: exit 1
- standard output:
```
Auto-merging in/m.txt
CONFLICT (content): Merge conflict in in/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> inside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='1\n2\n3\n4\n5' stage 1  in/m.txt='ours\n2\n3\n4\n5' stage 2  in/m.txt='theirs\n2\n3\n4\n5' stage 3  out/both.txt='ours' bit  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `['UU in/m.txt', 'M  out/c.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then `git merge --abort`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git cherry-pick inside`: exit 1
- standard output:
```
Auto-merging in/m.txt
CONFLICT (content): Merge conflict in in/m.txt
```
- standard error:
```
error: could not apply <id>... inside
(Git's advice on how to go on after a conflict)
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> e5ca364 (inside)\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='1\n2\n3\n4\n5' stage 1  in/m.txt='ours\n2\n3\n4\n5' stage 2  in/m.txt='theirs\n2\n3\n4\n5' stage 3  out/both.txt='ours' bit  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `['UU in/m.txt', 'M  out/c.txt']`
- in the Git folder: CHERRY_PICK_HEAD, AUTO_MERGE

Then `git cherry-pick --abort`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --ff --no-edit inside`: exit 1
- standard output:
```
Auto-merging in/m.txt
CONFLICT (content): Merge conflict in in/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> inside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='1\n2\n3\n4\n5' stage 1  in/m.txt='ours\n2\n3\n4\n5' stage 2  in/m.txt='theirs\n2\n3\n4\n5' stage 3  out/both.txt='ours' bit  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `['UU in/m.txt', 'M  out/c.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person writes `resolved` into `in/m.txt`

Then `git add -A -- in/m.txt`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='resolved'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `['M  in/m.txt', 'M  out/c.txt']`

Then `git commit --no-edit`: exit 0
- standard output:
```
[main <id>] Merge branch 'inside'
```
- status `[]`
- HEAD: main Merge branch 'inside'

`git cherry-pick inside`: exit 1
- standard output:
```
Auto-merging in/m.txt
CONFLICT (content): Merge conflict in in/m.txt
```
- standard error:
```
error: could not apply <id>... inside
(Git's advice on how to go on after a conflict)
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> e5ca364 (inside)\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='1\n2\n3\n4\n5' stage 1  in/m.txt='ours\n2\n3\n4\n5' stage 2  in/m.txt='theirs\n2\n3\n4\n5' stage 3  out/both.txt='ours' bit  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `['UU in/m.txt', 'M  out/c.txt']`
- in the Git folder: CHERRY_PICK_HEAD, AUTO_MERGE

Then a person writes `resolved` into `in/m.txt`

Then `git add -A -- in/m.txt`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='resolved'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `['M  in/m.txt', 'M  out/c.txt']`

Then `git cherry-pick --continue`: exit 0
- standard output:
```
[main <id>] inside
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- status `[]`
- HEAD: main inside

## 6. `deleted`: the other side deleted the left-out `out/m.txt`, which ours changed

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --ff --no-edit deleted`: exit 1
- standard output:
```
CONFLICT (modify/delete): out/m.txt deleted in deleted and modified in HEAD.  Version HEAD of out/m.txt left in tree.
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  top.txt='top'`
- status `['UD out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then `git merge --abort`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- status `[]`

`git cherry-pick deleted`: exit 1
- standard output:
```
CONFLICT (modify/delete): out/m.txt deleted in <id> (deleted) and modified in HEAD.  Version HEAD of out/m.txt left in tree.
```
- standard error:
```
error: could not apply <id>... deleted
(Git's advice on how to go on after a conflict)
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  top.txt='top'`
- status `['UD out/m.txt']`
- in the Git folder: CHERRY_PICK_HEAD, AUTO_MERGE

Then `git cherry-pick --abort`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- status `[]`

`git merge --ff --no-edit deleted`: exit 1
- standard output:
```
CONFLICT (modify/delete): out/m.txt deleted in deleted and modified in HEAD.  Version HEAD of out/m.txt left in tree.
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  top.txt='top'`
- status `['UD out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then `git add -A -- out/m.txt`: exit 1
- standard error:
```
The following paths and/or pathspecs matched paths that exist
outside of your sparse-checkout definition, so will not be
updated in the index:
out/m.txt
hint: If you intend to update such entries, try one of the following:
hint: * Use the --sparse option.
hint: * Disable or modify the sparsity rules.
hint: Disable this message with "git config set advice.updateSparsePath false"
```
- nothing changed

Then `git add -A --sparse -- out/m.txt`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- status `[]`

## 7. `added`: both sides added the left-out `out/both.txt`

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --ff --no-edit added`: exit 1
- standard output:
```
Auto-merging out/both.txt
CONFLICT (add/add): Merge conflict in out/both.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> added'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' stage 2  out/both.txt='theirs' stage 3  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `['AA out/both.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then `git merge --abort`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git cherry-pick added`: exit 1
- standard output:
```
Auto-merging out/both.txt
CONFLICT (add/add): Merge conflict in out/both.txt
```
- standard error:
```
error: could not apply <id>... added
(Git's advice on how to go on after a conflict)
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> 8782787 (added)'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' stage 2  out/both.txt='theirs' stage 3  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `['AA out/both.txt']`
- in the Git folder: CHERRY_PICK_HEAD, AUTO_MERGE

Then `git cherry-pick --abort`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

## 8. `movedin`: the other side moved `out/m.txt` to `in/r.txt`, ours changed it

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --ff --no-edit movedin`: exit 0
- standard output:
```
Merge made by the 'ort' strategy.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/r.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/r.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- HEAD: main Merge branch 'movedin'

`git cherry-pick movedin`: exit 0
- standard output:
```
[main <id>] movedin
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/r.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/r.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- HEAD: main movedin
- in the Git folder: AUTO_MERGE

## 9. `movedout`: the other side moved `in/m.txt` to `out/r.txt`, ours changed it

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --ff --no-edit movedout`: exit 0
- standard output:
```
Merge made by the 'ort' strategy.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/r.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- HEAD: main Merge branch 'movedout'

`git cherry-pick movedout`: exit 0
- standard output:
```
[main <id>] movedout
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/r.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- HEAD: main movedout
- in the Git folder: AUTO_MERGE

## 10. `out/m.txt` is there again and edited, and the other side changes it

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[' M out/m.txt']`

`git merge --ff --no-edit outside`: exit 2
- standard error:
```
error: Your local changes to the following files would be overwritten by merge:
	out/m.txt
Please commit your changes or stash them before you merge.
Aborting
Merge with strategy ort failed.
```
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- in the Git folder: AUTO_MERGE

`git cherry-pick outside`: exit 128
- standard error:
```
error: Your local changes to the following files would be overwritten by merge:
	out/m.txt
Please commit your changes or stash them before you merge.
Aborting
fatal: cherry-pick failed
```
- nothing changed

`git merge --ff --no-edit content`: exit 2
- standard error:
```
error: Your local changes to the following files would be overwritten by merge:
	out/m.txt
Please commit your changes or stash them before you merge.
Aborting
Merge with strategy ort failed.
```
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- in the Git folder: AUTO_MERGE

`git cherry-pick content`: exit 128
- standard error:
```
error: Your local changes to the following files would be overwritten by merge:
	out/m.txt
Please commit your changes or stash them before you merge.
Aborting
fatal: cherry-pick failed
```
- nothing changed

## 11. `out/m.txt` is there again and clean, and the other side changes it

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --ff --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then `git merge --abort`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- status `[]`

`git cherry-pick outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
```
- standard error:
```
error: could not apply <id>... outside
(Git's advice on how to go on after a conflict)
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: CHERRY_PICK_HEAD, AUTO_MERGE

Then `git cherry-pick --abort`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- status `[]`

`git merge --ff --no-edit content`: exit 0
- standard output:
```
Auto-merging in/m.txt
Auto-merging out/m.txt
Merge made by the 'ort' strategy.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\ntheirs'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\ntheirs'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\ntheirs' bit  top.txt='top'`
- HEAD: main Merge branch 'content'

`git cherry-pick content`: exit 0
- standard output:
```
Auto-merging in/m.txt
Auto-merging out/m.txt
[main <id>] content
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\ntheirs'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\ntheirs'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\ntheirs' bit  top.txt='top'`
- HEAD: main content
- in the Git folder: AUTO_MERGE

## 12. `out/m.txt` is there again and edited, and the other side does not touch it

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[' M out/m.txt']`

`git merge --ff --no-edit plain`: exit 0
- standard output:
```
Merge made by the 'ort' strategy.
```
- standard error:
```
warning: The following paths are not up to date and were left despite sparse patterns:
	out/m.txt

After fixing the above paths, you may want to run `git sparse-checkout reapply`.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/m.txt='mine'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  out/new.txt='new' bit  top.txt='top'`
- HEAD: main Merge branch 'plain'

`git cherry-pick plain`: exit 0
- standard output:
```
[main <id>] plain
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- standard error:
```
warning: The following paths are not up to date and were left despite sparse patterns:
	out/m.txt

After fixing the above paths, you may want to run `git sparse-checkout reapply`.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/m.txt='mine'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  out/new.txt='new' bit  top.txt='top'`
- HEAD: main plain
- in the Git folder: AUTO_MERGE

`git merge --ff --no-edit inside`: exit 1
- standard output:
```
Auto-merging in/m.txt
CONFLICT (content): Merge conflict in in/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- standard error:
```
warning: The following paths are not up to date and were left despite sparse patterns:
	out/m.txt

After fixing the above paths, you may want to run `git sparse-checkout reapply`.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> inside\n2\n3\n4\n5'  out/m.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='1\n2\n3\n4\n5' stage 1  in/m.txt='ours\n2\n3\n4\n5' stage 2  in/m.txt='theirs\n2\n3\n4\n5' stage 3  out/both.txt='ours' bit  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- status `['UU in/m.txt', 'M  out/c.txt', ' M out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then `git merge --abort`: exit 0
- standard error:
```
error: Path 'out/m.txt' not uptodate; will not remove from working tree.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- status `[' M out/m.txt']`

`git cherry-pick inside`: exit 1
- standard output:
```
Auto-merging in/m.txt
CONFLICT (content): Merge conflict in in/m.txt
```
- standard error:
```
warning: The following paths are not up to date and were left despite sparse patterns:
	out/m.txt

After fixing the above paths, you may want to run `git sparse-checkout reapply`.
error: could not apply <id>... inside
(Git's advice on how to go on after a conflict)
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> e5ca364 (inside)\n2\n3\n4\n5'  out/m.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='1\n2\n3\n4\n5' stage 1  in/m.txt='ours\n2\n3\n4\n5' stage 2  in/m.txt='theirs\n2\n3\n4\n5' stage 3  out/both.txt='ours' bit  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- status `['UU in/m.txt', 'M  out/c.txt', ' M out/m.txt']`
- in the Git folder: CHERRY_PICK_HEAD, AUTO_MERGE

Then `git cherry-pick --abort`: exit 0
- standard error:
```
error: Path 'out/m.txt' not uptodate; will not remove from working tree.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- status `[' M out/m.txt']`

## 13. `out/c.txt` is there again and edited, and the other side changes it

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/c.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[' M out/c.txt']`

`git merge --ff --no-edit plain`: exit 2
- standard error:
```
error: Your local changes to the following files would be overwritten by merge:
	out/c.txt
Please commit your changes or stash them before you merge.
Aborting
Merge with strategy ort failed.
```
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c'  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- in the Git folder: AUTO_MERGE

`git cherry-pick plain`: exit 128
- standard error:
```
error: Your local changes to the following files would be overwritten by merge:
	out/c.txt
Please commit your changes or stash them before you merge.
Aborting
fatal: cherry-pick failed
```
- nothing changed

## 14. `out/d.txt` is there again and edited, and the other side deletes it

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/d.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[' M out/d.txt']`

`git merge --ff --no-edit plain`: exit 2
- standard error:
```
error: Your local changes to the following files would be overwritten by merge:
	out/d.txt
Please commit your changes or stash them before you merge.
Aborting
Merge with strategy ort failed.
```
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d'  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- in the Git folder: AUTO_MERGE

`git cherry-pick plain`: exit 128
- standard error:
```
error: Your local changes to the following files would be overwritten by merge:
	out/d.txt
Please commit your changes or stash them before you merge.
Aborting
fatal: cherry-pick failed
```
- nothing changed

## 15. `out/deep/e.txt` is there again and clean, and the other side does not touch it

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/deep/e.txt='e'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --ff --no-edit plain`: exit 0
- standard output:
```
Merge made by the 'ort' strategy.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/new.txt='new' bit  top.txt='top'`
- HEAD: main Merge branch 'plain'

`git cherry-pick plain`: exit 0
- standard output:
```
[main <id>] plain
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/new.txt='new' bit  top.txt='top'`
- HEAD: main plain
- in the Git folder: AUTO_MERGE

`git merge --ff --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then `git merge --abort`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- status `[]`

`git cherry-pick outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
```
- standard error:
```
error: could not apply <id>... outside
(Git's advice on how to go on after a conflict)
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> 550be44 (outside)\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: CHERRY_PICK_HEAD, AUTO_MERGE

Then `git cherry-pick --abort`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- status `[]`

## 16. An untracked file where the other side has a new file outside

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/new.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `['?? out/new.txt']`

`git merge --ff --no-edit plain`: exit 0
- standard output:
```
Merge made by the 'ort' strategy.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/new.txt='mine'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/new.txt='new' bit  top.txt='top'`
- status `[' M out/new.txt']`
- HEAD: main Merge branch 'plain'

`git cherry-pick plain`: exit 0
- standard output:
```
[main <id>] plain
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/new.txt='mine'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/new.txt='new' bit  top.txt='top'`
- status `[' M out/new.txt']`
- HEAD: main plain
- in the Git folder: AUTO_MERGE

## 17. An untracked file where the other side has a new file inside

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `['?? in/new.txt']`

`git merge --ff --no-edit plain`: exit 0 **CHANGED OR GONE: in/new.txt**
- standard output:
```
Merge made by the 'ort' strategy.
```
- standard error:
```
warning: The following paths were already present and thus not updated despite sparse patterns:
	in/new.txt

After fixing the above paths, you may want to run `git sparse-checkout reapply`.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`
- HEAD: main Merge branch 'plain'

`git cherry-pick plain`: exit 0 **CHANGED OR GONE: in/new.txt**
- standard output:
```
[main <id>] plain
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- standard error:
```
warning: The following paths were already present and thus not updated despite sparse patterns:
	in/new.txt

After fixing the above paths, you may want to run `git sparse-checkout reapply`.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`
- HEAD: main plain
- in the Git folder: AUTO_MERGE

## 18. An untracked folder where the other side has a new file inside

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt/own.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `['?? in/new.txt/own.txt']`

`git merge --ff --no-edit plain`: exit 0 **CHANGED OR GONE: in/new.txt/own.txt**
- standard output:
```
Merge made by the 'ort' strategy.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`
- HEAD: main Merge branch 'plain'

`git cherry-pick plain`: exit 0 **CHANGED OR GONE: in/new.txt/own.txt**
- standard output:
```
[main <id>] plain
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`
- HEAD: main plain
- in the Git folder: AUTO_MERGE

## 19. An ignored file where the other side has a new file inside

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --ff --no-edit plain`: exit 0 **CHANGED OR GONE: in/new.txt**
- standard output:
```
Merge made by the 'ort' strategy.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/new.txt='new' bit  top.txt='top'`
- HEAD: main Merge branch 'plain'

`git cherry-pick plain`: exit 0 **CHANGED OR GONE: in/new.txt**
- standard output:
```
[main <id>] plain
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/new.txt='new' bit  top.txt='top'`
- HEAD: main plain
- in the Git folder: AUTO_MERGE

## 20. An untracked file where a moved file comes in

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/r.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `['?? in/r.txt']`

`git merge --ff --no-edit movedin`: exit 0 **CHANGED OR GONE: in/r.txt**
- standard output:
```
Merge made by the 'ort' strategy.
```
- standard error:
```
warning: The following paths were already present and thus not updated despite sparse patterns:
	in/r.txt

After fixing the above paths, you may want to run `git sparse-checkout reapply`.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/r.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/r.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`
- HEAD: main Merge branch 'movedin'

`git cherry-pick movedin`: exit 0 **CHANGED OR GONE: in/r.txt**
- standard output:
```
[main <id>] movedin
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- standard error:
```
warning: The following paths were already present and thus not updated despite sparse patterns:
	in/r.txt

After fixing the above paths, you may want to run `git sparse-checkout reapply`.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/r.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/r.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`
- HEAD: main movedin
- in the Git folder: AUTO_MERGE

## 21. An untracked file where a moved file goes out

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/r.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `['?? out/r.txt']`

`git merge --ff --no-edit movedout`: exit 0
- standard output:
```
Merge made by the 'ort' strategy.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  out/r.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/r.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[' M out/r.txt']`
- HEAD: main Merge branch 'movedout'

`git cherry-pick movedout`: exit 0
- standard output:
```
[main <id>] movedout
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- files `in/a.txt='a'  in/deep/b.txt='b'  out/r.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/r.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[' M out/r.txt']`
- HEAD: main movedout
- in the Git folder: AUTO_MERGE

## 22. An untracked file beside the left-out files

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/own.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `['?? out/own.txt']`

`git merge --ff --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  out/own.txt='mine'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt', '?? out/own.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then `git merge --abort`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='ours\n2\n3\n4\n5'  out/own.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- status `['?? out/own.txt']`

`git cherry-pick outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
```
- standard error:
```
error: could not apply <id>... outside
(Git's advice on how to go on after a conflict)
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> 550be44 (outside)\n2\n3\n4\n5'  out/own.txt='mine'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt', '?? out/own.txt']`
- in the Git folder: CHERRY_PICK_HEAD, AUTO_MERGE

Then `git cherry-pick --abort`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='ours\n2\n3\n4\n5'  out/own.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- status `['?? out/own.txt']`

## 23. A link in the place of the folder outside; it leads to a folder with `m.txt` and `own.txt`

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out -> ../away  top.txt='top'  (behind the link) m.txt='mine'  (behind the link) own.txt='mine'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[' D out/m.txt', '?? out']`

`git merge --ff --no-edit outside`: exit 128
- standard error:
```
error: 'out/m.txt' is beyond a symbolic link
fatal: Unable to process path out/m.txt
Cannot save the current worktree state
fatal: stash failed
```
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`

`git cherry-pick outside`: exit 128
- standard error:
```
error: Your local changes to the following files would be overwritten by merge:
	out/m.txt
Please commit your changes or stash them before you merge.
Aborting
fatal: cherry-pick failed
```
- nothing changed

`git merge --ff --no-edit plain`: exit 128
- standard error:
```
error: 'out/m.txt' is beyond a symbolic link
fatal: Unable to process path out/m.txt
Cannot save the current worktree state
fatal: stash failed
```
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`

`git cherry-pick plain`: exit 0
- standard output:
```
[main <id>] plain
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- standard error:
```
warning: The following paths are not up to date and were left despite sparse patterns:
	out/m.txt

After fixing the above paths, you may want to run `git sparse-checkout reapply`.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out -> ../away  top.txt='top'  (behind the link) m.txt='mine'  (behind the link) own.txt='mine'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  out/new.txt='new' bit  top.txt='top'`
- HEAD: main plain
- in the Git folder: AUTO_MERGE

## 24. A link in the place of the folder outside; it leads to an empty folder

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out -> ../away  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `['?? out']`

`git merge --ff --no-edit outside`: exit 1 **CHANGED OR GONE: out**
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

`git cherry-pick outside`: exit 1 **CHANGED OR GONE: out**
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
```
- standard error:
```
error: could not apply <id>... outside
(Git's advice on how to go on after a conflict)
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> 550be44 (outside)\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: CHERRY_PICK_HEAD, AUTO_MERGE

`git merge --ff --no-edit plain`: exit 0
- standard output:
```
Merge made by the 'ort' strategy.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out -> ../away  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/new.txt='new' bit  top.txt='top'`
- HEAD: main Merge branch 'plain'

`git cherry-pick plain`: exit 0
- standard output:
```
[main <id>] plain
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out -> ../away  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/new.txt='new' bit  top.txt='top'`
- HEAD: main plain
- in the Git folder: AUTO_MERGE

## 25. The patterns now hold `out` too

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --ff --no-edit plain`: exit 0
- standard output:
```
Merge made by the 'ort' strategy.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours'  out/c.txt='c2'  out/deep/e.txt='e'  out/m.txt='ours\n2\n3\n4\n5'  out/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours'  out/c.txt='c2'  out/deep/e.txt='e'  out/m.txt='ours\n2\n3\n4\n5'  out/new.txt='new'  top.txt='top'`
- HEAD: main Merge branch 'plain'

`git cherry-pick plain`: exit 0
- standard output:
```
[main <id>] plain
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours'  out/c.txt='c2'  out/deep/e.txt='e'  out/m.txt='ours\n2\n3\n4\n5'  out/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours'  out/c.txt='c2'  out/deep/e.txt='e'  out/m.txt='ours\n2\n3\n4\n5'  out/new.txt='new'  top.txt='top'`
- HEAD: main plain
- in the Git folder: AUTO_MERGE

`git merge --ff --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours'  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours'  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

`git cherry-pick outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
```
- standard error:
```
error: could not apply <id>... outside
(Git's advice on how to go on after a conflict)
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours'  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> 550be44 (outside)\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours'  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: CHERRY_PICK_HEAD, AUTO_MERGE

## 26. The same, and `out/deep/e.txt` is there and edited

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/deep/e.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[' M out/deep/e.txt']`

`git merge --ff --no-edit plain`: exit 0
- standard output:
```
Merge made by the 'ort' strategy.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours'  out/c.txt='c2'  out/deep/e.txt='mine'  out/m.txt='ours\n2\n3\n4\n5'  out/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours'  out/c.txt='c2'  out/deep/e.txt='e'  out/m.txt='ours\n2\n3\n4\n5'  out/new.txt='new'  top.txt='top'`
- HEAD: main Merge branch 'plain'

`git cherry-pick plain`: exit 0
- standard output:
```
[main <id>] plain
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours'  out/c.txt='c2'  out/deep/e.txt='mine'  out/m.txt='ours\n2\n3\n4\n5'  out/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours'  out/c.txt='c2'  out/deep/e.txt='e'  out/m.txt='ours\n2\n3\n4\n5'  out/new.txt='new'  top.txt='top'`
- HEAD: main plain
- in the Git folder: AUTO_MERGE

## 27. The patterns no longer hold `in/deep`

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --ff --no-edit plain`: exit 0
- standard output:
```
Merge made by the 'ort' strategy.
```
- files `in/a.txt='a2'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b' bit  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/new.txt='new' bit  top.txt='top'`
- HEAD: main Merge branch 'plain'

`git cherry-pick plain`: exit 0
- standard output:
```
[main <id>] plain
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- files `in/a.txt='a2'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b' bit  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/new.txt='new' bit  top.txt='top'`
- HEAD: main plain
- in the Git folder: AUTO_MERGE

`git merge --ff --no-edit inside`: exit 1
- standard output:
```
Auto-merging in/m.txt
CONFLICT (content): Merge conflict in in/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a'  in/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> inside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b' bit  in/m.txt='1\n2\n3\n4\n5' stage 1  in/m.txt='ours\n2\n3\n4\n5' stage 2  in/m.txt='theirs\n2\n3\n4\n5' stage 3  out/both.txt='ours' bit  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `['UU in/m.txt', 'M  out/c.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

`git cherry-pick inside`: exit 1
- standard output:
```
Auto-merging in/m.txt
CONFLICT (content): Merge conflict in in/m.txt
```
- standard error:
```
error: could not apply <id>... inside
(Git's advice on how to go on after a conflict)
```
- files `in/a.txt='a'  in/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> e5ca364 (inside)\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b' bit  in/m.txt='1\n2\n3\n4\n5' stage 1  in/m.txt='ours\n2\n3\n4\n5' stage 2  in/m.txt='theirs\n2\n3\n4\n5' stage 3  out/both.txt='ours' bit  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `['UU in/m.txt', 'M  out/c.txt']`
- in the Git folder: CHERRY_PICK_HEAD, AUTO_MERGE

## 28. The same, and `in/deep/b.txt` is edited

Before: files `in/a.txt='a'  in/deep/b.txt='mine'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[' M in/deep/b.txt']`

`git merge --ff --no-edit plain`: exit 0
- standard output:
```
Merge made by the 'ort' strategy.
```
- standard error:
```
warning: The following paths are not up to date and were left despite sparse patterns:
	in/deep/b.txt

After fixing the above paths, you may want to run `git sparse-checkout reapply`.
```
- files `in/a.txt='a2'  in/deep/b.txt='mine'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/new.txt='new' bit  top.txt='top'`
- HEAD: main Merge branch 'plain'

`git cherry-pick plain`: exit 0
- standard output:
```
[main <id>] plain
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- standard error:
```
warning: The following paths are not up to date and were left despite sparse patterns:
	in/deep/b.txt

After fixing the above paths, you may want to run `git sparse-checkout reapply`.
```
- files `in/a.txt='a2'  in/deep/b.txt='mine'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/new.txt='new' bit  top.txt='top'`
- HEAD: main plain
- in the Git folder: AUTO_MERGE

## 29. `sparse.expectFilesOutsideOfPatterns`, and `out/m.txt` is there and edited

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --ff --no-edit outside`: exit 1 **CHANGED OR GONE: out/m.txt**
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then `git merge --abort`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- status `[]`

`git cherry-pick outside`: exit 1 **CHANGED OR GONE: out/m.txt**
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
```
- standard error:
```
error: could not apply <id>... outside
(Git's advice on how to go on after a conflict)
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> 550be44 (outside)\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: CHERRY_PICK_HEAD, AUTO_MERGE

Then `git cherry-pick --abort`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- status `[]`

`git merge --ff --no-edit content`: exit 0
- standard output:
```
Auto-merging in/m.txt
Auto-merging out/m.txt
Merge made by the 'ort' strategy.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\ntheirs'  out/m.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\ntheirs'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\ntheirs' bit  top.txt='top'`
- HEAD: main Merge branch 'content'

`git cherry-pick content`: exit 0
- standard output:
```
Auto-merging in/m.txt
Auto-merging out/m.txt
[main <id>] content
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\ntheirs'  out/m.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\ntheirs'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\ntheirs' bit  top.txt='top'`
- HEAD: main content
- in the Git folder: AUTO_MERGE

## 30. `sparse.expectFilesOutsideOfPatterns`, and `out/deep/e.txt` is there and edited

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/deep/e.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --ff --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/deep/e.txt='mine'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then `git merge --abort`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/deep/e.txt='mine'  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- status `[]`

`git cherry-pick outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
```
- standard error:
```
error: could not apply <id>... outside
(Git's advice on how to go on after a conflict)
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/deep/e.txt='mine'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> 550be44 (outside)\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: CHERRY_PICK_HEAD, AUTO_MERGE

Then `git cherry-pick --abort`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/deep/e.txt='mine'  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- status `[]`

`git merge --ff --no-edit plain`: exit 0
- standard output:
```
Merge made by the 'ort' strategy.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/deep/e.txt='mine'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/new.txt='new' bit  top.txt='top'`
- HEAD: main Merge branch 'plain'

`git cherry-pick plain`: exit 0
- standard output:
```
[main <id>] plain
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/deep/e.txt='mine'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/new.txt='new' bit  top.txt='top'`
- HEAD: main plain
- in the Git folder: AUTO_MERGE

## 31. A change of `out/c.txt` is staged and its file is gone

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/ (empty)  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='staged'  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `['MD out/c.txt']`

`git merge --ff --no-edit plain`: exit 2
- standard error:
```
error: Your local changes to the following files would be overwritten by merge:
  out/c.txt
Merge with strategy ort failed.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- in the Git folder: AUTO_MERGE

`git cherry-pick plain`: exit 128
- standard error:
```
error: your local changes would be overwritten by cherry-pick.
hint: commit your changes or stash them to proceed.
fatal: cherry-pick failed
```
- nothing changed

`git merge --ff --no-edit outside`: exit 2
- standard error:
```
error: Your local changes to the following files would be overwritten by merge:
  out/c.txt
Merge with strategy ort failed.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- in the Git folder: AUTO_MERGE

`git cherry-pick outside`: exit 128
- standard error:
```
error: your local changes would be overwritten by cherry-pick.
hint: commit your changes or stash them to proceed.
fatal: cherry-pick failed
```
- nothing changed

## 32. A left-out file is written while a conflict waits, then the merge or the pick is given up

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --ff --no-edit inside`: exit 1
- standard output:
```
Auto-merging in/m.txt
CONFLICT (content): Merge conflict in in/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> inside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='1\n2\n3\n4\n5' stage 1  in/m.txt='ours\n2\n3\n4\n5' stage 2  in/m.txt='theirs\n2\n3\n4\n5' stage 3  out/both.txt='ours' bit  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `['UU in/m.txt', 'M  out/c.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person writes `mine` into `out/c.txt`

Then `git merge --abort`: exit 128
- standard error:
```
error: Entry 'out/c.txt' not uptodate. Cannot merge.
fatal: Could not reset index file to revision 'HEAD'.
```
- nothing changed

`git merge --ff --no-edit inside`: exit 1
- standard output:
```
Auto-merging in/m.txt
CONFLICT (content): Merge conflict in in/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> inside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='1\n2\n3\n4\n5' stage 1  in/m.txt='ours\n2\n3\n4\n5' stage 2  in/m.txt='theirs\n2\n3\n4\n5' stage 3  out/both.txt='ours' bit  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `['UU in/m.txt', 'M  out/c.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person writes `mine` into `out/deep/e.txt`

Then `git merge --abort`: exit 0
- standard error:
```
error: Path 'out/deep/e.txt' not uptodate; will not remove from working tree.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/deep/e.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e'  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[' M out/deep/e.txt']`

`git merge --ff --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person writes `mine` into `out/m.txt`

Then `git merge --abort`: exit 0 **CHANGED OR GONE: out/m.txt**
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- status `[]`

`git cherry-pick inside`: exit 1
- standard output:
```
Auto-merging in/m.txt
CONFLICT (content): Merge conflict in in/m.txt
```
- standard error:
```
error: could not apply <id>... inside
(Git's advice on how to go on after a conflict)
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> e5ca364 (inside)\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='1\n2\n3\n4\n5' stage 1  in/m.txt='ours\n2\n3\n4\n5' stage 2  in/m.txt='theirs\n2\n3\n4\n5' stage 3  out/both.txt='ours' bit  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `['UU in/m.txt', 'M  out/c.txt']`
- in the Git folder: CHERRY_PICK_HEAD, AUTO_MERGE

Then a person writes `mine` into `out/c.txt`

Then `git cherry-pick --abort`: exit 128
- standard error:
```
error: Entry 'out/c.txt' not uptodate. Cannot merge.
fatal: Could not reset index file to revision '<id>'.
```
- nothing changed

`git cherry-pick inside`: exit 1
- standard output:
```
Auto-merging in/m.txt
CONFLICT (content): Merge conflict in in/m.txt
```
- standard error:
```
error: could not apply <id>... inside
(Git's advice on how to go on after a conflict)
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> e5ca364 (inside)\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='1\n2\n3\n4\n5' stage 1  in/m.txt='ours\n2\n3\n4\n5' stage 2  in/m.txt='theirs\n2\n3\n4\n5' stage 3  out/both.txt='ours' bit  out/c.txt='c2' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `['UU in/m.txt', 'M  out/c.txt']`
- in the Git folder: CHERRY_PICK_HEAD, AUTO_MERGE

Then a person writes `mine` into `out/deep/e.txt`

Then `git cherry-pick --abort`: exit 0
- standard error:
```
error: Path 'out/deep/e.txt' not uptodate; will not remove from working tree.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/deep/e.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e'  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[' M out/deep/e.txt']`

## 33. No pattern file

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --ff --no-edit plain`: exit 0
- standard output:
```
Merge made by the 'ort' strategy.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/c.txt='c2'  out/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/new.txt='new'  top.txt='top'`
- HEAD: main Merge branch 'plain'

`git cherry-pick plain`: exit 0
- standard output:
```
[main <id>] plain
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/c.txt='c2'  out/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  in/new.txt='new'  out/both.txt='ours' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  out/new.txt='new'  top.txt='top'`
- HEAD: main plain
- in the Git folder: AUTO_MERGE

`git merge --ff --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

`git cherry-pick outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
```
- standard error:
```
error: could not apply <id>... outside
(Git's advice on how to go on after a conflict)
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> 550be44 (outside)\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: CHERRY_PICK_HEAD, AUTO_MERGE

## 34. A conflict in the left-out `out/m.txt`, resolved by hand

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person writes `resolved` into `out/m.txt`

Then `git add -A -- out/m.txt`: exit 1
- standard error:
```
The following paths and/or pathspecs matched paths that exist
outside of your sparse-checkout definition, so will not be
updated in the index:
out/m.txt
hint: If you intend to update such entries, try one of the following:
hint: * Use the --sparse option.
hint: * Disable or modify the sparsity rules.
hint: Disable this message with "git config set advice.updateSparsePath false"
```
- nothing changed

Then `git add -A --sparse -- out/m.txt`: exit 0
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='resolved'  top.txt='top'`
- status `['M  in/a.txt', 'M  out/m.txt']`

Then `git commit --no-edit`: exit 0
- standard output:
```
[main <id>] Merge branch 'outside'
```
- status `[]`
- HEAD: main Merge branch 'outside'

`git cherry-pick outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
```
- standard error:
```
error: could not apply <id>... outside
(Git's advice on how to go on after a conflict)
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> 550be44 (outside)\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: CHERRY_PICK_HEAD, AUTO_MERGE

Then a person writes `resolved` into `out/m.txt`

Then `git add -A --sparse -- out/m.txt`: exit 0
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='resolved'  top.txt='top'`
- status `['M  in/a.txt', 'M  out/m.txt']`

Then `git cherry-pick --continue`: exit 0
- standard output:
```
[main <id>] outside
 Date: Tue Nov 14 22:13:20 2023 +0000
```
- status `[]`
- HEAD: main outside

## 35. The same, marked as resolved as it is, with the conflict marks

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then `git add -A --sparse -- out/m.txt`: exit 0
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- status `['M  in/a.txt', 'M  out/m.txt']`

## 36. The same, resolved by deleting the file

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person deletes `out/m.txt`

Then `git add -A -- out/m.txt`: exit 1
- standard error:
```
The following paths and/or pathspecs matched paths that exist
outside of your sparse-checkout definition, so will not be
updated in the index:
out/m.txt
hint: If you intend to update such entries, try one of the following:
hint: * Use the --sparse option.
hint: * Disable or modify the sparsity rules.
hint: Disable this message with "git config set advice.updateSparsePath false"
```
- nothing changed

Then `git add -A --sparse -- out/m.txt`: exit 128
- standard error:
```
fatal: pathspec 'out/m.txt' did not match any files
```
- nothing changed

Then `git commit --no-edit`: exit 128
- standard output:
```
U	out/m.txt
```
- standard error:
```
error: Committing is not possible because you have unmerged files.
hint: Fix them up in the work tree, and then use 'git add/rm <file>'
hint: as appropriate to mark resolution and make a commit.
fatal: Exiting because of an unresolved conflict.
```
- nothing changed

## 37. The left-out file of the conflict was there again and clean, so Git leaves the conflict without a file

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then `git add -A --sparse -- out/m.txt`: exit 128
- standard error:
```
fatal: pathspec 'out/m.txt' did not match any files
```
- nothing changed

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person writes `resolved` into `out/m.txt`

Then `git add -A --sparse -- out/m.txt`: exit 0
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='resolved'  top.txt='top'`
- status `['M  in/a.txt', 'M  out/m.txt']`

## 38. Deleted on the other side, changed here: `out/m.txt` is kept, or deleted

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --no-edit deleted`: exit 1
- standard output:
```
CONFLICT (modify/delete): out/m.txt deleted in deleted and modified in HEAD.  Version HEAD of out/m.txt left in tree.
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  top.txt='top'`
- status `['UD out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then `git add -A --sparse -- out/m.txt`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- status `[]`

`git merge --no-edit deleted`: exit 1
- standard output:
```
CONFLICT (modify/delete): out/m.txt deleted in deleted and modified in HEAD.  Version HEAD of out/m.txt left in tree.
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  top.txt='top'`
- status `['UD out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person deletes `out/m.txt`

Then `git add -A --sparse -- out/m.txt`: exit 128
- standard error:
```
fatal: pathspec 'out/m.txt' did not match any files
```
- nothing changed

## 39. A conflict outside, and an ordinary left-out file is edited too

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person writes `resolved` into `out/m.txt`

Then a person writes `mine` into `out/c.txt`

Then a person writes `mine` into `out/own.txt`

Then `git add -A --sparse -- out/m.txt`: exit 0
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c'  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='resolved'  top.txt='top'`
- status `['M  in/a.txt', ' M out/c.txt', 'M  out/m.txt', '?? out/own.txt']`

Then `git add -A -- out/c.txt out/own.txt`: exit 1
- standard error:
```
The following paths and/or pathspecs matched paths that exist
outside of your sparse-checkout definition, so will not be
updated in the index:
out/c.txt
hint: If you intend to update such entries, try one of the following:
hint: * Use the --sparse option.
hint: * Disable or modify the sparsity rules.
hint: Disable this message with "git config set advice.updateSparsePath false"
The following paths and/or pathspecs matched paths that exist
outside of your sparse-checkout definition, so will not be
updated in the index:
out/own.txt
hint: If you intend to update such entries, try one of the following:
hint: * Use the --sparse option.
hint: * Disable or modify the sparsity rules.
hint: Disable this message with "git config set advice.updateSparsePath false"
```
- nothing changed

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person writes `resolved` into `out/m.txt`

Then a person writes `mine` into `out/c.txt`

Then `git add -A -- out/m.txt out/c.txt in/a.txt`: exit 1
- standard error:
```
The following paths and/or pathspecs matched paths that exist
outside of your sparse-checkout definition, so will not be
updated in the index:
out/m.txt
out/c.txt
hint: If you intend to update such entries, try one of the following:
hint: * Use the --sparse option.
hint: * Disable or modify the sparsity rules.
hint: Disable this message with "git config set advice.updateSparsePath false"
```
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c'  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person writes `resolved` into `out/m.txt`

Then a person writes `mine` into `out/c.txt`

Then `git add -A`: exit 0
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c'  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`

## 40. A conflict outside, and then a link stands in the place of the folder

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then `out` is replaced by a link to a folder with an `m.txt` (`mine`)

Then `git add -A --sparse -- out/m.txt`: exit 128
- standard error:
```
fatal: pathspec 'out/m.txt' is beyond a symbolic link
```
- nothing changed

## 41. Resolved by deleting the file, with `git rm`

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person deletes `out/m.txt`

Then `git rm --cached -- out/m.txt`: exit 1
- standard error:
```
The following paths and/or pathspecs matched paths that exist
outside of your sparse-checkout definition, so will not be
updated in the index:
out/m.txt
hint: If you intend to update such entries, try one of the following:
hint: * Use the --sparse option.
hint: * Disable or modify the sparsity rules.
hint: Disable this message with "git config set advice.updateSparsePath false"
```
- nothing changed

Then `git rm --cached --sparse -- out/m.txt`: exit 0
- standard output:
```
rm 'out/m.txt'
```
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['M  in/a.txt', 'D  out/m.txt']`

Then `git commit --no-edit`: exit 0
- standard output:
```
[main <id>] Merge branch 'outside'
```
- status `[]`
- HEAD: main Merge branch 'outside'

`git merge --no-edit deleted`: exit 1
- standard output:
```
CONFLICT (modify/delete): out/m.txt deleted in deleted and modified in HEAD.  Version HEAD of out/m.txt left in tree.
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  top.txt='top'`
- status `['UD out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person deletes `out/m.txt`

Then `git rm --cached --sparse -- out/m.txt`: exit 0
- standard output:
```
rm 'out/m.txt'
```
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['D  out/m.txt']`

## 42. One call with the conflict and an ordinary left-out file that is edited; the file of the conflict is there

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person writes `resolved` into `out/m.txt`

Then a person writes `mine` into `out/c.txt`

Then `git add -A -- out/m.txt out/c.txt`: exit 1
- standard error:
```
The following paths and/or pathspecs matched paths that exist
outside of your sparse-checkout definition, so will not be
updated in the index:
out/m.txt
out/c.txt
hint: If you intend to update such entries, try one of the following:
hint: * Use the --sparse option.
hint: * Disable or modify the sparsity rules.
hint: Disable this message with "git config set advice.updateSparsePath false"
```
- nothing changed

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person writes `resolved` into `out/m.txt`

Then a person writes `mine` into `out/c.txt`

Then `git add -A -- out/c.txt out/m.txt`: exit 1
- standard error:
```
The following paths and/or pathspecs matched paths that exist
outside of your sparse-checkout definition, so will not be
updated in the index:
out/c.txt
out/m.txt
hint: If you intend to update such entries, try one of the following:
hint: * Use the --sparse option.
hint: * Disable or modify the sparsity rules.
hint: Disable this message with "git config set advice.updateSparsePath false"
```
- nothing changed

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person writes `resolved` into `out/m.txt`

Then a person writes `mine` into `out/c.txt`

Then `git add -A --sparse -- out/m.txt out/c.txt`: exit 0
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='mine'  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='resolved'  top.txt='top'`
- status `['M  in/a.txt', 'M  out/c.txt', 'M  out/m.txt']`

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person writes `resolved` into `out/m.txt`

Then a person writes `mine` into `out/c.txt`

Then `git add -A --sparse -- out/c.txt out/m.txt`: exit 0
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='mine'  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='resolved'  top.txt='top'`
- status `['M  in/a.txt', 'M  out/c.txt', 'M  out/m.txt']`

## 43. The same, and the file of the conflict is not there

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person deletes `out/m.txt`

Then a person writes `mine` into `out/c.txt`

Then `git add -A -- out/m.txt out/c.txt`: exit 1
- standard error:
```
The following paths and/or pathspecs matched paths that exist
outside of your sparse-checkout definition, so will not be
updated in the index:
out/m.txt
out/c.txt
hint: If you intend to update such entries, try one of the following:
hint: * Use the --sparse option.
hint: * Disable or modify the sparsity rules.
hint: Disable this message with "git config set advice.updateSparsePath false"
```
- nothing changed

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person deletes `out/m.txt`

Then a person writes `mine` into `out/c.txt`

Then `git add -A -- out/c.txt out/m.txt`: exit 1
- standard error:
```
The following paths and/or pathspecs matched paths that exist
outside of your sparse-checkout definition, so will not be
updated in the index:
out/c.txt
out/m.txt
hint: If you intend to update such entries, try one of the following:
hint: * Use the --sparse option.
hint: * Disable or modify the sparsity rules.
hint: Disable this message with "git config set advice.updateSparsePath false"
```
- nothing changed

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person deletes `out/m.txt`

Then a person writes `mine` into `out/c.txt`

Then `git add -A --sparse -- out/m.txt out/c.txt`: exit 128
- standard error:
```
fatal: pathspec 'out/m.txt' did not match any files
```
- nothing changed

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person deletes `out/m.txt`

Then a person writes `mine` into `out/c.txt`

Then `git add -A --sparse -- out/c.txt out/m.txt`: exit 128
- standard error:
```
fatal: pathspec 'out/m.txt' did not match any files
```
- nothing changed

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person deletes `out/m.txt`

Then a person writes `mine` into `out/c.txt`

Then `git rm --cached --sparse -- out/m.txt out/c.txt`: exit 0
- standard output:
```
rm 'out/c.txt'
rm 'out/m.txt'
```
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['M  in/a.txt', 'D  out/c.txt', 'D  out/m.txt', '?? out/c.txt']`

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person deletes `out/m.txt`

Then a person writes `mine` into `out/c.txt`

Then `git rm --cached --sparse -- out/c.txt out/m.txt`: exit 0
- standard output:
```
rm 'out/c.txt'
rm 'out/m.txt'
```
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['M  in/a.txt', 'D  out/c.txt', 'D  out/m.txt', '?? out/c.txt']`

## 44. The same, and the ordinary left-out file is not there either

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person writes `resolved` into `out/m.txt`

Then `git add -A -- out/m.txt out/c.txt`: exit 1
- standard error:
```
The following paths and/or pathspecs matched paths that exist
outside of your sparse-checkout definition, so will not be
updated in the index:
out/m.txt
out/c.txt
hint: If you intend to update such entries, try one of the following:
hint: * Use the --sparse option.
hint: * Disable or modify the sparsity rules.
hint: Disable this message with "git config set advice.updateSparsePath false"
```
- nothing changed

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person writes `resolved` into `out/m.txt`

Then `git add -A -- out/c.txt out/m.txt`: exit 1
- standard error:
```
The following paths and/or pathspecs matched paths that exist
outside of your sparse-checkout definition, so will not be
updated in the index:
out/c.txt
out/m.txt
hint: If you intend to update such entries, try one of the following:
hint: * Use the --sparse option.
hint: * Disable or modify the sparsity rules.
hint: Disable this message with "git config set advice.updateSparsePath false"
```
- nothing changed

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person writes `resolved` into `out/m.txt`

Then `git add -A --sparse -- out/m.txt out/c.txt`: exit 128
- standard error:
```
fatal: pathspec 'out/c.txt' did not match any files
```
- nothing changed

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person writes `resolved` into `out/m.txt`

Then `git add -A --sparse -- out/c.txt out/m.txt`: exit 128
- standard error:
```
fatal: pathspec 'out/c.txt' did not match any files
```
- nothing changed

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person deletes `out/m.txt`

Then `git add -A --sparse -- out/m.txt out/c.txt`: exit 128
- standard error:
```
fatal: pathspec 'out/m.txt' did not match any files
```
- nothing changed

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then a person deletes `out/m.txt`

Then `git add -A --sparse -- out/c.txt out/m.txt`: exit 128
- standard error:
```
fatal: pathspec 'out/c.txt' did not match any files
```
- nothing changed

## 45. A conflict outside, and a link stands in the place of the folder with nothing of that name behind it

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then `out` is replaced by a link to a folder that has no `m.txt`

Then `git add -A -- out/m.txt`: exit 128
- standard error:
```
fatal: pathspec 'out/m.txt' is beyond a symbolic link
```
- nothing changed

Then `git add -A --sparse -- out/m.txt`: exit 128
- standard error:
```
fatal: pathspec 'out/m.txt' is beyond a symbolic link
```
- nothing changed

Then `git rm --cached --sparse -- out/m.txt`: exit 0
- standard output:
```
rm 'out/m.txt'
```
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['M  in/a.txt', 'D  out/m.txt', '?? out']`

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then `out` is replaced by a link that leads nowhere

Then `git add -A --sparse -- out/m.txt`: exit 128
- standard error:
```
fatal: pathspec 'out/m.txt' is beyond a symbolic link
```
- nothing changed

Then `git rm --cached --sparse -- out/m.txt`: exit 0
- standard output:
```
rm 'out/m.txt'
```
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['M  in/a.txt', 'D  out/m.txt', '?? out']`

## 46. The same with the name behind the link, and `git rm`

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='ours\n2\n3\n4\n5' bit  top.txt='top'`
- status `[]`

`git merge --no-edit outside`: exit 1
- standard output:
```
Auto-merging out/m.txt
CONFLICT (content): Merge conflict in out/m.txt
Automatic merge failed; fix conflicts and then commit the result.
```
- files `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/m.txt='<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> outside\n2\n3\n4\n5'  top.txt='top'`
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/m.txt='1\n2\n3\n4\n5' stage 1  out/m.txt='ours\n2\n3\n4\n5' stage 2  out/m.txt='theirs\n2\n3\n4\n5' stage 3  top.txt='top'`
- status `['M  in/a.txt', 'UU out/m.txt']`
- in the Git folder: MERGE_HEAD, AUTO_MERGE

Then `out` is replaced by a link to a folder with an `m.txt` (`mine`)

Then `git rm --cached --sparse -- out/m.txt`: exit 0
- standard output:
```
rm 'out/m.txt'
```
- index `in/a.txt='a2'  in/deep/b.txt='b'  in/m.txt='ours\n2\n3\n4\n5'  out/both.txt='ours' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['M  in/a.txt', 'D  out/m.txt', '?? out']`

## What follows from cases 34 to 46

- Marking a conflict outside as resolved needs `--sparse`: without it `git add -A -- <path>` ends with exit 1 and the conflict stays (34, 39). Bare `git add -A` ends with exit 0 and the
  conflict stays as well, without a word (39).
- After `git add -A --sparse -- <path>` the entry has no bit, and the file stays on the disk (34, 38).
- When the person deleted the file, `git add -A --sparse -- <path>` fails (exit 128) and the conflict stays (36, 38). `git rm --cached --sparse -- <path>` records the deletion (41).
- Nothing else outside is staged with it (39).
- One call with the conflict and an ordinary path outside: the order of the paths made no difference to what was recorded. Plain `git add -A` refuses both, names both (in the order given) and records nothing
  (42 to 44). With `--sparse` it records both, or, when the file of either is not there, neither (exit 128). `git rm --cached --sparse` of both also takes the ordinary file out of the index (43).
- A link in the place of the folder: `git add` refuses with and without `--sparse`, whatever is behind the link (40, 45). `git rm --cached --sparse` records the deletion (45, 46).

**Whose doing it is that the file is not there.** The branches `outside` and `deleted`, each by a merge and by a cherry-pick, two ways: the file was not there before, Git wrote it, and the
person deleted it (or the whole folder); or the file was there and clean, and Git left the conflict without one (37). Afterwards the entries of `out/m.txt` were the same, stat data included, and so
were the extensions of the index file and every other file in the Git folder (logs and objects not compared). In the index file only times and the numbers of device and inode of other files differed.
On the disk an empty folder `out` stayed when only the file was deleted; when the folder went too, nothing differed. So the two cannot be told apart.

## Not shown by a run, so not in this sheet

Submodules, a missing object of a partial clone, a merge or a pick that is interrupted, cherry-picks of several commits, merges whose two sides have more than one common base, `merge.conflictStyle`, Windows and macOS. The sparse index has its own sheet.
