# Undo of a commit in a sparse checkout: what Git 2.56.1 does

Every line below was recorded by running Git 2.56.1 on Linux in disposable repositories. Nothing here comes from Git's source.

**What is run.** These are the commands behind the app's Undo when nothing is staged: `git read-tree --reset <parent>` on the index and `git update-ref` on
the branch. Squash runs neither: it makes a new commit and moves the branch, and the index and the files stay as they are; it needs no sheet. The app has no discard.

**The repository.** `main` holds `top.txt` (text `top`), `in/a.txt` (`a`), `in/deep/b.txt` (`b`), `out/c.txt` (`c`), `out/d.txt` (`d`), `out/deep/e.txt` (`e`) in its first commit.
`core.sparseCheckout` and `core.sparseCheckoutCone` are on, the pattern file is `/*`, `!/*/`, `/in/`; so `out/` is left out: its entries have the
skip-worktree bit and its files are not on the disk.
The commit `two`, which is undone, changed `in/a.txt` (`a2`) and `out/c.txt` (`c2`), added `in/new.txt` and `out/new.txt`, and deleted `in/deep/b.txt` and `out/d.txt`.

**How to read a case.** Each command line that does not begin with "Then" starts from a fresh copy of the state under "Before". Listed are only the
parts that a command changed: files (`name='text'`, `\n` is a new line), index (`bit`: the entry has the skip-worktree bit in the index file; `stage`: a
conflict), `git status --porcelain -uall`, HEAD (branch and the subject of its commit), and what is left in the Git folder. `mine` is a person's text.
`<id>` and `<folder>` stand for a commit and a path. The list of changed files that a merge prints is left out. "The same" in a title means the case before it.
"The patterns now hold" or "no longer hold" means that the pattern file was replaced afterwards, without `git sparse-checkout reapply`.

**CHANGED OR GONE** marks a command after which a person's file or link is no longer there with its content, and is in no stash either.


## 1. Nothing special. The commit changed `in/a.txt` and `out/c.txt`, added `in/new.txt` and `out/new.txt`, deleted `in/deep/b.txt` and `out/d.txt`

Before: files `in/a.txt='a2'  in/deep/ (empty)  in/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

`git read-tree --reset HEAD~1`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d'  out/deep/e.txt='e' bit  top.txt='top'`
- status `['MM in/a.txt', 'AD in/deep/b.txt', 'D  in/new.txt', 'M  out/c.txt', 'AD out/d.txt', 'D  out/new.txt', '?? in/new.txt']`

Then `git update-ref refs/heads/main HEAD~1`: exit 0
- status `[' M in/a.txt', ' D in/deep/b.txt', ' D out/d.txt', '?? in/new.txt']`
- HEAD: main one

## 2. `out/c.txt` is there again and edited

Before: files `in/a.txt='a2'  in/deep/ (empty)  in/new.txt='new'  out/c.txt='mine'  top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[' M out/c.txt']`

`git read-tree --reset HEAD~1`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e' bit  top.txt='top'`
- status `['MM in/a.txt', 'AD in/deep/b.txt', 'D  in/new.txt', 'MM out/c.txt', 'AD out/d.txt', 'D  out/new.txt', '?? in/new.txt']`

Then `git update-ref refs/heads/main HEAD~1`: exit 0
- status `[' M in/a.txt', ' D in/deep/b.txt', ' M out/c.txt', ' D out/d.txt', '?? in/new.txt']`
- HEAD: main one

## 3. `out/c.txt` is there again and clean

Before: files `in/a.txt='a2'  in/deep/ (empty)  in/new.txt='new'  out/c.txt='c2'  top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

`git read-tree --reset HEAD~1`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e' bit  top.txt='top'`
- status `['MM in/a.txt', 'AD in/deep/b.txt', 'D  in/new.txt', 'MM out/c.txt', 'AD out/d.txt', 'D  out/new.txt', '?? in/new.txt']`

Then `git update-ref refs/heads/main HEAD~1`: exit 0
- status `[' M in/a.txt', ' D in/deep/b.txt', ' M out/c.txt', ' D out/d.txt', '?? in/new.txt']`
- HEAD: main one

## 4. `out/deep/e.txt` (not in the commit) is there again and edited

Before: files `in/a.txt='a2'  in/deep/ (empty)  in/new.txt='new'  out/deep/e.txt='mine'  top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[' M out/deep/e.txt']`

`git read-tree --reset HEAD~1`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d'  out/deep/e.txt='e'  top.txt='top'`
- status `['MM in/a.txt', 'AD in/deep/b.txt', 'D  in/new.txt', 'M  out/c.txt', 'AD out/d.txt', ' M out/deep/e.txt', 'D  out/new.txt', '?? in/new.txt']`

