# Stash in a sparse checkout: what Git 2.56.1 does

Every line below was recorded by running Git 2.56.1 on Linux in disposable repositories. Nothing here comes from Git's source.

**The repository.** `main` holds `top.txt` (text `top`), `in/a.txt` (`a`), `in/deep/b.txt` (`b`), `out/c.txt` (`c`), `out/d.txt` (`d`), `out/deep/e.txt` (`e`).
`core.sparseCheckout` and `core.sparseCheckoutCone` are on, the pattern file is `/*`, `!/*/`, `/in/`; so `out/` is left out: its entries have the
skip-worktree bit and its files are not on the disk.

**How to read a case.** Each command line that does not begin with "Then" starts from a fresh copy of the state under "Before". Listed are only the
parts that a command changed: files (`name='text'`, `\n` is a new line), index (`bit`: the entry has the skip-worktree bit in the index file; `stage`: a
conflict), `git status --porcelain -uall`, HEAD (branch and the subject of its commit), and what is left in the Git folder. `mine` is a person's text.
`<id>` and `<folder>` stand for a commit and a path. The list of changed files that a merge prints is left out. "The same" in a title means the case before it.
"The patterns now hold" or "no longer hold" means that the pattern file was replaced afterwards, without `git sparse-checkout reapply`.

**CHANGED OR GONE** marks a command after which a person's file or link is no longer there with its content, and is in no stash either.

Of the output of `git stash apply` only the lines about conflicts and the errors are listed; it also prints a status.


## 1. `in/a.txt` is edited

Before: files `in/a.txt='mine'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M in/a.txt']`

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- status `[]`
- stashes: 1

Then `git stash apply --index stash@{0}`: exit 0
- files `in/a.txt='mine'  in/deep/b.txt='b'  top.txt='top'`
- status `[' M in/a.txt']`
- in the Git folder: AUTO_MERGE

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- status `[]`
- stashes: 1

Then a commit changes `in/a.txt` to `later`

Then `git stash apply --index stash@{0}`: exit 1
- standard output:
```
Auto-merging in/a.txt
CONFLICT (content): Merge conflict in in/a.txt
```
- standard error:
```
Index was not unstashed.
```
- files `in/a.txt='<<<<<<< Updated upstream\nlater\n=======\nmine\n>>>>>>> Stashed changes'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a' stage 1  in/a.txt='later' stage 2  in/a.txt='mine' stage 3  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['UU in/a.txt']`
- in the Git folder: AUTO_MERGE

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- status `[]`
- stashes: 1

Then a commit changes `out/c.txt` to `later` (files outside are taken away again)

Then `git stash apply --index stash@{0}`: exit 0
- files `in/a.txt='mine'  in/deep/b.txt='b'  out/ (empty)  top.txt='top'`
- status `[' M in/a.txt']`
- in the Git folder: AUTO_MERGE

## 2. `in/a.txt` is staged with one text and edited to another

Before: files `in/a.txt='mine'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='staged'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['MM in/a.txt']`

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`
- stashes: 1

Then `git stash apply --index stash@{0}`: exit 0
- files `in/a.txt='mine'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='staged'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['MM in/a.txt']`
- in the Git folder: AUTO_MERGE

## 3. `out/c.txt` is there again and edited

Before: files `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M out/c.txt']`

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- status `[]`
- stashes: 1

Then `git stash apply --index stash@{0}`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M out/c.txt']`
- in the Git folder: AUTO_MERGE

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- status `[]`
- stashes: 1

Then `git stash apply stash@{0}`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M out/c.txt']`
- in the Git folder: AUTO_MERGE

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- status `[]`
- stashes: 1

Then a commit changes `out/c.txt` to `later` (files outside are taken away again)

Then `git stash apply --index stash@{0}`: exit 1
- standard output:
```
Auto-merging out/c.txt
CONFLICT (content): Merge conflict in out/c.txt
```
- standard error:
```
Index was not unstashed.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='<<<<<<< Updated upstream\nlater\n=======\nmine\n>>>>>>> Stashed changes'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' stage 1  out/c.txt='later' stage 2  out/c.txt='mine' stage 3  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['UU out/c.txt']`
- in the Git folder: AUTO_MERGE

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- status `[]`
- stashes: 1

