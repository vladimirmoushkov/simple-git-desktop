# A file outside the sparse checkout is there again: what Git 2.56.1 does with the skip-worktree bit

Every line was recorded by running Git 2.56.1 on Linux, not as root, in disposable repositories. Nothing here comes from Git's source or from our code.

**The repository.** `top.txt`, `in/a.txt`, `out/c.txt`, `out/deep/e.txt`, `far/g.txt`, and the submodule entry `out/sub`. `core.sparseCheckout` and
`core.sparseCheckoutCone` are on, the patterns are `/*`, `!/*/`, `/in/`. So `out/c.txt`, `out/deep/e.txt`, `out/sub` and `far/g.txt` have the bit, and neither
`out` nor `far` is on the disk. Each case starts from a fresh copy and puts there what its title says.

**The columns.**
- *Loses the bit*: the entries without the bit in the bytes of the index file after `git update-index --force-write-index`. `git commit --allow-empty` left the
  same, and `git ls-files -t` showed the same before any write (both not asked in cases 19 and 20). Every other entry kept its bit.
- *Status*: `git status --porcelain -uall`, before that write, and its warnings.
- *Status when nothing is cleared*: with `core.sparseCheckout=false`, and the same with `sparse.expectFilesOutsideOfPatterns=true`. **With either setting no entry lost its bit in any case.**
- *Folder entries*: with a sparse index (`index.sparse=true`), the folders that are one entry in the index file after the write. **The sparse index changed neither
  which entries lose the bit nor the status.** With nothing there they are `far/` and `out/deep/`; the submodule keeps `out` open.

Every command here ended with exit code 0.

| | What is there | Loses the bit | Status | Status when nothing is cleared | Folder entries |
| --- | --- | --- | --- | --- | --- |
| 1 | nothing is there (for comparison) | none | none | the same | `far/`, `out/deep/` |
| 2 | the file is there, as committed | `out/c.txt` | none | the same | `far/`, `out/deep/` |
| 3 | the file is there, edited | `out/c.txt` | ` M out/c.txt` | none | `far/`, `out/deep/` |
| 4 | a link in its place, to a file that exists | `out/c.txt` | ` T out/c.txt` | none | `far/`, `out/deep/` |
| 5 | a link in its place that leads nowhere | `out/c.txt` | ` T out/c.txt` | none | `far/`, `out/deep/` |
| 6 | a link in the place of `out`, to a folder that holds `c.txt` (`c`) | `out/c.txt` | ` D out/c.txt`, `?? out` | `?? out` | `far/`, `out/deep/` |
| 7 | a link in the place of `out`, to a folder without such files | none | `?? out` | the same | `far/`, `out/deep/` |
| 8 | a link in the place of `out` that leads nowhere | none | `?? out` | the same | `far/`, `out/deep/` |
| 9 | a link in the place of `out/deep`, to a folder that holds `e.txt` | `out/deep/e.txt` | ` D out/deep/e.txt`, `?? out/deep` | `?? out/deep` | `far/` |
| 10 | an empty folder in the place of `out/c.txt` | `out/c.txt` | ` D out/c.txt` | none | `far/`, `out/deep/` |
| 11 | a folder with a file in the place of `out/c.txt` | `out/c.txt` | ` D out/c.txt`, `?? out/c.txt/own.txt` | `?? out/c.txt/own.txt` | `far/`, `out/deep/` |
| 12 | a file in the place of `out` | none | `?? out` | the same | `far/`, `out/deep/` |
| 13 | a file in the place of `out/deep` | none | `?? out/deep` | the same | `far/`, `out/deep/` |
| 14 | the folder of the submodule, empty | `out/sub` | none | the same | `far/`, `out/deep/` |
| 15 | the folder of the submodule with a file, no repository | `out/sub` | none | the same | `far/`, `out/deep/` |
| 16 | the folder of the submodule with a repository that has a commit | `out/sub` | ` M out/sub` | none | `far/`, `out/deep/` |
| 17 | `out/C.TXT` is there instead | none | `?? out/C.TXT` | the same | `far/`, `out/deep/` |
| 18 | `OUT/c.txt` is there instead | none | `?? OUT/c.txt` | the same | `far/`, `out/deep/` |
| 19 | an unmerged entry (three stages, all with the bit), no file | none | `UU out/c.txt` | the same | `far/`, `out/deep/` |
| 20 | an unmerged entry (three stages, all with the bit), the file is there | `out/c.txt (stage 1)`, `out/c.txt (stage 2)`, `out/c.txt (stage 3)` | `UU out/c.txt` | the same | `far/`, `out/deep/` |
| 21 | `out` cannot be read, only searched (mode 311); `c.txt` is in it | `out/c.txt` | none; `warning: could not open directory 'out/': Permission denied` | the same | `far/`, `out/deep/` |
| 22 | `out` cannot be searched (mode 644); `c.txt` is in it | none | none | the same | `far/`, `out/deep/` |
| 23 | `out` cannot be searched (mode 000); nothing is in it | none | none; `warning: could not open directory 'out/': Permission denied` | the same | `far/`, `out/deep/` |
| 24 | an empty folder `far` (its one entry is `far/g.txt`) | none | none | the same | `far/`, `out/deep/` |
| 25 | `far` with an untracked file | none | `?? far/own.txt` | the same | `far/`, `out/deep/` |
| 26 | `far/g.txt` is there, edited | `far/g.txt` | ` M far/g.txt` | none | `out/deep/` |
| 27 | `in/a.txt`, inside the patterns, has the bit too and is there | `in/a.txt` | none | the same | `far/`, `out/deep/` |

- Case 17 with `core.ignoreCase=true` (on a disk that tells capitals apart): the bit stays as well; status none.
- Case 18 with `core.ignoreCase=true` (on a disk that tells capitals apart): the bit stays as well; status none.

## In words

- What counts is that something is there under the exact name: a file with any content, a link (also one that leads nowhere), a folder, empty or not (cases 2 to 5, 10, 11).
- A link in the place of a folder is followed: only the entries lose the bit whose name exists behind it, and the status then shows them as deleted (6, 9). When nothing
  behind it has the name, or it leads nowhere, or a file is in the folder's place, the bits stay (7, 8, 12, 13).
- A submodule entry loses it as soon as its folder is there (14 to 16).
- When the folder cannot be searched, the bit stays and nothing is said about it (22, 23). When it can be searched and not read, the file is found (21).
- The patterns do not matter: an entry inside them loses the bit too when its file is there (the last case).
- An unmerged entry keeps the bit on its three stages when the file is not there, and loses it on all three when it is (19, 20). `git update-index --skip-worktree` refuses
  an unmerged path (exit 128, "Unable to mark file"), so the bit was written into the index file for these two cases.

**When it is saved.** A command that only reads (`status`, `ls-files`) answers as if the bit were gone. The file changes with the next write of the index; `sparse-switch-behaviour.md`,
`sparse-merge-behaviour.md` and `sparse-stash-behaviour.md` show it for each command, with the index before and after, and `sparse-index-behaviour.md` for the sparse index.

## Where the app is meant to differ (decided, not Git)

- A link is not followed: a name behind a link in the place of a folder counts as not there, so 6 and 9 keep the bit. The files are then not shown as deleted, and never staged so.
- A write is refused when it cannot be told whether a file is there (22 and 23: any error other than "not there").

## Not shown by a run, so not in this sheet

A disk that does not tell capitals apart (Windows, macOS), junctions, file systems without links, a split index.