Then `git update-ref refs/heads/main HEAD~1`: exit 0
- status `[' M in/a.txt', ' D in/deep/b.txt', ' D out/d.txt', ' M out/deep/e.txt', '?? in/new.txt']`
- HEAD: main one

## 5. `out/deep/e.txt` (not in the commit) is there again and clean

Before: files `in/a.txt='a2'  in/deep/ (empty)  in/new.txt='new'  out/deep/e.txt='e'  top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

`git read-tree --reset HEAD~1`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d'  out/deep/e.txt='e'  top.txt='top'`
- status `['MM in/a.txt', 'AD in/deep/b.txt', 'D  in/new.txt', 'M  out/c.txt', 'AD out/d.txt', 'D  out/new.txt', '?? in/new.txt']`

Then `git update-ref refs/heads/main HEAD~1`: exit 0
- status `[' M in/a.txt', ' D in/deep/b.txt', ' D out/d.txt', '?? in/new.txt']`
- HEAD: main one

## 6. An untracked file at `out/d.txt`, which comes back

Before: files `in/a.txt='a2'  in/deep/ (empty)  in/new.txt='new'  out/d.txt='mine'  top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `['?? out/d.txt']`

`git read-tree --reset HEAD~1`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d'  out/deep/e.txt='e' bit  top.txt='top'`
- status `['MM in/a.txt', 'AD in/deep/b.txt', 'D  in/new.txt', 'M  out/c.txt', 'AM out/d.txt', 'D  out/new.txt', '?? in/new.txt']`

Then `git update-ref refs/heads/main HEAD~1`: exit 0
- status `[' M in/a.txt', ' D in/deep/b.txt', ' M out/d.txt', '?? in/new.txt']`
- HEAD: main one

## 7. `sparse.expectFilesOutsideOfPatterns`, `out/c.txt` is there and edited

Before: files `in/a.txt='a2'  in/deep/ (empty)  in/new.txt='new'  out/c.txt='mine'  top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

`git read-tree --reset HEAD~1`: exit 128
- standard error:
```
error: Entry 'out/c.txt' not uptodate. Cannot merge.
```
- nothing changed

Then `git update-ref refs/heads/main HEAD~1`: exit 0
- status `['M  in/a.txt', 'D  in/deep/b.txt', 'A  in/new.txt', 'M  out/c.txt', 'D  out/d.txt', 'A  out/new.txt']`
- HEAD: main one

## 8. A link in the place of the folder outside

Before: files `in/a.txt='a2'  in/deep/ (empty)  in/new.txt='new'  out -> ../away  top.txt='top'  (behind the link) c.txt='mine'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[' D out/c.txt', '?? out']`

`git read-tree --reset HEAD~1`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e' bit  top.txt='top'`
- status `['MM in/a.txt', 'AD in/deep/b.txt', 'D  in/new.txt', 'MD out/c.txt', 'AD out/d.txt', 'D  out/new.txt', '?? in/new.txt', '?? out']`

Then `git update-ref refs/heads/main HEAD~1`: exit 0
- status `[' M in/a.txt', ' D in/deep/b.txt', ' D out/c.txt', ' D out/d.txt', '?? in/new.txt', '?? out']`
- HEAD: main one

## 9. The patterns now hold `out` too

Before: files `in/a.txt='a2'  in/deep/ (empty)  in/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

`git read-tree --reset HEAD~1`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d'  out/deep/e.txt='e' bit  top.txt='top'`
- status `['MM in/a.txt', 'AD in/deep/b.txt', 'D  in/new.txt', 'M  out/c.txt', 'AD out/d.txt', 'D  out/new.txt', '?? in/new.txt']`

Then `git update-ref refs/heads/main HEAD~1`: exit 0
- status `[' M in/a.txt', ' D in/deep/b.txt', ' D out/d.txt', '?? in/new.txt']`
- HEAD: main one

## 10. The patterns no longer hold `in/deep`

Before: files `in/a.txt='a2'  in/deep/ (empty)  in/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

`git read-tree --reset HEAD~1`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d'  out/deep/e.txt='e' bit  top.txt='top'`
- status `['MM in/a.txt', 'AD in/deep/b.txt', 'D  in/new.txt', 'M  out/c.txt', 'AD out/d.txt', 'D  out/new.txt', '?? in/new.txt']`

Then `git update-ref refs/heads/main HEAD~1`: exit 0
- status `[' M in/a.txt', ' D in/deep/b.txt', ' D out/d.txt', '?? in/new.txt']`
- HEAD: main one

## 11. No pattern file