Then a person writes `other` into `out/c.txt`

Then `git stash apply --index stash@{0}`: exit 128
- standard error:
```
error: Your local changes to the following files would be overwritten by merge:
	out/c.txt
Please commit your changes or stash them before you merge.
Aborting
Index was not unstashed.
```
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- status `[]`
- stashes: 1

Then a person writes `c` into `out/c.txt`

Then `git stash apply --index stash@{0}`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' D out/c.txt']`
- in the Git folder: AUTO_MERGE

## 4. The same, and `in/a.txt` is edited

Before: files `in/a.txt='mine'  in/deep/b.txt='b'  out/c.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M in/a.txt', ' M out/c.txt']`

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- status `[]`
- stashes: 1

Then `git stash apply --index stash@{0}`: exit 0
- files `in/a.txt='mine'  in/deep/b.txt='b'  out/c.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M in/a.txt', ' M out/c.txt']`
- in the Git folder: AUTO_MERGE

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- status `[]`
- stashes: 1

Then a person writes `other` into `in/a.txt`

Then `git stash apply --index stash@{0}`: exit 128
- standard error:
```
error: Your local changes to the following files would be overwritten by merge:
	in/a.txt
Please commit your changes or stash them before you merge.
Aborting
Index was not unstashed.
```
- nothing changed

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- status `[]`
- stashes: 1

Then a person writes `other` into `out/deep/e.txt`

Then `git stash apply --index stash@{0}`: exit 0
- standard error:
```
warning: The following paths are not up to date and were left despite sparse patterns:
	out/deep/e.txt

After fixing the above paths, you may want to run `git sparse-checkout reapply`.
```
- files `in/a.txt='mine'  in/deep/b.txt='b'  out/c.txt='mine'  out/deep/e.txt='other'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d' bit  out/deep/e.txt='e'  top.txt='top'`
- status `[' M in/a.txt', ' M out/c.txt', ' M out/deep/e.txt']`
- in the Git folder: AUTO_MERGE

## 5. `out/c.txt` is there again and clean, and `in/a.txt` is edited

Before: files `in/a.txt='mine'  in/deep/b.txt='b'  out/c.txt='c'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M in/a.txt']`

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- status `[]`
- stashes: 1

Then `git stash apply --index stash@{0}`: exit 0
- files `in/a.txt='mine'  in/deep/b.txt='b'  top.txt='top'`
- status `[' M in/a.txt']`
- in the Git folder: AUTO_MERGE

## 6. An untracked file outside and one inside

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/own.txt='mine'  out/own.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['?? in/own.txt', '?? out/own.txt']`

`git stash push`: exit 0
- standard output:
```
No local changes to save
```
- nothing changed

`git stash push --include-untracked`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  out/ (empty)  top.txt='top'`
- status `[]`
- stashes: 1

Then `git stash apply --index stash@{0}`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  in/own.txt='mine'  out/own.txt='mine'  top.txt='top'`
- status `['?? in/own.txt', '?? out/own.txt']`

`git stash push --include-untracked`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  out/ (empty)  top.txt='top'`
- status `[]`
- stashes: 1

Then a person writes `other` into `out/own.txt`

Then `git stash apply --index stash@{0}`: exit 128
- standard error:
```
out/own.txt already exists, no checkout
error: could not restore untracked files from stash
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/own.txt='mine'  out/own.txt='other'  top.txt='top'`
- status `['?? in/own.txt', '?? out/own.txt']`

## 7. The same, and an ignored file outside

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/x.log='mine'  out/own.txt='mine'  out/x.log='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['?? out/own.txt']`

`git stash push --include-untracked`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/x.log='mine'  out/x.log='mine'  top.txt='top'`
- status `[]`
- stashes: 1

Then `git stash apply --index stash@{0}`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  in/x.log='mine'  out/own.txt='mine'  out/x.log='mine'  top.txt='top'`
- status `['?? out/own.txt']`

