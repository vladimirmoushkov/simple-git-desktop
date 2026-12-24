# `git worktree add` in a sparse checkout: what Git 2.56.1 does

Every line below was recorded by running Git 2.56.1 on Linux in disposable repositories. Nothing here comes from Git's source.

**The repository.** `main` holds `top.txt` (text `top`), `in/a.txt` (`a`), `in/deep/b.txt` (`b`), `out/c.txt` (`c`), `out/d.txt` (`d`), `out/deep/e.txt` (`e`).
`core.sparseCheckout` and `core.sparseCheckoutCone` are on, the pattern file is `/*`, `!/*/`, `/in/`; so `out/` is left out: its entries have the
skip-worktree bit and its files are not on the disk.
The branch `many` has `in/a.txt` as `a2`, `out/c.txt` as `c2`, a new `out/new.txt` and no `out/d.txt`.

**How to read a case.** Each command line that does not begin with "Then" starts from a fresh copy of the state under "Before". Listed are only the
parts that a command changed: files (`name='text'`, `\n` is a new line), index (`bit`: the entry has the skip-worktree bit in the index file; `stage`: a
conflict), `git status --porcelain -uall`, HEAD (branch and the subject of its commit), and what is left in the Git folder. `mine` is a person's text.
`<id>` and `<folder>` stand for a commit and a path. The list of changed files that a merge prints is left out. "The same" in a title means the case before it.
"The patterns now hold" or "no longer hold" means that the pattern file was replaced afterwards, without `git sparse-checkout reapply`.

**CHANGED OR GONE** marks a command after which a person's file or link is no longer there with its content, and is in no stash either.

"nothing changed" is about the checkout the command was started for.


## 1. The settings are in the repository's `config`

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git worktree add -b new <folder>/wt HEAD`: exit 0
- standard output:
```
HEAD is now at <id> base
```
- standard error:
```
Preparing worktree (new branch 'new')
```
- nothing changed
- the new worktree: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`, index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`, status `[]`, HEAD: new base
- its `info/sparse-checkout`: `'/*\n!/*/\n/in/\n'`
- its `config.worktree`: not there

`git worktree add <folder>/wt many`: exit 0
- standard output:
```
HEAD is now at <id> many
```
- standard error:
```
Preparing worktree (checking out 'many')
```
- nothing changed
- the new worktree: files `in/a.txt='a2'  in/deep/b.txt='b'  top.txt='top'`, index `in/a.txt='a2'  in/deep/b.txt='b'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`, status `[]`, HEAD: many many
- its `info/sparse-checkout`: `'/*\n!/*/\n/in/\n'`
- its `config.worktree`: not there

## 2. The settings are in `config.worktree` (what `git sparse-checkout set` writes)

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git worktree add -b new <folder>/wt HEAD`: exit 0
- standard output:
```
HEAD is now at <id> base
```
- standard error:
```
Preparing worktree (new branch 'new')
```
- nothing changed
- the new worktree: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`, index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`, status `[]`, HEAD: new base
- its `info/sparse-checkout`: `'/*\n!/*/\n/in/\n'`
- its `config.worktree`: `'[core]\n\tsparseCheckout = true\n\tsparseCheckoutCone = true\n'`

`git worktree add <folder>/wt many`: exit 0
- standard output:
```
HEAD is now at <id> many
```
- standard error:
```
Preparing worktree (checking out 'many')
```
- nothing changed
- the new worktree: files `in/a.txt='a2'  in/deep/b.txt='b'  top.txt='top'`, index `in/a.txt='a2'  in/deep/b.txt='b'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`, status `[]`, HEAD: many many
- its `info/sparse-checkout`: `'/*\n!/*/\n/in/\n'`
- its `config.worktree`: `'[core]\n\tsparseCheckout = true\n\tsparseCheckoutCone = true\n'`

