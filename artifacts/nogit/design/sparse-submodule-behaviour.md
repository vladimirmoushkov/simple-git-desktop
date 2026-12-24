# Submodules in a sparse checkout: what Git 2.56.1 does

Every line below was recorded by running Git 2.56.1 on Linux in disposable repositories. Nothing here comes from Git's source.

**The repository.** `main` holds `top.txt` (text `top`), `in/a.txt` (`a`), `in/deep/b.txt` (`b`), `out/c.txt` (`c`), `out/d.txt` (`d`), `out/deep/e.txt` (`e`), and the submodules `in/sub` and `out/sub`, both recorded at `lib 1`.
`core.sparseCheckout` and `core.sparseCheckoutCone` are on, the pattern file is `/*`, `!/*/`, `/in/`; so `out/` is left out: its entries have the
skip-worktree bit and its files are not on the disk.
The repository of both has two commits, `lib 1` and `lib 2`, and one file, `f.txt`, with that text. `.gitmodules` is not listed unless its entry has the bit.

**How to read a case.** Each command line that does not begin with "Then" starts from a fresh copy of the state under "Before". Listed are only the
parts that a command changed: files (`name='text'`, `\n` is a new line), index (`bit`: the entry has the skip-worktree bit in the index file; `stage`: a
conflict), `git status --porcelain -uall`, HEAD (branch and the subject of its commit), and what is left in the Git folder. `mine` is a person's text.
`<id>` and `<folder>` stand for a commit and a path. The list of changed files that a merge prints is left out. "The same" in a title means the case before it.
"The patterns now hold" or "no longer hold" means that the pattern file was replaced afterwards, without `git sparse-checkout reapply`.

**CHANGED OR GONE** marks a command after which a person's file or link is no longer there with its content, and is in no stash either.


## 1. Neither submodule was ever checked out

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (empty)  out/ (empty)  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  top.txt='top'`
- status `[]`

`git submodule update --init --recursive -- in/sub`: exit 0
- standard output:
```
Submodule path 'in/sub': checked out '<id>'
```
- standard error:
```
Submodule 'in/sub' (<folder>/lib) registered for path 'in/sub'
Cloning into '<folder>/r/in/sub'...
done.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 1)  in/sub/f.txt='lib 1'  out/ (empty)  top.txt='top'`

`git submodule update --init --recursive -- out/sub`: exit 0
- standard output:
```
Submodule path 'out/sub': checked out '<id>'
```
- standard error:
```
Submodule 'out/sub' (<folder>/lib) registered for path 'out/sub'
Cloning into '<folder>/r/out/sub'...
done.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (empty)  out/sub/ (repository at lib 1)  out/sub/f.txt='lib 1'  top.txt='top'`

`git submodule update --init --recursive -- in/sub out/sub`: exit 0
- standard output:
```
Submodule path 'in/sub': checked out '<id>'
Submodule path 'out/sub': checked out '<id>'
```
- standard error:
```
Submodule 'in/sub' (<folder>/lib) registered for path 'in/sub'
Submodule 'out/sub' (<folder>/lib) registered for path 'out/sub'
Cloning into '<folder>/r/in/sub'...
done.
Cloning into '<folder>/r/out/sub'...
done.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 1)  in/sub/f.txt='lib 1'  out/sub/ (repository at lib 1)  out/sub/f.txt='lib 1'  top.txt='top'`

`git submodule update --init --recursive`: exit 0
- standard output:
```
Submodule path 'in/sub': checked out '<id>'
Submodule path 'out/sub': checked out '<id>'
```
- standard error:
```
Submodule 'in/sub' (<folder>/lib) registered for path 'in/sub'
Submodule 'out/sub' (<folder>/lib) registered for path 'out/sub'
Cloning into '<folder>/r/in/sub'...
done.
Cloning into '<folder>/r/out/sub'...
done.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 1)  in/sub/f.txt='lib 1'  out/sub/ (repository at lib 1)  out/sub/f.txt='lib 1'  top.txt='top'`

`git submodule update --remote -- out/sub`: exit 0
- standard error:
```
Submodule path 'out/sub' not initialized
Maybe you want to use 'update --init'?
```
- nothing changed

## 2. The same, and a person's file is in the folder of `out/sub`

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (empty)  out/sub/own.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  top.txt='top'`
- status `[]`

`git submodule update --init --recursive -- out/sub`: exit 1
- standard error:
```
Submodule 'out/sub' (<folder>/lib) registered for path 'out/sub'
fatal: destination path '<folder>/r/out/sub' already exists and is not an empty directory.
fatal: clone of '<folder>/lib' into submodule path '<folder>/r/out/sub' failed
Failed to clone 'out/sub'. Retry scheduled
fatal: destination path '<folder>/r/out/sub' already exists and is not an empty directory.
fatal: clone of '<folder>/lib' into submodule path '<folder>/r/out/sub' failed
Failed to clone 'out/sub' a second time, aborting
```
- nothing changed