Before: files `in/a.txt='a2'  in/deep/ (empty)  in/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

`git read-tree --reset HEAD~1`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d'  out/deep/e.txt='e' bit  top.txt='top'`
- status `['MM in/a.txt', 'AD in/deep/b.txt', 'D  in/new.txt', 'M  out/c.txt', 'AD out/d.txt', 'D  out/new.txt', '?? in/new.txt']`

Then `git update-ref refs/heads/main HEAD~1`: exit 0
- status `[' M in/a.txt', ' D in/deep/b.txt', ' D out/d.txt', '?? in/new.txt']`
- HEAD: main one

## 12. A file inside has the bit

Before: files `in/deep/ (empty)  in/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2' bit  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

`git read-tree --reset HEAD~1`: exit 0
- index `in/a.txt='a' bit  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d'  out/deep/e.txt='e' bit  top.txt='top'`
- status `['M  in/a.txt', 'AD in/deep/b.txt', 'D  in/new.txt', 'M  out/c.txt', 'AD out/d.txt', 'D  out/new.txt', '?? in/new.txt']`

Then `git update-ref refs/heads/main HEAD~1`: exit 0
- status `[' D in/deep/b.txt', ' D out/d.txt', '?? in/new.txt']`
- HEAD: main one

## 13. After the undo: what the next commands do with the file outside that came back

Before: files `in/a.txt='a2'  in/deep/ (empty)  in/new.txt='new'  top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

`git read-tree --reset HEAD~1`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d'  out/deep/e.txt='e' bit  top.txt='top'`
- status `['MM in/a.txt', 'AD in/deep/b.txt', 'D  in/new.txt', 'M  out/c.txt', 'AD out/d.txt', 'D  out/new.txt', '?? in/new.txt']`

Then `git update-ref refs/heads/main HEAD~1`: exit 0
- status `[' M in/a.txt', ' D in/deep/b.txt', ' D out/d.txt', '?? in/new.txt']`
- HEAD: main one

Then `git add -A`: exit 0
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c' bit  out/d.txt='d'  out/deep/e.txt='e' bit  top.txt='top'`
- status `['M  in/a.txt', 'D  in/deep/b.txt', 'A  in/new.txt', ' D out/d.txt']`

Then `git commit -qm again`: exit 0
- status `[' D out/d.txt']`
- HEAD: main again

`git read-tree --reset HEAD~1`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d'  out/deep/e.txt='e' bit  top.txt='top'`
- status `['MM in/a.txt', 'AD in/deep/b.txt', 'D  in/new.txt', 'M  out/c.txt', 'AD out/d.txt', 'D  out/new.txt', '?? in/new.txt']`

Then `git update-ref refs/heads/main HEAD~1`: exit 0
- status `[' M in/a.txt', ' D in/deep/b.txt', ' D out/d.txt', '?? in/new.txt']`
- HEAD: main one

Then `git commit -qam again`: exit 0
- index `in/a.txt='a2'  out/c.txt='c' bit  out/d.txt='d'  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' D out/d.txt', '?? in/new.txt']`
- HEAD: main again

`git read-tree --reset HEAD~1`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d'  out/deep/e.txt='e' bit  top.txt='top'`
- status `['MM in/a.txt', 'AD in/deep/b.txt', 'D  in/new.txt', 'M  out/c.txt', 'AD out/d.txt', 'D  out/new.txt', '?? in/new.txt']`

Then `git update-ref refs/heads/main HEAD~1`: exit 0
- status `[' M in/a.txt', ' D in/deep/b.txt', ' D out/d.txt', '?? in/new.txt']`
- HEAD: main one

Then `git switch -c other`: exit 0
- standard error:
```
Switched to a new branch 'other'
```
- HEAD: other one

`git read-tree --reset HEAD~1`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d'  out/deep/e.txt='e' bit  top.txt='top'`
- status `['MM in/a.txt', 'AD in/deep/b.txt', 'D  in/new.txt', 'M  out/c.txt', 'AD out/d.txt', 'D  out/new.txt', '?? in/new.txt']`

Then `git update-ref refs/heads/main HEAD~1`: exit 0
- status `[' M in/a.txt', ' D in/deep/b.txt', ' D out/d.txt', '?? in/new.txt']`
- HEAD: main one

Then `git stash push`: exit 0
- standard output:
```
Saved working directory and index state WIP on main: <id> one
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/new.txt='new'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['?? in/new.txt']`
- stashes: 1

## What follows from case 1, seen in case 13

After the undo the changes of the commit inside the patterns are in the working folder, ready to be committed again. Its changes outside are not: the entry of
`out/c.txt` is back at `c` with the bit, no file holds `c2`, and `out/new.txt` is nowhere. The next commit leaves them out without a word; only the undone commit
(ORIG_HEAD in the app) still has them.
## Not shown by a run, so not in this sheet

Undo of a merge or of the first commit, Windows and macOS.
