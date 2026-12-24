# Switch, fast-forward and pull in a sparse checkout: what Git 2.56.1 does

Every line below was recorded by running Git 2.56.1 on Linux in disposable repositories. Nothing here comes from Git's source.
Not every rule is spelled out: where two cases seem to disagree, both were seen.

**The repository.** `main` holds `top.txt` (text `top`), `in/a.txt` (`a`), `in/deep/b.txt` (`b`), `out/c.txt` (`c`), `out/d.txt` (`d`),
`out/deep/e.txt` (`e`). `core.sparseCheckout` and `core.sparseCheckoutCone` are on, the pattern file is `/*`, `!/*/`, `/in/`; so
`out/` is left out: its entries have the skip-worktree bit and its files are not on the disk. The branches:

| Branch | Differs from `main` by |
| --- | --- |
| `same` | nothing |
| `many` | `in/a.txt` is `a2`, `out/c.txt` is `c2`, new `in/new.txt` and `out/new.txt` (`new`), without `in/deep/b.txt` and `out/d.txt` |
| `gone` | nothing below `out/` |
| `filled` | nothing below `out/`; `out` is a file (`a file`) |
| `renamed` | `in/a.txt` moved to `out/a.txt`, `out/c.txt` moved to `in/c.txt` |

**How to read a case.** "mine" is a person's text. Files: what is on the disk, `name='text'`. Index: `name='text'`, then `bit` when the
entry has the skip-worktree bit in the index file itself. A command that Git refuses (exit 1) leaves files, index and HEAD as they were.
"The same" in a title means the case before it. Left out of the output of a fast-forward: its list of changed files.
"Patterns" means the pattern file was replaced after the checkout was made, without `git sparse-checkout reapply`.

**LOSS** marks the cases in which Git ends with exit 0 and a person's file is gone or overwritten, without a copy anywhere. A full
checkout refuses the two of them that were compared (cases 6 and 21).


## 1. Nothing special

Before: files `in/a.txt='a' in/deep/b.txt='b' top.txt='top'`
status `[]`

`git switch many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

`git merge --ff-only many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

## 2. Untracked file where the target has a new file outside

Before: files `in/a.txt='a' in/deep/b.txt='b' out/new.txt='mine' top.txt='top'`
status `['?? out/new.txt']`

`git switch many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' out/new.txt='mine' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[' M out/new.txt']`

`git merge --ff-only many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' out/new.txt='mine' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[' M out/new.txt']`

## 3. The same, the untracked file holds what the target has

Before: files `in/a.txt='a' in/deep/b.txt='b' out/new.txt='new' top.txt='top'`
status `['?? out/new.txt']`

`git switch many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' out/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

## 4. The same, and the file is ignored

Before: files `in/a.txt='a' in/deep/b.txt='b' out/new.txt='mine' top.txt='top'`
status `[]`

`git switch many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' out/new.txt='mine' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[' M out/new.txt']`

`git merge --ff-only many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' out/new.txt='mine' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[' M out/new.txt']`

## 5. Untracked folder where the target has a new file outside

Before: files `in/a.txt='a' in/deep/b.txt='b' out/new.txt/own.txt='mine' top.txt='top'`
status `['?? out/new.txt/own.txt']`

`git switch many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' out/new.txt/own.txt='mine' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[' D out/new.txt', '?? out/new.txt/own.txt']`

## 6. Untracked file where the target has a new file inside

Before: files `in/a.txt='a' in/deep/b.txt='b' in/new.txt='mine' top.txt='top'`
status `['?? in/new.txt']`

`git switch many`: exit 0 **LOSS**
- standard error:
```
warning: The following paths were already present and thus not updated despite sparse patterns:
	in/new.txt
After fixing the above paths, you may want to run `git sparse-checkout reapply`.
Switched to branch 'many'
```
- files `in/a.txt='a2' in/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

`git merge --ff-only many`: exit 0 **LOSS**
- standard error:
```
warning: The following paths were already present and thus not updated despite sparse patterns:
	in/new.txt
After fixing the above paths, you may want to run `git sparse-checkout reapply`.
```
- files `in/a.txt='a2' in/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

## 7. A left-out file is there again, edited; the target changes it

Before: files `in/a.txt='a' in/deep/b.txt='b' out/c.txt='mine' top.txt='top'`
status `[' M out/c.txt']`

`git switch many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	out/c.txt
Please commit your changes or stash them before you switch branches.
Aborting
```

`git merge --ff-only many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by merge:
	out/c.txt
Please commit your changes or stash them before you merge.
Aborting
```

## 8. A left-out file is there again, edited; the target does not change it

Before: files `in/a.txt='a' in/deep/b.txt='b' out/deep/e.txt='mine' top.txt='top'`
status `[' M out/deep/e.txt']`

`git switch many`: exit 0
- standard output: `M out/deep/e.txt`
- standard error:
```
warning: The following paths are not up to date and were left despite sparse patterns:
	out/deep/e.txt
After fixing the above paths, you may want to run `git sparse-checkout reapply`.
Switched to branch 'many'
```
- files `in/a.txt='a2' in/new.txt='new' out/deep/e.txt='mine' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e'  out/new.txt='new' bit  top.txt='top'`
- status `[' M out/deep/e.txt']`

`git merge --ff-only many`: exit 0
- standard error:
```
warning: The following paths are not up to date and were left despite sparse patterns:
	out/deep/e.txt
After fixing the above paths, you may want to run `git sparse-checkout reapply`.
```
- files `in/a.txt='a2' in/new.txt='new' out/deep/e.txt='mine' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e'  out/new.txt='new' bit  top.txt='top'`
- status `[' M out/deep/e.txt']`

## 9. A left-out file is there again, unchanged; the target changes it

Before: files `in/a.txt='a' in/deep/b.txt='b' out/c.txt='c' top.txt='top'`
status `[]`

`git switch many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

`git merge --ff-only many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

## 10. A left-out file is there again, unchanged; the target does not change it

Before: files `in/a.txt='a' in/deep/b.txt='b' out/deep/e.txt='e' top.txt='top'`
status `[]`