`git submodule update --init --recursive`: exit 1
- standard error:
```
Submodule 'in/sub' (<folder>/lib) registered for path 'in/sub'
Submodule 'out/sub' (<folder>/lib) registered for path 'out/sub'
Cloning into '<folder>/r/in/sub'...
done.
fatal: destination path '<folder>/r/out/sub' already exists and is not an empty directory.
fatal: clone of '<folder>/lib' into submodule path '<folder>/r/out/sub' failed
Failed to clone 'out/sub'. Retry scheduled
fatal: destination path '<folder>/r/out/sub' already exists and is not an empty directory.
fatal: clone of '<folder>/lib' into submodule path '<folder>/r/out/sub' failed
Failed to clone 'out/sub' a second time, aborting
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 2)  out/sub/own.txt='mine'  top.txt='top'`
- status `[' M in/sub']`

## 3. The same, and `out/sub` is a person's file

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (empty)  out/sub='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  top.txt='top'`
- status `[' T out/sub']`

`git submodule update --init --recursive -- out/sub`: exit 1
- standard error:
```
Submodule 'out/sub' (<folder>/lib) registered for path 'out/sub'
fatal: destination path '<folder>/r/out/sub' already exists and is not an empty directory.
fatal: clone of '<folder>/lib' into submodule path '<folder>/r/out/sub' failed
Failed to clone 'out/sub'. Retry scheduled
fatal: destination path '<folder>/r/out/sub' already exists and is not an empty directory.
fatal: clone of '<folder>/lib' into submodule path '<folder>/r/out/sub' failed
Failed to clone 'out/sub' a second time, aborting
```
- nothing changed

## 4. The same, and the patterns hold `out`

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (empty)  out/ (empty)  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  top.txt='top'`
- status `[]`

`git submodule update --init --recursive -- out/sub`: exit 0
- standard output:
```
Submodule path 'out/sub': checked out '<id>'
```
- standard error:
```
Submodule 'out/sub' (<folder>/lib) registered for path 'out/sub'
Cloning into '<folder>/r/out/sub'...
done.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (empty)  out/sub/ (repository at lib 1)  out/sub/f.txt='lib 1'  top.txt='top'`

## 5. Both were checked out once; `out/sub` is not on the disk now

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (empty)  out/ (empty)  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  top.txt='top'`
- status `[]`

`git submodule update --init --recursive -- out/sub`: exit 0
- standard output:
```
Submodule path 'out/sub': checked out '<id>'
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (empty)  out/sub/ (repository at lib 1)  out/sub/f.txt='lib 1'  top.txt='top'`

`git submodule update --recursive`: exit 0
- standard output:
```
Submodule path 'in/sub': checked out '<id>'
Submodule path 'out/sub': checked out '<id>'
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 1)  in/sub/f.txt='lib 1'  out/sub/ (repository at lib 1)  out/sub/f.txt='lib 1'  top.txt='top'`

## 6. Both stand at `lib 1`

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 1)  in/sub/f.txt='lib 1'  out/sub/ (repository at lib 1)  out/sub/f.txt='lib 1'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  top.txt='top'`
- status `[]`

`git submodule update --recursive`: exit 0
- nothing changed

`git submodule update --init --recursive -- out/sub`: exit 0
- nothing changed

`git submodule update --remote -- out/sub`: exit 0
- standard output:
```
Submodule path 'out/sub': checked out '<id>'
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 1)  in/sub/f.txt='lib 1'  out/sub/ (repository at lib 2)  out/sub/f.txt='lib 2'  top.txt='top'`
- status `[' M out/sub']`

`git submodule update --remote -- in/sub`: exit 0
- standard output:
```
Submodule path 'in/sub': checked out '<id>'
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 2)  in/sub/f.txt='lib 2'  out/sub/ (repository at lib 1)  out/sub/f.txt='lib 1'  top.txt='top'`
- status `[' M in/sub']`

## 7. The index records `lib 2` for both, both stand at `lib 1`

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 1)  in/sub/f.txt='lib 1'  out/sub/ (repository at lib 1)  out/sub/f.txt='lib 1'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 2  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 2  top.txt='top'`
- status `['MM in/sub', 'MM out/sub']`

`git submodule update --recursive`: exit 0
- standard output:
```
Submodule path 'in/sub': checked out '<id>'
Submodule path 'out/sub': checked out '<id>'
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 2)  in/sub/f.txt='lib 2'  out/sub/ (repository at lib 2)  out/sub/f.txt='lib 2'  top.txt='top'`
- status `['M  in/sub', 'M  out/sub']`

`git submodule update --init --recursive -- out/sub`: exit 0
- standard output:
```
Submodule path 'out/sub': checked out '<id>'
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 1)  in/sub/f.txt='lib 1'  out/sub/ (repository at lib 2)  out/sub/f.txt='lib 2'  top.txt='top'`
- status `['MM in/sub', 'M  out/sub']`