## 3. The same, `config.worktree` also holds `core.bare = false` and a setting of the person

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git worktree add -b new <folder>/wt HEAD`: exit 0
- standard output:
```
HEAD is now at <id> base
```
- standard error:
```
Preparing worktree (new branch 'new')
```
- nothing changed
- the new worktree: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`, index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`, status `[]`, HEAD: new base
- its `info/sparse-checkout`: `'/*\n!/*/\n/in/\n'`
- its `config.worktree`: `'[core]\n\tsparseCheckout = true\n\tsparseCheckoutCone = true\n\tbare = false\n[user]\n\tnickname = x\n'`

## 4. The same, with `core.worktree` in it

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git worktree add -b new <folder>/wt HEAD`: exit 0
- standard output:
```
HEAD is now at <id> base
```
- standard error:
```
Preparing worktree (new branch 'new')
```
- nothing changed
- the new worktree: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`, index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`, status `[]`, HEAD: new base
- its `info/sparse-checkout`: `'/*\n!/*/\n/in/\n'`
- its `config.worktree`: `'[core]\n\tsparseCheckout = true\n\tsparseCheckoutCone = true\n'`

## 5. The same, with `sparse.expectFilesOutsideOfPatterns` in it

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git worktree add -b new <folder>/wt HEAD`: exit 0
- standard output:
```
HEAD is now at <id> base
```
- standard error:
```
Preparing worktree (new branch 'new')
```
- nothing changed
- the new worktree: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`, index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`, status `[]`, HEAD: new base
- its `info/sparse-checkout`: `'/*\n!/*/\n/in/\n'`
- its `config.worktree`: `'[core]\n\tsparseCheckout = true\n\tsparseCheckoutCone = true\n[sparse]\n\texpectFilesOutsideOfPatterns = true\n'`

## 6. Patterns that are not cone patterns

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git worktree add -b new <folder>/wt HEAD`: exit 0
- standard output:
```
HEAD is now at <id> base
```
- standard error:
```
Preparing worktree (new branch 'new')
```
- nothing changed
- the new worktree: files `out/deep/e.txt='e'  top.txt='top'`, index `in/a.txt='a' bit  in/deep/b.txt='b' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e'  top.txt='top'`, status `[]`, HEAD: new base
- its `info/sparse-checkout`: `'/top.txt\n/out/deep/\n'`
- its `config.worktree`: `'[core]\n\tsparseCheckout = true\n\tsparseCheckoutCone = false\n'`

`git worktree add <folder>/wt many`: exit 0
- standard output:
```
HEAD is now at <id> many
```
- standard error:
```
Preparing worktree (checking out 'many')
```
- nothing changed
- the new worktree: files `out/deep/e.txt='e'  top.txt='top'`, index `in/a.txt='a2' bit  in/deep/b.txt='b' bit  out/c.txt='c2' bit  out/deep/e.txt='e'  out/new.txt='new' bit  top.txt='top'`, status `[]`, HEAD: many many
- its `info/sparse-checkout`: `'/top.txt\n/out/deep/\n'`
- its `config.worktree`: `'[core]\n\tsparseCheckout = true\n\tsparseCheckoutCone = false\n'`

## 7. No pattern file

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git worktree add -b new <folder>/wt HEAD`: exit 0
- standard output:
```
HEAD is now at <id> base
```
- standard error:
```
Preparing worktree (new branch 'new')
```
- nothing changed
- the new worktree: files `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  top.txt='top'`, index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  top.txt='top'`, status `[]`, HEAD: new base
- its `info/sparse-checkout`: not there
- its `config.worktree`: not there

## 8. An empty pattern file, cone

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git worktree add -b new <folder>/wt HEAD`: exit 0
- standard output:
```
HEAD is now at <id> base
```
- standard error:
```
Preparing worktree (new branch 'new')
```
- nothing changed
- the new worktree: files `top.txt='top'`, index `in/a.txt='a' bit  in/deep/b.txt='b' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`, status `[]`, HEAD: new base
- its `info/sparse-checkout`: `''`
- its `config.worktree`: not there

## 9. An empty pattern file, not cone

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git worktree add -b new <folder>/wt HEAD`: exit 0
- standard output:
```
HEAD is now at <id> base
```
- standard error:
```
Preparing worktree (new branch 'new')
```
- nothing changed
- the new worktree: files ``, index `in/a.txt='a' bit  in/deep/b.txt='b' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top' bit`, status `[]`, HEAD: new base
- its `info/sparse-checkout`: `''`
- its `config.worktree`: not there