`git switch many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

`git merge --ff-only many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

## 11. A left-out file is there again with what the target has

Before: files `in/a.txt='a' in/deep/b.txt='b' out/c.txt='c2' top.txt='top'`
status `[' M out/c.txt']`

`git switch many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	out/c.txt
Please commit your changes or stash them before you switch branches.
Aborting
```

## 12. A left-out file is there again, edited; the target deletes it

Before: files `in/a.txt='a' in/deep/b.txt='b' out/d.txt='mine' top.txt='top'`
status `[' M out/d.txt']`

`git switch many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	out/d.txt
Please commit your changes or stash them before you switch branches.
Aborting
```

`git merge --ff-only many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by merge:
	out/d.txt
Please commit your changes or stash them before you merge.
Aborting
```

## 13. A left-out file is there again, unchanged; the target deletes it

Before: files `in/a.txt='a' in/deep/b.txt='b' out/d.txt='d' top.txt='top'`
status `[]`

`git switch many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

## 14. Two left-out files are there again, edited; the target changes one

Before: files `in/a.txt='a' in/deep/b.txt='b' out/c.txt='mine' out/deep/e.txt='mine' top.txt='top'`
status `[' M out/c.txt', ' M out/deep/e.txt']`

`git switch many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	out/c.txt
Please commit your changes or stash them before you switch branches.
Aborting
```

## 15. An untracked file beside left-out files

Before: files `in/a.txt='a' in/deep/b.txt='b' out/own.txt='mine' top.txt='top'`
status `['?? out/own.txt']`

`git switch many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' out/own.txt='mine' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `['?? out/own.txt']`

`git switch gone`: exit 0
- files `in/a.txt='a' in/deep/b.txt='b' out/own.txt='mine' top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- status `['?? out/own.txt']`

## 16. A folder in the place of a left-out file; the target changes the file

Before: files `in/a.txt='a' in/deep/b.txt='b' out/c.txt/own.txt='mine' top.txt='top'`
status `[' D out/c.txt', '?? out/c.txt/own.txt']`

`git switch many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	out/c.txt
Please commit your changes or stash them before you switch branches.
Aborting
```

## 17. A link in the place of the folder outside; it leads to a folder with c.txt and own.txt

Before: files `in/a.txt='a' in/deep/b.txt='b' out -> ../away top.txt='top'`
status `[' D out/c.txt', '?? out']`

`git switch many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	out/c.txt
Please commit your changes or stash them before you switch branches.
Aborting
```

`git switch same`: exit 0
- standard output: `D out/c.txt`
- standard error:
```
warning: The following paths are not up to date and were left despite sparse patterns:
	out/c.txt
After fixing the above paths, you may want to run `git sparse-checkout reapply`.
Switched to branch 'same'
```
- files `in/a.txt='a' in/deep/b.txt='b' out -> ../away top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' D out/c.txt', '?? out']`

`git merge --ff-only many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by merge:
	out/c.txt
Please commit your changes or stash them before you merge.
Aborting
```

## 18. A link in the place of the folder outside; it leads to an empty folder

Before: files `in/a.txt='a' in/deep/b.txt='b' out -> ../away top.txt='top'`
status `['?? out']`

`git switch many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' out -> ../away top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `['?? out']`

`git switch same`: exit 0
- files `in/a.txt='a' in/deep/b.txt='b' out -> ../away top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['?? out']`

## 19. An untracked file in the place of the folder outside

Before: files `in/a.txt='a' in/deep/b.txt='b' out='mine' top.txt='top'`
status `['?? out']`

`git switch many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' out='mine' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `['?? out']`

`git switch same`: exit 0
- files `in/a.txt='a' in/deep/b.txt='b' out='mine' top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['?? out']`

`git switch filled`: exit 0 **LOSS**
- standard error:
```
warning: The following paths were already present and thus not updated despite sparse patterns:
	out
After fixing the above paths, you may want to run `git sparse-checkout reapply`.
Switched to branch 'filled'
```
- files `in/a.txt='a' in/deep/b.txt='b' out='a file' top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out='a file'  top.txt='top'`
- status `[]`

## 20. The target has a file where the folder outside is

Before: files `in/a.txt='a' in/deep/b.txt='b' top.txt='top'`
status `[]`

`git switch filled`: exit 0
- files `in/a.txt='a' in/deep/b.txt='b' out='a file' top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out='a file'  top.txt='top'`
- status `[]`

## 21. The same, with an untracked file in that folder

Before: files `in/a.txt='a' in/deep/b.txt='b' out/own.txt='mine' top.txt='top'`
status `['?? out/own.txt']`

`git switch filled`: exit 0 **LOSS**
- files `in/a.txt='a' in/deep/b.txt='b' out='a file' top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out='a file'  top.txt='top'`
- status `[]`

## 22. The same, with a left-out file there again, edited

Before: files `in/a.txt='a' in/deep/b.txt='b' out/c.txt='mine' top.txt='top'`
status `[' M out/c.txt']`

`git switch filled`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	out/c.txt
Please commit your changes or stash them before you switch branches.
Aborting
```

## 23. The target moves a file from inside to outside and another from outside to inside

Before: files `in/a.txt='a' in/deep/b.txt='b' top.txt='top'`
status `[]`

`git switch renamed`: exit 0
- files `in/c.txt='c' in/deep/b.txt='b' top.txt='top'`
- index `in/c.txt='c'  in/deep/b.txt='b'  out/a.txt='a' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

## 24. The same, with an edit in the file that moves out

Before: files `in/a.txt='mine' in/deep/b.txt='b' top.txt='top'`
status `[' M in/a.txt']`

`git switch renamed`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	in/a.txt
Please commit your changes or stash them before you switch branches.
Aborting
```

## 25. The same, with an untracked file where the other comes in

Before: files `in/a.txt='a' in/c.txt='mine' in/deep/b.txt='b' top.txt='top'`
status `['?? in/c.txt']`