## 8. An untracked file outside, and `in/a.txt` is edited

Before: files `in/a.txt='mine'  in/deep/b.txt='b'  out/own.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M in/a.txt', '?? out/own.txt']`

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  out/own.txt='mine'  top.txt='top'`
- status `['?? out/own.txt']`
- stashes: 1

Then `git stash apply --index stash@{0}`: exit 0
- files `in/a.txt='mine'  in/deep/b.txt='b'  out/own.txt='mine'  top.txt='top'`
- status `[' M in/a.txt', '?? out/own.txt']`
- in the Git folder: AUTO_MERGE

`git stash push --include-untracked`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  out/ (empty)  top.txt='top'`
- status `[]`
- stashes: 1

Then `git stash apply --index stash@{0}`: exit 0
- files `in/a.txt='mine'  in/deep/b.txt='b'  out/own.txt='mine'  top.txt='top'`
- status `[' M in/a.txt', '?? out/own.txt']`
- in the Git folder: AUTO_MERGE

## 9. A change of `out/c.txt` is staged and its file is gone

Before: files `in/a.txt='a'  in/deep/b.txt='b'  out/ (empty)  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='staged'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['MD out/c.txt']`

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`
- stashes: 1

Then `git stash apply --index stash@{0}`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='staged'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['MD out/c.txt']`
- in the Git folder: AUTO_MERGE

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`
- stashes: 1

Then `git stash apply stash@{0}`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' D out/c.txt']`
- in the Git folder: AUTO_MERGE

## 10. A change of `out/c.txt` is staged and its file is there

Before: files `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='staged'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='staged'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['M  out/c.txt']`

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`
- stashes: 1

Then `git stash apply --index stash@{0}`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='staged' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['M  out/c.txt']`
- in the Git folder: AUTO_MERGE

## 11. A change of `out/c.txt` is staged, its file is gone and its entry has the bit

Before: files `in/a.txt='a'  in/deep/b.txt='b'  out/ (empty)  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='staged' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['M  out/c.txt']`

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`
- stashes: 1

Then `git stash apply --index stash@{0}`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='staged' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['M  out/c.txt']`
- in the Git folder: AUTO_MERGE

## 12. A new file outside is staged

Before: files `in/a.txt='a'  in/deep/b.txt='b'  out/new.txt='staged'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/new.txt='staged'  top.txt='top'`
- status `['A  out/new.txt']`

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- standard error:
```
error: Path 'out/new.txt' not uptodate; will not remove from working tree.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`
- stashes: 1

Then `git stash apply --index stash@{0}`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/new.txt='staged' bit  top.txt='top'`
- status `['A  out/new.txt']`
- in the Git folder: AUTO_MERGE

## 13. A deletion of `out/c.txt` is staged

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['D  out/c.txt']`

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`
- stashes: 1

Then `git stash apply --index stash@{0}`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['D  out/c.txt']`
- in the Git folder: AUTO_MERGE

## 14. `in/a.txt` is deleted by hand

Before: files `in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' D in/a.txt']`

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- status `[]`
- stashes: 1

Then `git stash apply --index stash@{0}`: exit 0
- files `in/deep/b.txt='b'  top.txt='top'`
- status `[' D in/a.txt']`
- in the Git folder: AUTO_MERGE

## 15. `sparse.expectFilesOutsideOfPatterns`, `out/c.txt` is there and edited, `in/a.txt` is edited

Before: files `in/a.txt='mine'  in/deep/b.txt='b'  out/c.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M in/a.txt']`

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='mine'  top.txt='top'`
- status `[]`
- stashes: 1

Then `git stash apply --index stash@{0}`: exit 0
- files `in/a.txt='mine'  in/deep/b.txt='b'  out/c.txt='mine'  top.txt='top'`
- status `[' M in/a.txt']`
- in the Git folder: AUTO_MERGE

## 16. `sparse.expectFilesOutsideOfPatterns`, `in/a.txt` has the bit and is edited, `top.txt` is edited

Before: files `in/a.txt='mine'  in/deep/b.txt='b'  top.txt='mine'`
- index `in/a.txt='a' bit  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M top.txt']`