## 8. The same, a file in `out/sub` is edited

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 1)  in/sub/f.txt='lib 1'  out/sub/ (repository at lib 1)  out/sub/f.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 2  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 2  top.txt='top'`
- status `['MM in/sub', 'MM out/sub']`

`git submodule update --recursive`: exit 1
- standard output:
```
Submodule path 'in/sub': checked out '<id>'
```
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	f.txt
Please commit your changes or stash them before you switch branches.
Aborting
fatal: Unable to checkout '<id>' in submodule path 'out/sub'
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 2)  in/sub/f.txt='lib 2'  out/sub/ (repository at lib 1)  out/sub/f.txt='mine'  top.txt='top'`
- status `['M  in/sub', 'MM out/sub']`

## 9. `out/sub` was moved to `lib 2` by hand

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 1)  in/sub/f.txt='lib 1'  out/sub/ (repository at lib 2)  out/sub/f.txt='lib 2'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  top.txt='top'`
- status `[' M out/sub']`

`git submodule update --recursive`: exit 0
- standard output:
```
Submodule path 'out/sub': checked out '<id>'
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 1)  in/sub/f.txt='lib 1'  out/sub/ (repository at lib 1)  out/sub/f.txt='lib 1'  top.txt='top'`
- status `[]`

`git add -A`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1  top.txt='top'`

`git add -A -- out/sub`: exit 1
- standard error:
```
The following paths and/or pathspecs matched paths that exist
outside of your sparse-checkout definition, so will not be
updated in the index:
out/sub
hint: If you intend to update such entries, try one of the following:
hint: * Use the --sparse option.
hint: * Disable or modify the sparsity rules.
hint: Disable this message with "git config set advice.updateSparsePath false"
```
- nothing changed

## 10. A submodule inside was moved to `lib 2` by hand

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 2)  in/sub/f.txt='lib 2'  out/sub/ (repository at lib 1)  out/sub/f.txt='lib 1'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  top.txt='top'`
- status `[' M in/sub']`

`git add -A`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 2  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1  top.txt='top'`
- status `['M  in/sub']`

`git add -A -- in/sub`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 2  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1  top.txt='top'`
- status `['M  in/sub']`

## 11. The submodule inside has a sparse checkout of its own that leaves out `f.txt`; the index records `lib 2`

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 1)  in/sub/f.txt='lib 1'  out/sub/ (repository at lib 1)  out/sub/f.txt='lib 1'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 2  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1  top.txt='top'`
- status `['MM in/sub']`

`git submodule update --init --recursive -- in/sub`: exit 0
- standard output:
```
Submodule path 'in/sub': checked out '<id>'
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 2)  out/sub/ (repository at lib 1)  out/sub/f.txt='lib 1'  top.txt='top'`
- status `['M  in/sub']`

## 12. The patterns are not cone patterns and leave out `.gitmodules` too; neither submodule was ever checked out

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (empty)  out/ (empty)`
- index `.gitmodules='[submodule "in/sub"]\n\tpath = in/sub\n\turl = <folder>/lib\n[submodule "out/sub"]\n\tpath = out/sub\n\turl = <folder>/lib' bit  in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  top.txt='top' bit`
- status `[]`

`git submodule update --init --recursive -- in/sub`: exit 0
- standard output:
```
Submodule path 'in/sub': checked out '<id>'
```
- standard error:
```
Submodule 'in/sub' (<folder>/lib) registered for path 'in/sub'
Cloning into '<folder>/r/in/sub'...
done.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 1)  in/sub/f.txt='lib 1'  out/ (empty)`

`git submodule update --init --recursive -- out/sub`: exit 0
- standard output:
```
Submodule path 'out/sub': checked out '<id>'
```
- standard error:
```
Submodule 'out/sub' (<folder>/lib) registered for path 'out/sub'
Cloning into '<folder>/r/out/sub'...
done.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (empty)  out/sub/ (repository at lib 1)  out/sub/f.txt='lib 1'`

`git submodule update --init --recursive`: exit 0
- standard output:
```
Submodule path 'in/sub': checked out '<id>'
Submodule path 'out/sub': checked out '<id>'
```
- standard error:
```
Submodule 'in/sub' (<folder>/lib) registered for path 'in/sub'
Submodule 'out/sub' (<folder>/lib) registered for path 'out/sub'
Cloning into '<folder>/r/in/sub'...
done.
Cloning into '<folder>/r/out/sub'...
done.
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 1)  in/sub/f.txt='lib 1'  out/sub/ (repository at lib 1)  out/sub/f.txt='lib 1'`

## Not shown by a run, so not in this sheet

Nested submodules, `submodule.<name>.update` other than checkout, Windows and macOS. Adding and removing a submodule are refused by name in the app.