`git switch renamed`: exit 0 **LOSS**
- standard error:
```
warning: The following paths were already present and thus not updated despite sparse patterns:
	in/c.txt
After fixing the above paths, you may want to run `git sparse-checkout reapply`.
Switched to branch 'renamed'
```
- files `in/c.txt='c' in/deep/b.txt='b' top.txt='top'`
- index `in/c.txt='c'  in/deep/b.txt='b'  out/a.txt='a' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

## 26. The pattern file now holds the folder outside too

Before: files `in/a.txt='a' in/deep/b.txt='b' top.txt='top'`
status `[]`

`git switch same`: exit 0
- files `in/a.txt='a' in/deep/b.txt='b' out/c.txt='c' out/d.txt='d' out/deep/e.txt='e' top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  top.txt='top'`
- status `[]`

`git switch many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' out/c.txt='c2' out/deep/e.txt='e' out/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2'  out/deep/e.txt='e'  out/new.txt='new'  top.txt='top'`
- status `[]`

## 27. The same, with an edited left-out file there

Before: files `in/a.txt='a' in/deep/b.txt='b' out/c.txt='mine' top.txt='top'`
status `[' M out/c.txt']`

`git switch same`: exit 0
- standard output: `M out/c.txt`
- files `in/a.txt='a' in/deep/b.txt='b' out/c.txt='mine' out/d.txt='d' out/deep/e.txt='e' top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  top.txt='top'`
- status `[' M out/c.txt']`

`git switch many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	out/c.txt
Please commit your changes or stash them before you switch branches.
Aborting
```

## 28. The same, with an untracked file where the target has a new file

Before: files `in/a.txt='a' in/deep/b.txt='b' out/new.txt='mine' top.txt='top'`
status `['?? out/new.txt']`

`git switch many`: exit 0 **LOSS**
- standard error:
```
warning: The following paths were already present and thus not updated despite sparse patterns:
	out/new.txt
After fixing the above paths, you may want to run `git sparse-checkout reapply`.
Switched to branch 'many'
```
- files `in/a.txt='a2' in/new.txt='new' out/c.txt='c2' out/deep/e.txt='e' out/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2'  out/deep/e.txt='e'  out/new.txt='new'  top.txt='top'`
- status `[]`

## 29. The pattern file no longer holds in/deep

Before: files `in/a.txt='a' in/deep/b.txt='b' top.txt='top'`
status `[]`

`git switch same`: exit 0
- files `in/a.txt='a' top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git switch many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

`git merge --ff-only many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

## 30. The same, with an edit in in/deep/b.txt

Before: files `in/a.txt='a' in/deep/b.txt='mine' top.txt='top'`
status `[' M in/deep/b.txt']`

`git switch same`: exit 0
- standard output: `M in/deep/b.txt`
- standard error:
```
warning: The following paths are not up to date and were left despite sparse patterns:
	in/deep/b.txt
After fixing the above paths, you may want to run `git sparse-checkout reapply`.
Switched to branch 'same'
```
- files `in/a.txt='a' in/deep/b.txt='mine' top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M in/deep/b.txt']`

`git switch many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	in/deep/b.txt
Please commit your changes or stash them before you switch branches.
Aborting
```

## 31. The same, in/deep/b.txt written again with the same text and another time

Before: files `in/a.txt='a' in/deep/b.txt='b' top.txt='top'`
status `[]`

`git switch same`: exit 0
- files `in/a.txt='a' top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

## 32. The same, with an untracked and an ignored file in in/deep

Before: files `in/a.txt='a' in/deep/b.txt='b' in/deep/own.txt='mine' in/deep/x.log='log' top.txt='top'`
status `['?? in/deep/own.txt']`

`git switch same`: exit 0
- files `in/a.txt='a' in/deep/own.txt='mine' in/deep/x.log='log' top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['?? in/deep/own.txt']`

## 33. The same, in/deep/b.txt is staged with another text

Before: files `in/a.txt='a' in/deep/b.txt='staged' top.txt='top'`
index `in/a.txt='a'  in/deep/b.txt='staged'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
status `['M  in/deep/b.txt']`

`git switch same`: exit 0
- standard output: `M in/deep/b.txt`
- files `in/a.txt='a' top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='staged' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['M  in/deep/b.txt']`

`git switch many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	in/deep/b.txt
Please commit your changes or stash them before you switch branches.
Aborting
```

## 34. The same, in/deep/b.txt was deleted by hand

Before: files `in/a.txt='a' in/deep/ (empty) top.txt='top'`
status `[' D in/deep/b.txt']`

`git switch same`: exit 0
- files `in/a.txt='a' top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

## 35. No pattern file

Before: files `in/a.txt='a' in/deep/b.txt='b' top.txt='top'`
status `[]`

`git switch same`: exit 0
- files `in/a.txt='a' in/deep/b.txt='b' top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git switch many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' out/c.txt='c2' out/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new'  top.txt='top'`
- status `[]`

## 36. An empty pattern file, cone

Before: files `in/a.txt='a' in/deep/b.txt='b' top.txt='top'`
status `[]`

`git switch same`: exit 0
- files `top.txt='top'`
- index `in/a.txt='a' bit  in/deep/b.txt='b' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

## 37. An empty pattern file, not cone

Before: files `in/a.txt='a' in/deep/b.txt='b' top.txt='top'`
status `[]`

`git switch same`: exit 0
- files ``
- index `in/a.txt='a' bit  in/deep/b.txt='b' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top' bit`
- status `[]`

## 38. The same, with an edited, an untracked and an ignored file

Before: files `in/a.txt='mine' in/deep/b.txt='b' in/own.txt='mine' in/x.log='log' top.txt='top'`
status `[' M in/a.txt', '?? in/own.txt']`

`git switch same`: exit 0
- standard output: `M in/a.txt`
- standard error:
```
warning: The following paths are not up to date and were left despite sparse patterns:
	in/a.txt
After fixing the above paths, you may want to run `git sparse-checkout reapply`.
Switched to branch 'same'
```
- files `in/a.txt='mine' in/own.txt='mine' in/x.log='log'`
- index `in/a.txt='a'  in/deep/b.txt='b' bit  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top' bit`
- status `[' M in/a.txt', '?? in/own.txt']`