`git stash push`: exit 0 **CHANGED OR GONE: in/a.txt**
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`
- stashes: 1

Then `git stash apply --index stash@{0}`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='mine'`
- status `[' M top.txt']`
- in the Git folder: AUTO_MERGE

## 17. The patterns now hold `out` too, `in/a.txt` is edited

Before: files `in/a.txt='mine'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M in/a.txt']`

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  top.txt='top'`
- status `[]`
- stashes: 1

Then `git stash apply --index stash@{0}`: exit 0
- files `in/a.txt='mine'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  top.txt='top'`
- status `[' M in/a.txt']`
- in the Git folder: AUTO_MERGE

## 18. The patterns no longer hold `in/deep`, `in/deep/b.txt` is edited

Before: files `in/a.txt='a'  in/deep/b.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M in/deep/b.txt']`

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`
- stashes: 1

Then `git stash apply --index stash@{0}`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M in/deep/b.txt']`
- in the Git folder: AUTO_MERGE

## 19. The patterns no longer hold `in/deep`, `in/a.txt` is edited

Before: files `in/a.txt='mine'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M in/a.txt']`

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`
- stashes: 1

Then `git stash apply --index stash@{0}`: exit 0
- files `in/a.txt='mine'  top.txt='top'`
- status `[' M in/a.txt']`
- in the Git folder: AUTO_MERGE

## 20. The stash was made before the sparse checkout was turned on: it changes `in/a.txt` and `out/c.txt` and holds the untracked `out/own.txt`

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git stash apply --index stash@{0}`: exit 0
- files `in/a.txt='mine'  in/deep/b.txt='b'  out/c.txt='mine'  out/own.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M in/a.txt', ' M out/c.txt', '?? out/own.txt']`
- in the Git folder: AUTO_MERGE

Then a person writes `other` into `out/c.txt`

Then `git stash apply --index stash@{0}`: exit 128
- standard error:
```
error: Your local changes to the following files would be overwritten by merge:
	out/c.txt
Please commit your changes or stash them before you merge.
Aborting
Index was not unstashed.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='other'  out/own.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M out/c.txt', '?? out/own.txt']`

Then a person writes `other` into `out/own.txt`

Then `git stash apply --index stash@{0}`: exit 128
- standard error:
```
out/own.txt already exists, no checkout
error: could not restore untracked files from stash
```
- files `in/a.txt='mine'  in/deep/b.txt='b'  out/c.txt='mine'  out/own.txt='other'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M in/a.txt', ' M out/c.txt', '?? out/own.txt']`
- in the Git folder: AUTO_MERGE

Then a commit changes `out/c.txt` to `later` (files outside are taken away again)

Then `git stash apply --index stash@{0}`: exit 1
- standard output:
```
Auto-merging out/c.txt
CONFLICT (content): Merge conflict in out/c.txt
```
- standard error:
```
Index was not unstashed.
```
- files `in/a.txt='mine'  in/deep/b.txt='b'  out/c.txt='<<<<<<< Updated upstream\nlater\n=======\nmine\n>>>>>>> Stashed changes'  out/own.txt='mine'  top.txt='top'`
- index `in/a.txt='mine'  in/deep/b.txt='b'  out/c.txt='c' stage 1  out/c.txt='later' stage 2  out/c.txt='mine' stage 3  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['M  in/a.txt', 'UU out/c.txt', '?? out/own.txt']`
- in the Git folder: AUTO_MERGE

Then a commit changes `in/a.txt` to `later`