## 10. The patterns were changed since: they hold `out` too

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git worktree add -b new <folder>/wt HEAD`: exit 0
- standard output:
```
HEAD is now at <id> base
```
- standard error:
```
Preparing worktree (new branch 'new')
```
- nothing changed
- the new worktree: files `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  top.txt='top'`, index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  top.txt='top'`, status `[]`, HEAD: new base
- its `info/sparse-checkout`: `'/*\n!/*/\n/in/\n/out/\n'`
- its `config.worktree`: not there

## 11. The sparse checkout is off, but the pattern file is still there

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git worktree add -b new <folder>/wt HEAD`: exit 0
- standard output:
```
HEAD is now at <id> base
```
- standard error:
```
Preparing worktree (new branch 'new')
```
- nothing changed
- the new worktree: files `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  top.txt='top'`, index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  top.txt='top'`, status `[]`, HEAD: new base
- its `info/sparse-checkout`: not there
- its `config.worktree`: not there

## 12. Files are there outside and inside, edited and untracked

Before: files `in/a.txt='mine'  in/deep/b.txt='b'  out/c.txt='mine'  out/own.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M in/a.txt', ' M out/c.txt', '?? out/own.txt']`

`git worktree add -b new <folder>/wt HEAD`: exit 0
- standard output:
```
HEAD is now at <id> base
```
- standard error:
```
Preparing worktree (new branch 'new')
```
- nothing changed
- the new worktree: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`, index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`, status `[]`, HEAD: new base
- its `info/sparse-checkout`: `'/*\n!/*/\n/in/\n'`
- its `config.worktree`: not there

## 13. The folder of the new worktree exists and is empty

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git worktree add -b new <folder>/wt HEAD`: exit 0
- standard output:
```
HEAD is now at <id> base
```
- standard error:
```
Preparing worktree (new branch 'new')
```
- nothing changed
- the new worktree: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`, index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`, status `[]`, HEAD: new base
- its `info/sparse-checkout`: `'/*\n!/*/\n/in/\n'`
- its `config.worktree`: not there

## 14. The folder of the new worktree holds a person's file

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git worktree add -b new <folder>/wt HEAD`: exit 128
- standard error:
```
Preparing worktree (new branch 'new')
fatal: '<folder>/wt' already exists
```
- nothing changed

## 15. Started in a second worktree whose patterns hold `out` instead of `in`

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git -C <folder>/first worktree add -b new <folder>/wt HEAD`: exit 0
- standard output:
```
HEAD is now at <id> base
```
- standard error:
```
Preparing worktree (new branch 'new')
```
- nothing changed
- the new worktree: files `out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  top.txt='top'`, index `in/a.txt='a' bit  in/deep/b.txt='b' bit  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  top.txt='top'`, status `[]`, HEAD: new base
- its `info/sparse-checkout`: `'/*\n!/*/\n/out/\n'`
- its `config.worktree`: `'[core]\n\tsparseCheckout = true\n\tsparseCheckoutCone = true\n'`

## 16. The pattern file cannot be read

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git worktree add -b new <folder>/wt HEAD`: exit 0
- standard output:
```
HEAD is now at <id> base
```
- standard error:
```
Preparing worktree (new branch 'new')
error: failed to copy '.git/info/sparse-checkout' to '.git/worktrees/wt/info/sparse-checkout'; sparse-checkout may not work correctly
```
- nothing changed
- the new worktree: files `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  top.txt='top'`, index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  top.txt='top'`, status `[]`, HEAD: new base
- its `info/sparse-checkout`: not there
- its `config.worktree`: not there

## Not shown by a run, so not in this sheet

Submodules (one run: the folder of a submodule in the new worktree was empty), a partial clone, relative worktree paths, Windows and macOS.