## 39. Sparse.expectFilesOutsideOfPatterns; an edited left-out file the target changes

Before: files `in/a.txt='a' in/deep/b.txt='b' out/c.txt='mine' top.txt='top'`
status `[]`

`git switch many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' out/c.txt='mine' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

## 40. Sparse.expectFilesOutsideOfPatterns; an edited left-out file the target does not change

Before: files `in/a.txt='a' in/deep/b.txt='b' out/deep/e.txt='mine' top.txt='top'`
status `[]`

`git switch many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' out/deep/e.txt='mine' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

## 41. Sparse.expectFilesOutsideOfPatterns; the pattern file now holds the edited file

Before: files `in/a.txt='a' in/deep/b.txt='b' out/c.txt='mine' top.txt='top'`
status `[]`

`git switch same`: exit 0
- standard error:
```
warning: The following paths were already present and thus not updated despite sparse patterns:
	out/c.txt
After fixing the above paths, you may want to run `git sparse-checkout reapply`.
Switched to branch 'same'
```
- files `in/a.txt='a' in/deep/b.txt='b' out/c.txt='mine' out/d.txt='d' out/deep/e.txt='e' top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  top.txt='top'`
- status `[' M out/c.txt']`

`git switch many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	out/c.txt
Please commit your changes or stash them before you switch branches.
Aborting
```

## 42. A file inside has the bit and is not there

Before: files `in/deep/b.txt='b' top.txt='top'`
index `in/a.txt='a' bit  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
status `[]`

`git switch same`: exit 0
- files `in/a.txt='a' in/deep/b.txt='b' top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git switch many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

## 43. A file inside has the bit and is there, edited

Before: files `in/a.txt='mine' in/deep/b.txt='b' top.txt='top'`
index `in/a.txt='a' bit  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
status `[' M in/a.txt']`

`git switch same`: exit 0
- standard output: `M in/a.txt`
- files `in/a.txt='mine' in/deep/b.txt='b' top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M in/a.txt']`

`git switch many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	in/a.txt
Please commit your changes or stash them before you switch branches.
Aborting
```

## 44. A change outside is staged and its file is gone; the target changes it otherwise

Before: files `in/a.txt='a' in/deep/b.txt='b' out/ (empty) top.txt='top'`
index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='staged'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
status `['MD out/c.txt']`

`git switch many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	out/c.txt
Please commit your changes or stash them before you switch branches.
Aborting
```

## 45. A change outside is staged and its file is gone; the target does not change it

Before: files `in/a.txt='a' in/deep/b.txt='b' out/deep/ (empty) top.txt='top'`
index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='staged'  top.txt='top'`
status `['MD out/deep/e.txt']`

`git switch many`: exit 0
- standard output: `M out/deep/e.txt`
- files `in/a.txt='a2' in/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='staged' bit  out/new.txt='new' bit  top.txt='top'`
- status `['M  out/deep/e.txt']`

## 46. A deletion outside is staged; the target changes the file

Before: files `in/a.txt='a' in/deep/b.txt='b' top.txt='top'`
index `in/a.txt='a'  in/deep/b.txt='b'  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
status `['D  out/c.txt']`

`git switch many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	out/c.txt
Please commit your changes or stash them before you switch branches.
Aborting
```

## 47. A new file outside is staged and gone; the target does not have it

Before: files `in/a.txt='a' in/deep/b.txt='b' out/ (empty) top.txt='top'`
index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/mine.txt='staged'  top.txt='top'`
status `['AD out/mine.txt']`

`git switch many`: exit 0
- standard output: `A out/mine.txt`
- files `in/a.txt='a2' in/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/mine.txt='staged' bit  out/new.txt='new' bit  top.txt='top'`
- status `['A  out/mine.txt']`

## 48. The target drops the whole folder outside

Before: files `in/a.txt='a' in/deep/b.txt='b' top.txt='top'`
status `[]`

`git switch gone`: exit 0
- files `in/a.txt='a' in/deep/b.txt='b' top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- status `[]`

## 49. Back to a branch that has the folder outside

Before: files `in/a.txt='a' in/deep/b.txt='b' top.txt='top'`
index `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
status `[]`

`git switch main`: exit 0
- files `in/a.txt='a' in/deep/b.txt='b' top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

## 50. Back to it, with an untracked file at one of its paths

Before: files `in/a.txt='a' in/deep/b.txt='b' out/c.txt='mine' top.txt='top'`
index `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
status `['?? out/c.txt']`

`git switch main`: exit 0
- files `in/a.txt='a' in/deep/b.txt='b' out/c.txt='mine' top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M out/c.txt']`

## 51. The folder outside is there and cannot be entered

Before: `out/c.txt='mine'` is on the disk, and the folder `out` has no permissions at all.

`git switch many`: exit 1
- standard error:
```
error: cannot stat 'out/d.txt': Permission denied
```

## 52. Not cone, the patterns name single files (/top.txt, /in/, /out/new.txt)

Before: files `in/a.txt='a' in/deep/b.txt='b' top.txt='top'`
status `[]`

`git switch many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' out/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new'  top.txt='top'`
- status `[]`

## 53. Not cone, a later line takes a file out again (/in/, !/in/new.txt)

Before: files `in/a.txt='a' in/deep/b.txt='b' top.txt='top'`
status `[]`

`git switch many`: exit 0
- files `in/a.txt='a2' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new' bit  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

## 54. A file left despite the patterns and a file already present, in one move

Before: files `in/a.txt='a' in/deep/b.txt='b' in/new.txt='new' out/deep/e.txt='mine' top.txt='top'`
status `[' M out/deep/e.txt', '?? in/new.txt']`

`git switch many`: exit 0
- standard output: `M out/deep/e.txt`
- standard error:
```
warning: The following paths are not up to date and were left despite sparse patterns:
	out/deep/e.txt
warning: The following paths were already present and thus not updated despite sparse patterns:
	in/new.txt
After fixing the above paths, you may want to run `git sparse-checkout reapply`.
Switched to branch 'many'
```
- files `in/a.txt='a2' in/new.txt='new' out/deep/e.txt='mine' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e'  out/new.txt='new' bit  top.txt='top'`
- status `[' M out/deep/e.txt']`