Then `git stash apply --index stash@{0}`: exit 1
- standard output:
```
Auto-merging in/a.txt
CONFLICT (content): Merge conflict in in/a.txt
```
- standard error:
```
Index was not unstashed.
```
- files `in/a.txt='<<<<<<< Updated upstream\nlater\n=======\nmine\n>>>>>>> Stashed changes'  in/deep/b.txt='b'  out/own.txt='mine'  top.txt='top'`
- index `in/a.txt='a' stage 1  in/a.txt='later' stage 2  in/a.txt='mine' stage 3  in/deep/b.txt='b'  out/c.txt='mine' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['UU in/a.txt', 'M  out/c.txt', '?? out/own.txt']`
- in the Git folder: AUTO_MERGE

## 21. The same, the stash deletes `out/c.txt` and adds `out/new.txt`, both staged

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git stash apply --index stash@{0}`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/new.txt='mine' bit  top.txt='top'`
- status `['D  out/c.txt', 'A  out/new.txt']`
- in the Git folder: AUTO_MERGE

`git stash apply stash@{0}`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  out/new.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/new.txt='mine'  top.txt='top'`
- status `[' D out/c.txt', 'A  out/new.txt']`
- in the Git folder: AUTO_MERGE

Then a person writes `other` into `out/new.txt`

Then `git stash apply --index stash@{0}`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/new.txt='mine'  top.txt='top'`
- status `['D  out/c.txt', 'AM out/new.txt']`
- in the Git folder: AUTO_MERGE

## 22. A link in the place of the folder outside, `in/a.txt` is edited

Before: files `in/a.txt='mine'  in/deep/b.txt='b'  out -> ../away  top.txt='top'  (behind the link) c.txt='mine'  (behind the link) own.txt='mine'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M in/a.txt', ' D out/c.txt', '?? out']`

`git stash push`: exit 128
- standard error:
```
error: 'out/c.txt' is beyond a symbolic link
fatal: Unable to process path out/c.txt
Cannot save the current worktree state
```
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`

`git stash push --include-untracked`: exit 128
- standard error:
```
error: 'out/c.txt' is beyond a symbolic link
fatal: Unable to process path out/c.txt
Cannot save the current worktree state
```
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`

## 23. A link to an empty folder in the place of the folder outside, `in/a.txt` is edited

Before: files `in/a.txt='mine'  in/deep/b.txt='b'  out -> ../away  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M in/a.txt', '?? out']`

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  out -> ../away  top.txt='top'`
- status `['?? out']`
- stashes: 1

Then `git stash apply --index stash@{0}`: exit 0
- files `in/a.txt='mine'  in/deep/b.txt='b'  out -> ../away  top.txt='top'`
- status `[' M in/a.txt', '?? out']`
- in the Git folder: AUTO_MERGE

`git stash push --include-untracked`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- status `[]`
- stashes: 1

Then `git stash apply --index stash@{0}`: exit 0
- files `in/a.txt='mine'  in/deep/b.txt='b'  out -> ../away  top.txt='top'`
- status `[' M in/a.txt', '?? out']`
- in the Git folder: AUTO_MERGE

## 24. The stash changes `out/c.txt`, and then a link stands in the place of `out`

Before: files `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M out/c.txt']`

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- status `[]`
- stashes: 1

Then `out` becomes a link to a person's empty folder

Then `git stash apply --index stash@{0}`: exit 0 **CHANGED OR GONE: out**
- files `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M out/c.txt']`
- in the Git folder: AUTO_MERGE

## 25. No pattern file, `out/c.txt` and `in/a.txt` are edited

Before: files `in/a.txt='mine'  in/deep/b.txt='b'  out/c.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M in/a.txt', ' M out/c.txt']`

`git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> base
```
- files `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`
- stashes: 1

Then `git stash apply --index stash@{0}`: exit 0
- files `in/a.txt='mine'  in/deep/b.txt='b'  out/c.txt='mine'  top.txt='top'`
- status `[' M in/a.txt', ' M out/c.txt']`
- in the Git folder: AUTO_MERGE

## Not shown by a run, so not in this sheet

`git stash pop` and `drop` (the app applies and drops), submodules, an interrupted push or apply, a partial clone, Windows and macOS.
