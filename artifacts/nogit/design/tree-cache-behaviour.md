# What Git does with the cache of trees in the index (the `TREE` extension)

Recorded by running Git 2.56.1 (and 2.34.1 where it says so) on Linux in disposable repositories, with extensions made by hand. What the format says is from the manual page gitformat-index. Nothing here comes from Git's source.

## 1. What the format says [gitformat-index, "Cache tree"]
- A tree of nodes, one for each folder: its name, a number of index entries, the number of subfolders, and the id of the tree object that this span of entries would give.
- A node with a negative number is invalid and has no id. When a path changes, the nodes of all its parent folders are made invalid.
- The extension is optional: a program may ignore it.
- No rule says how a reader can tell that a valid node is right. Its number and id are a claim of whoever wrote the file.

## 2. An extension that is wrong
The repository has `a.txt`, `dir/b.txt`, `dir/sub/c.txt` and `other/d.txt`, all committed. Something is staged, then the extension of the commit is put back, and the checksum is made right. "Nothing" is what `git status` and `git diff-index --cached HEAD` show. `git write-tree` gave HEAD's tree every time, so a commit would hold none of these changes.

| Staged | Git shows |
| --- | --- |
| `dir/b.txt` changed | nothing |
| `dir/b.txt` removed | nothing |
| `other/d.txt` removed, `zz` added | nothing |
| `dir/new.txt` added | `dir/sub/c.txt` as added, which is wrong |
| `a.txt` executable | the change |
| `a.txt` at stage 1 only | the conflict |
| `ita` with `git add -N` | the file |

So Git believes a valid node of a folder, and still compares the entries at the top level.

## 3. An extension that is damaged, over an index in which nothing is staged
Cut in the middle, empty, other bytes, a wrong number or an id of zeros at the root, or twice in the file: Git says nothing and shows no change. With a wrong checksum of the file the status works as well; `git fsck --cache` ends with 128.

## 4. Which commands keep it right
2.56.1 and 2.34.1 behaved alike. The conflict, the submodule, `--index-info` and `reset --soft` were run with 2.56.1 only.

| After | The root is |
| --- | --- |
| `add`, `add -N`, `rm --cached`, `rm -r`, `mv`, `reset` of a staged file, `stash pop --index` | invalid |
| `update-index` with `--chmod`, `--assume-unchanged`, `--skip-worktree` | invalid |
| `commit`, `commit -a`, `read-tree HEAD`, `reset --hard`, `stash`, `switch -c` | valid, and right |
| `checkout -- <file>`, `update-index --refresh`, `sparse-checkout set` and `disable`, `update-index --split-index` and `--no-split-index` | valid as before |
| `read-tree --empty` | valid, for no entries |
| a merge that stops at a conflict, `update-index --cacheinfo` (a submodule) | invalid |
| `update-index --index-info` over an entry | invalid |
| `reset --soft` | valid as before; it is not HEAD's tree any more, and Git shows the change |

No command was found that leaves a wrong extension. It takes another program, or a damaged file.

A repository with SHA-256 names has the extension as well. With an unborn HEAD it stays valid, and Git shows all files as added.

## 5. A tree object of HEAD that is missing (2.56.1)
Nothing is staged; the object is deleted from the object folder.

| Missing | Extension valid | `dir` and the root invalid |
| --- | --- | --- |
| the tree of `dir` | `status` and `diff-index --cached HEAD` show nothing and end with 0; only `fsck` tells | both end with 128, `fatal: unable to read tree (<id>)` |
| HEAD's root tree | both end with 128, `error: bad tree object HEAD` | the same |

## 6. What a wrong extension does to commits and stashes
Git 2.56.1 and this engine (at 3bb16640, whose writers take tree ids from the extension through libgit2), each in its own copy. `dir/b.txt` was OLD in the first commit, and the extension of that commit is put back.

**A: NEW is staged, HEAD has OLD.**

| Action | Git | This engine |
| --- | --- | --- |
| commit | "nothing to commit" | the same, though its status shows the file as staged |
| stage another file, commit | a commit without NEW, no message | the same |
| stash | no stash | a stash that holds OLD, no message |
| stage another file, stash | a stash that holds OLD, no message | the same |
| merge | merges, NEW stays staged, no message | the same |
| merge with a conflict, commit | a commit without NEW | the same |
| cherry-pick | picks | refuses: local changes would be overwritten |

**B: NEW is committed, nothing is staged** (`a.txt` was changed in that commit as well).

| Action | Git | This engine |
| --- | --- | --- |
| commit | "nothing to commit" | **a commit that takes `dir/b.txt` and `a.txt` back to OLD** |
| stage another file, commit | a commit that takes `dir/b.txt` back to OLD, no message | the same |
| stash | no stash | no stash |
| stage another file, stash | a stash that holds OLD | the same |
| edit another file, stash, pop | `dir/b.txt` is OLD in the index and on disk | the pop refuses; NEW stays, the stash stays |
| merge, cherry-pick | a commit that takes `dir/b.txt` back to OLD | right |
| merge or cherry-pick with a conflict, then commit or continue | a commit that takes `dir/b.txt` back to OLD | the same |

## 7. Objects that are missing when Git commits (2.56.1)
The object is deleted from the object folder, then `git commit` runs.

| Missing | State | `git commit` |
| --- | --- | --- |
| the tree of `other` | valid in the extension; another file staged | commits, and the tree is there again |
| the tree of `other` | `other` invalid, or no extension; another file staged | the same |
| HEAD's root tree | nothing staged | "nothing to commit", and the tree is there again |
| HEAD's root tree | a file staged | ends with 128, `error: bad tree object HEAD`; no commit is made, HEAD, its reflog and the staged file stay |
| the blob of `other/d.txt` | `other` valid; another file staged | commits; the blob stays missing |
| the blob of `dir/b.txt` | `dir` invalid | ends with 1, `error: invalid object 100644 <id> for 'dir/b.txt'`, `error: Error building trees` |
| the commit of a submodule | the submodule is staged | commits |
| the empty blob of a file added with `git add -N` | another file staged | commits without that file |

A folder that holds only files added with `git add -N` is not in the tree.

## 8. This engine's own writes
After each kind of write (`native_cache_tree.rs`: stage, unstage, single lines, commit, switch, new branch, undo, squash, merge, pick, stash, end a pick, submodule pointer, resolve, take a side, worktree) every node that is marked valid was right: with SHA-1 names from Git's own index, from one of version 4 and from one without the extension, and with SHA-256 names from Git's own index (adding a worktree is refused there). The shared comparisons of the other twins look as well (`common::cache_tree`).