`git merge --ff-only many`: exit 0
- standard error:
```
warning: The following paths are not up to date and were left despite sparse patterns:
	out/deep/e.txt
warning: The following paths were already present and thus not updated despite sparse patterns:
	in/new.txt
After fixing the above paths, you may want to run `git sparse-checkout reapply`.
```
- files `in/a.txt='a2' in/new.txt='new' out/deep/e.txt='mine' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e'  out/new.txt='new' bit  top.txt='top'`
- status `[' M out/deep/e.txt']`

## 55. A changed file in the way and an untracked file inside, in one move

Before: files `in/a.txt='a' in/deep/b.txt='b' in/new.txt='mine' out/c.txt='mine' top.txt='top'`
status `[' M out/c.txt', '?? in/new.txt']`

`git switch many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	out/c.txt
Please commit your changes or stash them before you switch branches.
Aborting
```

## 56. An ignored file where the target has a new file inside

Before: files `in/a.txt='a' in/deep/b.txt='b' in/new.txt='mine' top.txt='top'`
status `[]`

`git switch many`: exit 0
- files `in/a.txt='a2' in/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

## 57. An untracked folder where the target has a new file inside

Before: files `in/a.txt='a' in/deep/b.txt='b' in/new.txt/own.txt='mine' top.txt='top'`
status `['?? in/new.txt/own.txt']`

`git switch many`: exit 0 **LOSS**
- files `in/a.txt='a2' in/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

`git merge --ff-only many`: exit 0 **LOSS**
- files `in/a.txt='a2' in/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

## 58. A link where the target has a new file inside

Before: files `in/a.txt='a' in/deep/b.txt='b' in/new.txt -> ../../keep.txt top.txt='top'`
status `['?? in/new.txt']`

`git switch many`: exit 0 **LOSS**
- standard error:
```
warning: The following paths were already present and thus not updated despite sparse patterns:
	in/new.txt
After fixing the above paths, you may want to run `git sparse-checkout reapply`.
Switched to branch 'many'
```
- files `in/a.txt='a2' in/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

## 59. A link in the place of the folder outside, which the patterns now hold

Before: files `in/a.txt='a' in/deep/b.txt='b' out -> ../away top.txt='top'`
status `[' D out/c.txt', '?? out']`

`git switch same`: exit 0
- standard output: `D out/c.txt`
- standard error:
```
warning: The following paths were already present and thus not updated despite sparse patterns:
	out
	out
After fixing the above paths, you may want to run `git sparse-checkout reapply`.
Switched to branch 'same'
```
- files `in/a.txt='a' in/deep/b.txt='b' out -> ../away top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  top.txt='top'`
- status `[' D out/c.txt', ' D out/d.txt', ' D out/deep/e.txt', '?? out']`

`git switch many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	out/c.txt
Please commit your changes or stash them before you switch branches.
Aborting
```

## 60. Pull: nothing special

Before: files `in/a.txt='a' in/deep/b.txt='b' top.txt='top'`
status `[]`

`git pull --ff-only`: exit 0
- files `in/a.txt='a2' in/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`

## 61. Pull: an edited left-out file the target changes

Before: files `in/a.txt='a' in/deep/b.txt='b' out/c.txt='mine' top.txt='top'`
status `[' M out/c.txt']`

`git pull --ff-only`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by merge:
	out/c.txt
Please commit your changes or stash them before you merge.
Aborting
```

## 62. Pull: an edited left-out file the target does not change

Before: files `in/a.txt='a' in/deep/b.txt='b' out/deep/e.txt='mine' top.txt='top'`
status `[' M out/deep/e.txt']`

`git pull --ff-only`: exit 0
- standard error:
```
warning: The following paths are not up to date and were left despite sparse patterns:
	out/deep/e.txt
After fixing the above paths, you may want to run `git sparse-checkout reapply`.
```
- files `in/a.txt='a2' in/new.txt='new' out/deep/e.txt='mine' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e'  out/new.txt='new' bit  top.txt='top'`
- status `[' M out/deep/e.txt']`

## 63. Pull: untracked file where the target has a new file outside

Before: files `in/a.txt='a' in/deep/b.txt='b' out/new.txt='mine' top.txt='top'`
status `['?? out/new.txt']`

`git pull --ff-only`: exit 0
- files `in/a.txt='a2' in/new.txt='new' out/new.txt='mine' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[' M out/new.txt']`

## 64. Pull: untracked file where the target has a new file inside

Before: files `in/a.txt='a' in/deep/b.txt='b' in/new.txt='mine' top.txt='top'`
status `['?? in/new.txt']`

`git pull --ff-only`: exit 0 **LOSS**
- standard error:
```
warning: The following paths were already present and thus not updated despite sparse patterns:
	in/new.txt
After fixing the above paths, you may want to run `git sparse-checkout reapply`.
```
- files `in/a.txt='a2' in/new.txt='new' top.txt='top'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'`
- status `[]`


# Submodules

Another repository: the same files, and the submodules `in/sub` and `out/sub`, both recorded at `lib 1`. Their repository has two commits, `lib 1` and `lib 2`, and one
file, `f.txt`, with that text. The branches begin at `main`: `same`, `moved` (both at `lib 2`), `added` (also `in/sub2` and `out/sub2`), `removed` (without both),
`replaced` (both are files). In the cases from here on only what a command changed is listed, `.gitmodules` is not listed, and **CHANGED OR GONE** is what LOSS was above.

## 65. Submodules `in/sub` and `out/sub`, both checked out at `lib 1` when the sparse checkout was turned on

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 1)  in/sub/f.txt='lib 1'  out/sub/ (repository at lib 1)  out/sub/f.txt='lib 1'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  top.txt='top'`
- status `[]`

`git switch same`: exit 0
- standard error:
```
warning: unable to rmdir 'out/sub': Directory not empty
Switched to branch 'same'
```
- HEAD: same same

`git switch moved`: exit 0
- standard output:
```
M	in/sub
M	out/sub
```
- standard error:
```
warning: unable to rmdir 'out/sub': Directory not empty
Switched to branch 'moved'
```
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 2  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 2 bit  top.txt='top'`
- status `[' M in/sub', ' M out/sub']`
- HEAD: moved moved

`git switch added`: exit 0
- standard error:
```
warning: unable to rmdir 'out/sub': Directory not empty
Switched to branch 'added'
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 1)  in/sub/f.txt='lib 1'  in/sub2/ (empty)  out/sub/ (repository at lib 1)  out/sub/f.txt='lib 1'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  in/sub2=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  out/sub2=submodule at lib 1 bit  top.txt='top'`
- HEAD: added added

`git switch removed`: exit 0
- standard error:
```
warning: unable to rmdir 'in/sub': Directory not empty
warning: unable to rmdir 'out/sub': Directory not empty
Switched to branch 'removed'
```
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['?? in/sub/', '?? out/sub/']`
- HEAD: removed removed

`git switch replaced`: exit 0
- standard error:
```
warning: unable to unlink 'out/sub': Is a directory
Switched to branch 'replaced'
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub='a file'  out/sub/ (repository at lib 1)  out/sub/f.txt='lib 1'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub='a file'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub='a file' bit  top.txt='top'`
- status `[' T out/sub']`
- HEAD: replaced replaced

`git merge --ff-only moved`: exit 0
- standard output:
```
Updating <id>..<id>
Fast-forward
```
- standard error:
```
warning: unable to rmdir 'out/sub': Directory not empty
```
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 2  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 2 bit  top.txt='top'`
- status `[' M in/sub', ' M out/sub']`
- HEAD: main moved

`git merge --ff-only removed`: exit 0
- standard output:
```
Updating <id>..<id>
Fast-forward
```
- standard error:
```
warning: unable to rmdir 'in/sub': Directory not empty
warning: unable to rmdir 'out/sub': Directory not empty
```
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['?? in/sub/', '?? out/sub/']`
- HEAD: main removed

## 66. The same, a file in each submodule is edited

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 1)  in/sub/f.txt='mine'  out/sub/ (repository at lib 1)  out/sub/f.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  top.txt='top'`
- status `[' M in/sub', ' M out/sub']`

`git switch same`: exit 0
- standard output:
```
M	in/sub
M	out/sub
```
- standard error:
```
warning: unable to rmdir 'out/sub': Directory not empty
Switched to branch 'same'
```
- HEAD: same same

`git switch moved`: exit 0
- standard output:
```
M	in/sub
M	out/sub
```
- standard error:
```
warning: unable to rmdir 'out/sub': Directory not empty
Switched to branch 'moved'
```
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 2  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 2 bit  top.txt='top'`
- HEAD: moved moved

`git switch removed`: exit 0
- standard error:
```
warning: unable to rmdir 'in/sub': Directory not empty
warning: unable to rmdir 'out/sub': Directory not empty
Switched to branch 'removed'
```
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['?? in/sub/', '?? out/sub/']`
- HEAD: removed removed

`git switch replaced`: exit 0 **CHANGED OR GONE: in/sub/f.txt**
- standard error:
```
warning: unable to unlink 'out/sub': Is a directory
Switched to branch 'replaced'
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub='a file'  out/sub/ (repository at lib 1)  out/sub/f.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub='a file'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub='a file' bit  top.txt='top'`
- status `[' T out/sub']`
- HEAD: replaced replaced

## 67. The same, an untracked file in each submodule

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 1)  in/sub/f.txt='lib 1'  in/sub/own.txt='mine'  out/sub/ (repository at lib 1)  out/sub/f.txt='lib 1'  out/sub/own.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  top.txt='top'`
- status `[' M in/sub', ' M out/sub']`

`git switch same`: exit 0
- standard output:
```
M	in/sub
M	out/sub
```
- standard error:
```
warning: unable to rmdir 'out/sub': Directory not empty
Switched to branch 'same'
```
- HEAD: same same

`git switch removed`: exit 0
- standard error:
```
warning: unable to rmdir 'in/sub': Directory not empty
warning: unable to rmdir 'out/sub': Directory not empty
Switched to branch 'removed'
```
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['?? in/sub/', '?? out/sub/']`
- HEAD: removed removed

`git switch replaced`: exit 0 **CHANGED OR GONE: in/sub/own.txt**
- standard error:
```
warning: unable to unlink 'out/sub': Is a directory
Switched to branch 'replaced'
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub='a file'  out/sub/ (repository at lib 1)  out/sub/f.txt='lib 1'  out/sub/own.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub='a file'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub='a file' bit  top.txt='top'`
- status `[' T out/sub']`
- HEAD: replaced replaced

## 68. The same, `out/sub` stands at `lib 2` (moved by hand)

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 1)  in/sub/f.txt='lib 1'  out/sub/ (repository at lib 2)  out/sub/f.txt='lib 2'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  top.txt='top'`
- status `[' M out/sub']`

`git switch same`: exit 0
- standard output:
```
M	out/sub
```
- standard error:
```
warning: unable to rmdir 'out/sub': Directory not empty
Switched to branch 'same'
```
- HEAD: same same

`git switch moved`: exit 0
- standard output:
```
M	in/sub
```
- standard error:
```
warning: unable to rmdir 'out/sub': Directory not empty
Switched to branch 'moved'
```
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 2  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 2 bit  top.txt='top'`
- status `[' M in/sub']`
- HEAD: moved moved

`git switch removed`: exit 0
- standard error:
```
warning: unable to rmdir 'in/sub': Directory not empty
warning: unable to rmdir 'out/sub': Directory not empty
Switched to branch 'removed'
```
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['?? in/sub/', '?? out/sub/']`
- HEAD: removed removed

## 69. Neither submodule is checked out: `in/sub` is an empty folder, `out/sub` is not there

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (empty)  out/ (empty)  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  top.txt='top'`
- status `[]`

`git switch same`: exit 0
- HEAD: same same

`git switch moved`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 2  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 2 bit  top.txt='top'`
- HEAD: moved moved

`git switch added`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (empty)  in/sub2/ (empty)  out/ (empty)  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  in/sub2=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  out/sub2=submodule at lib 1 bit  top.txt='top'`
- HEAD: added added

`git switch removed`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- HEAD: removed removed

`git switch replaced`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub='a file'  out/ (empty)  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub='a file'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub='a file' bit  top.txt='top'`
- HEAD: replaced replaced

## 70. The same, a person's folder is where a submodule comes

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (empty)  in/sub2/own.txt='mine'  out/sub2/own.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  top.txt='top'`
- status `['?? in/sub2/own.txt', '?? out/sub2/own.txt']`

`git switch added`: exit 0
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  in/sub2=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  out/sub2=submodule at lib 1 bit  top.txt='top'`
- status `[]`
- HEAD: added added

`git merge --ff-only added`: exit 0
- standard output:
```
Updating <id>..<id>
Fast-forward
```
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  in/sub2=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  out/sub2=submodule at lib 1 bit  top.txt='top'`
- status `[]`
- HEAD: main added

## 71. The same, a person's file is where a submodule comes

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (empty)  in/sub2='mine'  out/sub2='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  top.txt='top'`
- status `['?? in/sub2', '?? out/sub2']`

`git switch added`: exit 0 **CHANGED OR GONE: in/sub2**
- standard output:
```
T	out/sub2
```
- standard error:
```
warning: The following paths were already present and thus not updated despite sparse patterns:
	in/sub2

After fixing the above paths, you may want to run `git sparse-checkout reapply`.
Switched to branch 'added'
```
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (empty)  in/sub2/ (empty)  out/sub2='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  in/sub2=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  out/sub2=submodule at lib 1 bit  top.txt='top'`
- status `[' T out/sub2']`
- HEAD: added added

## 72. The patterns now hold `out` too, neither submodule is checked out

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (empty)  out/ (empty)  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  top.txt='top'`
- status `[]`

`git switch same`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (empty)  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  out/sub/ (empty)  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  out/sub=submodule at lib 1  top.txt='top'`
- HEAD: same same

`git switch moved`: exit 0
- files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (empty)  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  out/sub/ (empty)  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 2  out/c.txt='c'  out/d.txt='d'  out/deep/e.txt='e'  out/sub=submodule at lib 2  top.txt='top'`
- HEAD: moved moved

## 73. The patterns no longer hold `in`'s folders, both submodules are checked out

Before: files `in/a.txt='a'  in/deep/b.txt='b'  in/sub/ (repository at lib 1)  in/sub/f.txt='lib 1'  out/sub/ (repository at lib 1)  out/sub/f.txt='lib 1'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  in/sub=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  top.txt='top'`
- status `[]`

`git switch same`: exit 0
- standard error:
```
warning: unable to rmdir 'out/sub': Directory not empty
Switched to branch 'same'
```
- files `in/a.txt='a'  in/sub/ (repository at lib 1)  in/sub/f.txt='lib 1'  out/sub/ (repository at lib 1)  out/sub/f.txt='lib 1'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b' bit  in/sub=submodule at lib 1  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 1 bit  top.txt='top'`
- HEAD: same same

`git switch moved`: exit 0
- standard output:
```
M	in/sub
M	out/sub
```
- standard error:
```
warning: unable to rmdir 'out/sub': Directory not empty
Switched to branch 'moved'
```
- files `in/a.txt='a'  in/sub/ (repository at lib 1)  in/sub/f.txt='lib 1'  out/sub/ (repository at lib 1)  out/sub/f.txt='lib 1'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b' bit  in/sub=submodule at lib 2  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  out/sub=submodule at lib 2 bit  top.txt='top'`
- status `[' M in/sub', ' M out/sub']`
- HEAD: moved moved


# A move that is interrupted, or cannot write

The first repository again. `many` also adds `z.txt`, which is written last. Git runs a filter for one file, and that filter kills it (exit -9).

## 74. Git dies while it writes `in/new.txt` (a filter of that file kills it), then the same command again

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git switch many`: exit -9
- files `in/a.txt='a2'  top.txt='top'`
- status `[' M in/a.txt', ' D in/deep/b.txt']`
- in the Git folder: index.lock

Then `git switch many`: exit 128
- standard error:
```
fatal: Unable to create '<folder>/r/.git/index.lock': File exists.

Another git process seems to be running in this repository, or the lock file may be stale
```
- nothing changed

Then `.git/index.lock` is removed and the filter is taken away (what a person does after a crash)

Then `git switch many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	in/a.txt
Please commit your changes or stash them before you switch branches.
Aborting
```
- nothing changed

`git merge --ff-only many`: exit -9
- standard output:
```
Updating <id>..<id>
```
- files `in/a.txt='a2'  top.txt='top'`
- status `[' M in/a.txt', ' D in/deep/b.txt']`
- in the Git folder: index.lock

Then `.git/index.lock` is removed and the filter is taken away (what a person does after a crash)

Then `git merge --ff-only many`: exit 1
- standard output:
```
Updating <id>..<id>
```
- standard error:
```
error: Your local changes to the following files would be overwritten by merge:
	in/a.txt
Please commit your changes or stash them before you merge.
Aborting
```
- nothing changed

## 75. Git dies while it writes the last file (`z.txt`)

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git switch many`: exit -9
- files `in/a.txt='a2'  in/new.txt='new'  top.txt='top'`
- status `[' M in/a.txt', ' D in/deep/b.txt', '?? in/new.txt']`
- in the Git folder: index.lock

Then `.git/index.lock` is removed and the filter is taken away (what a person does after a crash)

Then `git switch many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	in/a.txt
Please commit your changes or stash them before you switch branches.
Aborting
```
- nothing changed

`git merge --ff-only many`: exit -9
- standard output:
```
Updating <id>..<id>
```
- files `in/a.txt='a2'  in/new.txt='new'  top.txt='top'`
- status `[' M in/a.txt', ' D in/deep/b.txt', '?? in/new.txt']`
- in the Git folder: index.lock

Then `.git/index.lock` is removed and the filter is taken away (what a person does after a crash)

Then `git merge --ff-only many`: exit 1
- standard output:
```
Updating <id>..<id>
```
- standard error:
```
error: Your local changes to the following files would be overwritten by merge:
	in/a.txt
Please commit your changes or stash them before you merge.
Aborting
```
- nothing changed

## 76. The same, `out/deep/e.txt` is there again and edited

Before: files `in/a.txt='a'  in/deep/b.txt='b'  out/deep/e.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[' M out/deep/e.txt']`

`git switch many`: exit -9
- standard error:
```
warning: The following paths are not up to date and were left despite sparse patterns:
	out/deep/e.txt

After fixing the above paths, you may want to run `git sparse-checkout reapply`.
```
- files `in/a.txt='a2'  in/new.txt='new'  out/deep/e.txt='mine'  top.txt='top'`
- status `[' M in/a.txt', ' D in/deep/b.txt', ' M out/deep/e.txt', '?? in/new.txt']`
- in the Git folder: index.lock

Then `.git/index.lock` is removed and the filter is taken away (what a person does after a crash)

Then `git switch many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	in/a.txt
Please commit your changes or stash them before you switch branches.
Aborting
```
- nothing changed

## 77. The same, `out/d.txt` is there again and clean, so the move removes it

Before: files `in/a.txt='a'  in/deep/b.txt='b'  out/d.txt='d'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git switch many`: exit -9
- files `in/a.txt='a2'  in/new.txt='new'  top.txt='top'`
- status `[' M in/a.txt', ' D in/deep/b.txt', '?? in/new.txt']`
- in the Git folder: index.lock

Then `.git/index.lock` is removed and the filter is taken away (what a person does after a crash)

Then `git switch many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	in/a.txt
Please commit your changes or stash them before you switch branches.
Aborting
```
- nothing changed

## 78. The same, an untracked file where the target has a new file outside

Before: files `in/a.txt='a'  in/deep/b.txt='b'  out/new.txt='mine'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `['?? out/new.txt']`

`git switch many`: exit -9
- files `in/a.txt='a2'  in/new.txt='new'  out/new.txt='mine'  top.txt='top'`
- status `[' M in/a.txt', ' D in/deep/b.txt', '?? in/new.txt', '?? out/new.txt']`
- in the Git folder: index.lock

Then `.git/index.lock` is removed and the filter is taken away (what a person does after a crash)

Then `git switch many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	in/a.txt
Please commit your changes or stash them before you switch branches.
Aborting
```
- nothing changed

## 79. The same, the patterns now hold `out` too

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git switch many`: exit -9
- files `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2'  out/deep/e.txt='e'  out/new.txt='new'  top.txt='top'`
- status `[' M in/a.txt', ' D in/deep/b.txt', ' M out/c.txt', '?? in/new.txt', '?? out/new.txt']`
- in the Git folder: index.lock

Then `.git/index.lock` is removed and the filter is taken away (what a person does after a crash)

Then `git switch many`: exit 1
- standard error:
```
error: Your local changes to the following files would be overwritten by checkout:
	in/a.txt
	out/c.txt
Please commit your changes or stash them before you switch branches.
Aborting
```
- nothing changed

## 80. Another program holds `.git/index.lock`

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git switch many`: exit 128
- standard error:
```
fatal: Unable to create '<folder>/r/.git/index.lock': File exists.

Another git process seems to be running in this repository, or the lock file may be stale
```
- nothing changed

`git merge --ff-only many`: exit 1
- standard output:
```
Updating <id>..<id>
```
- standard error:
```
error: Unable to create '<folder>/r/.git/index.lock': File exists.

Another git process seems to be running in this repository, or the lock file may be stale
```
- nothing changed

## 81. A file cannot be written (its required filter fails)

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git switch many`: exit 128
- standard error:
```
error: external filter 'false' failed 1
error: external filter 'false' failed
fatal: in/new.txt: smudge filter fail failed
```
- files `in/a.txt='a2'  top.txt='top'`
- status `[' M in/a.txt', ' D in/deep/b.txt']`

`git merge --ff-only many`: exit 128
- standard output:
```
Updating <id>..<id>
```
- standard error:
```
error: external filter 'false' failed 1
error: external filter 'false' failed
fatal: in/new.txt: smudge filter fail failed
```
- files `in/a.txt='a2'  top.txt='top'`
- status `[' M in/a.txt', ' D in/deep/b.txt']`

## 82. A folder inside cannot be written to

Before: files `in/a.txt='a'  in/deep/b.txt='b'  top.txt='top'`
- index `in/a.txt='a'  in/deep/b.txt='b'  out/c.txt='c' bit  out/d.txt='d' bit  out/deep/e.txt='e' bit  top.txt='top'`
- status `[]`

`git switch many`: exit 0
- standard output:
```
M	in/a.txt
D	in/new.txt
```
- standard error:
```
error: unable to unlink old 'in/a.txt': Permission denied
error: unable to create file in/new.txt: Permission denied
Switched to branch 'many'
```
- files `in/a.txt='a'  in/deep/ (empty)  top.txt='top'  z.txt='z'`
- index `in/a.txt='a2'  in/new.txt='new'  out/c.txt='c2' bit  out/deep/e.txt='e' bit  out/new.txt='new' bit  top.txt='top'  z.txt='z'`
- status `[' M in/a.txt', ' D in/new.txt']`
- HEAD: many many

`git merge --ff-only many`: exit 1
- standard output:
```
Updating <id>..<id>
```
- standard error:
```
error: unable to unlink old 'in/a.txt': Permission denied
error: unable to create file in/new.txt: Permission denied
```
- files `in/a.txt='a'  in/deep/ (empty)  top.txt='top'  z.txt='z'`
- status `[' D in/deep/b.txt', '?? z.txt']`

## Seen besides

- When Git removes the last file of a folder, the folder goes too (cases 9, 13, 29); a folder that holds an untracked or ignored file stays (32, 38).
- `git status` between the commands ran with `GIT_OPTIONAL_LOCKS=0`, so that it did not write the index.

## Not shown by a run, so not in this sheet

Folders that differ only in case, a sparse index (`index.sparse`), a missing object of a partial
clone, and Windows and macOS.

