# Core read and write layer: measurements and changes

Written before the project was renamed from Git Worktree Client to Simple Git Desktop; names are as they were then.

Scope: `src/GitWorktreeClient.Core` (Git layer shared by the R32 WPF client and the new UI layer). Everything below was measured with `gwc-corebench` (in-process, `tools/GitWorktreeClient.CoreBench`) and verified against the Git command line by `tests/GitWorktreeClient.Core.Tests`.

## Conditions that apply to every number

- Windows 11 Pro 10.0.26300, 12th Gen Intel Core, 20 logical processors, .NET 10.0.15, Git for Windows 2.46.2. The machine was saturated by unrelated jobs during the whole session (whole-machine CPU 84–100 %, recorded per sample in the "Load %" column). Absolute numbers are therefore pessimistic and noisy; only the **interleaved** comparisons count: within every iteration all strategies of one operation run back to back in a rotated order, so a load change hits all of them alike.
- "R32" is Core as of commit da97bb0 (the R32 baseline), compiled from Git history under another assembly name and loaded into the same process; "current" is this branch. Both read the same repositories in the same process.
- n = 20 samples per series after one warm-up call (reported as "First ms", which includes starting helpers and opening handles). p95 is nearest-rank (the sample at rank ⌈0.95 n⌉). "Best" is the minimum, the closest estimate of unloaded behaviour.
- Repositories: `ref` = C:\dev\reference-repo (1,160 tracked files, 6 commits, read-only), `medium` and `large` = `gwc-bench` fixtures (5,000 / 100,000 tracked paths, 20,000 / 1,000,000 commits). Every operation is read-only.
- "Same result" compares each series with the first one of its operation (for patches the first is Git's own `git diff` output). A "NO" on an R32 row means R32 returned something different from Git.

Rerun:

```powershell
dotnet build tools/GitWorktreeClient.CoreBench -c Release --artifacts-path artifacts/build/core
artifacts/build/core/bin/GitWorktreeClient.CoreBench/release/gwc-corebench.exe core --n 20 `
  --repo ref=C:\dev\reference-repo --repo medium=C:\dev\gwc-fixtures\medium\repo --repo large=C:\dev\gwc-fixtures\large\repo `
  --set large.largePatch=f30dac5f:big/rewrite-60k.txt --set medium.largePatch=7cbc49de:big/rewrite-60k.txt `
  --out results.json --md results.md
```

## Results: Windows, before (R32) and after, interleaved

Measured at commit 6ab979d (the later 5579815 only changes how UTC dates are printed for Git versions other than 2.46). Summary of medians (p95 in parentheses), R32 → current, same process, interleaved:

| Operation | ref (1,160 paths) | medium (5,000 paths) | large (100,000 paths) |
| --- | --- | --- | --- |
| Workspace status | 125 (386) → 102 (296) | 219 (735) → 188 (630) | **4,857 (8,221) → 489 (1,175)** |
| Reopen remembered checkout | 5.9 → 4.8 | 6.4 → 2.8 | 6.5 → 2.9 |
| First History page (200) | 8.9 → 4.5 | **181 (730) → 4.4 (14.9)** | **177 (690) → 4.8 (15.9)** |
| Commit file list, tip | 48.9 → 8.6 | 13.7 → 5.1 | **853 (1,145) → 4.2 (307)** |
| Commit file list, widest commit | – | 17.9 → 9.7 (1,000 files) | **894 → 71.7** (5,000 files) |
| Commit file list, rename | – | 95.3 → 7.8 | **1,058 → 5.8** |
| Commit file list, octopus merge | – | 13.0 → 3.8 | **795 → 4.6** |
| Syntax sources (old + new) | **360 (996) → 6.3 (230)** | **496 → 3.8** | **496 → 3.5** |
| Syntax sources, 60k-line file | – | 397 → 34.1 | 453 → 29.0 |
| Small commit patch | 19.3 → 11.8 | 18.5 → 7.1, R32 ≠ Git | **130 → 8.4, R32 ≠ Git** |
| Worktree patch | 21.1 → 15.3 | 19.2 → 9.7, R32 ≠ Git | **128 → 17.3, R32 ≠ Git** |
| 60k-line commit patch (Git route in both) | – | 206 → 222 | 327 → 241 |
| Inventory (branches, worktrees, remotes) | **214 (941) → 13.4 (24.3)**; unchanged: 2.7 | **204 → 18.2**; unchanged: 5.9 | **300 → 19.1**; unchanged: 6.5 |
| Repository stamp | 3.2 | 6.3 | 6.5 |
| Open (rev-parse, unchanged) | 91 → 89 | 88 → 87 | 82 → 93 |

"R32 ≠ Git": R32's native patch differed from `git diff` (index abbreviations); the current output is identical. A new Git process costs 55–170 ms median on this loaded machine (the "current: new process" rows), which is what every remaining gain is made of. Where "current" is slower than a forced single route (medium status: 188 against 118 for `git status`), the per-repository selector was still probing under the load swings of this run; both routes return the same result.

Full table:
Machine: Microsoft Windows 10.0.26300, 20 logical processors, load at start 100 %, at end 79.7 %, n = 20 (+1 warm-up).

| Repository | Operation | Detail | Strategy | n | Median ms | p95 ms | Best ms | First ms | Load % | Same result |
| --- | --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| ref | open | rev-parse discovery | R32 | 20 | 91.3 | 493 | 61.2 | 182 | 95 | yes |
| ref | open | rev-parse discovery | current | 20 | 88.6 | 666 | 54.7 | 116 | 95 | yes |
| ref | reopen | remembered checkout | R32 | 20 | 5.9 | 53.6 | 4.7 | 10.6 | 96 | yes |
| ref | reopen | remembered checkout | current | 20 | 4.8 | 24.1 | 2.0 | 8.6 | 95 | yes |
| ref | status | workspace status | R32 | 20 | 125 | 386 | 79.7 | 236 | 96 | yes |
| ref | status | workspace status | current | 20 | 102 | 296 | 50.0 | 131 | 96 | yes |
| ref | status | workspace status | current: native | 20 | 77.2 | 378 | 44.4 | 146 | 94 | yes |
| ref | status | workspace status | current: git status | 20 | 121 | 642 | 76.4 | 802 | 96 | yes |
| ref | history | first page (200) | R32 | 20 | 8.9 | 22.2 | 6.2 | 54.0 | 93 | yes |
| ref | history | first page (200) | current | 20 | 4.5 | 10.7 | 2.8 | 18.6 | 97 | yes |
| ref | files | tip 4c1e9a7d | R32 | 20 | 48.9 | 89.6 | 34.3 | 106 | 94 | yes |
| ref | files | tip 4c1e9a7d | current | 20 | 8.6 | 28.4 | 4.6 | 10.3 | 97 | yes |
| ref | files | tip 4c1e9a7d | current: native | 20 | 9.7 | 25.8 | 5.1 | 16.4 | 95 | yes |
| ref | files | tip 4c1e9a7d | current: helper | 20 | 23.0 | 601 | 15.7 | 256 | 95 | yes |
| ref | files | tip 4c1e9a7d | current: new process | 20 | 169 | 723 | 75.6 | 320 | 94 | yes |
| ref | patch-small | notes/small.md @ 4c1e9a7d | git diff (reference) | 20 | 87.7 | 434 | 60.5 | 168 | 93 | yes |
| ref | patch-small | notes/small.md @ 4c1e9a7d | R32 | 20 | 19.3 | 32.9 | 14.9 | 70.2 | 96 | yes |
| ref | patch-small | notes/small.md @ 4c1e9a7d | current | 20 | 11.8 | 59.2 | 9.6 | 51.5 | 93 | yes |
| ref | side | old+new source notes/small.md | R32 | 20 | 360 | 996 | 241 | 1040 | 96 | yes |
| ref | side | old+new source notes/small.md | current | 20 | 6.3 | 230 | 4.8 | 168 | 96 | yes |
| ref | side | old+new source notes/small.md | current: helper | 20 | 6.4 | 214 | 4.9 | 116 | 94 | yes |
| ref | side | old+new source notes/small.md | current: new process | 20 | 361 | 1555 | 253 | 515 | 96 | yes |
| ref | worktree-patch | docs/README.md | git diff (reference) | 20 | 90.7 | 558 | 63.6 | 177 | 95 | yes |
| ref | worktree-patch | docs/README.md | R32 | 20 | 21.1 | 44.3 | 14.6 | 32.8 | 95 | yes |
| ref | worktree-patch | docs/README.md | current | 20 | 15.3 | 31.7 | 11.8 | 21.8 | 90 | yes |
| ref | inventory | branches + worktrees + remotes | R32 | 20 | 214 | 941 | 121 | 276 | 97 | yes |
| ref | inventory | branches + worktrees + remotes | current (3 calls) | 20 | 124 | 791 | 79.8 | 874 | 97 | yes |
| ref | inventory | branches + worktrees + remotes | current: ReadInventoryAsync | 20 | 13.4 | 24.3 | 7.7 | 62.0 | 95 | yes |
| ref | inventory | branches + worktrees + remotes | current: unchanged since last read | 20 | 2.7 | 6.0 | 2.1 | 13.8 | 100 | yes |
| ref | stamp | ReadRepositoryStamp | current | 20 | 3.2 | 4.6 | 2.3 | 4.0 | 98 | yes |
| medium | open | rev-parse discovery | R32 | 20 | 87.5 | 303 | 60.9 | 275 | 97 | yes |
| medium | open | rev-parse discovery | current | 20 | 86.6 | 307 | 59.1 | 205 | 97 | yes |
| medium | reopen | remembered checkout | R32 | 20 | 6.4 | 21.4 | 4.0 | 4.7 | 92 | yes |
| medium | reopen | remembered checkout | current | 20 | 2.8 | 13.4 | 1.9 | 1.9 | 97 | yes |
| medium | status | workspace status | R32 | 20 | 219 | 735 | 173 | 234 | 93 | yes |
| medium | status | workspace status | current | 20 | 188 | 630 | 152 | 254 | 96 | yes |
| medium | status | workspace status | current: native | 20 | 176 | 391 | 149 | 421 | 94 | yes |
| medium | status | workspace status | current: git status | 20 | 118 | 514 | 80.3 | 305 | 95 | yes |
| medium | history | first page (200) | R32 | 20 | 181 | 730 | 121 | 331 | 95 | yes |
| medium | history | first page (200) | current | 20 | 4.4 | 14.9 | 2.9 | 4.1 | 91 | yes |
| medium | files | tip 796a7572 | R32 | 20 | 13.7 | 40.7 | 10.2 | 19.8 | 96 | yes |
| medium | files | tip 796a7572 | current | 20 | 5.1 | 14.7 | 3.2 | 5.4 | 100 | yes |
| medium | files | tip 796a7572 | current: native | 20 | 4.2 | 10.3 | 3.5 | 4.5 | 95 | yes |
| medium | files | tip 796a7572 | current: helper | 20 | 4.8 | 266 | 2.8 | 785 | 94 | yes |
| medium | files | tip 796a7572 | current: new process | 20 | 146 | 599 | 62.5 | 177 | 95 | yes |
| medium | files | widest (1000 files) 8a4ef11c | R32 | 20 | 17.9 | 49.3 | 13.2 | 23.9 | 98 | yes |
| medium | files | widest (1000 files) 8a4ef11c | current | 20 | 9.7 | 39.6 | 5.8 | 11.4 | 98 | yes |
| medium | files | widest (1000 files) 8a4ef11c | current: native | 20 | 6.2 | 13.5 | 4.5 | 12.0 | 95 | yes |
| medium | files | widest (1000 files) 8a4ef11c | current: helper | 20 | 10.0 | 34.2 | 8.4 | 32.8 | 96 | yes |
| medium | files | widest (1000 files) 8a4ef11c | current: new process | 20 | 137 | 634 | 88.7 | 231 | 94 | yes |
| medium | files | rename 5f1f6148 | R32 | 20 | 95.3 | 419 | 77.0 | 113 | 97 | yes |
| medium | files | rename 5f1f6148 | current | 20 | 7.8 | 593 | 3.3 | 6.0 | 99 | yes |
| medium | files | rename 5f1f6148 | current: native | 20 | 9.5 | 299 | 4.7 | 82.1 | 97 | yes |
| medium | files | rename 5f1f6148 | current: helper | 20 | 4.1 | 9.1 | 3.3 | 5.2 | 98 | yes |
| medium | files | rename 5f1f6148 | current: new process | 20 | 87.4 | 264 | 63.1 | 112 | 95 | yes |
| medium | files | merge (3 parents) 95a0cb09 | R32 | 20 | 13.0 | 20.5 | 10.5 | 12.7 | 96 | yes |
| medium | files | merge (3 parents) 95a0cb09 | current | 20 | 3.8 | 7.2 | 2.8 | 3.7 | 94 | yes |
| medium | files | merge (3 parents) 95a0cb09 | current: native | 20 | 4.5 | 6.1 | 3.0 | 4.3 | 100 | yes |
| medium | files | merge (3 parents) 95a0cb09 | current: helper | 20 | 3.7 | 6.9 | 2.8 | 4.6 | 79 | yes |
| medium | files | merge (3 parents) 95a0cb09 | current: new process | 20 | 83.8 | 306 | 65.6 | 104 | 96 | yes |
| medium | patch-small | README.md @ 796a7572 | git diff (reference) | 20 | 81.4 | 676 | 69.7 | 124 | 97 | yes |
| medium | patch-small | README.md @ 796a7572 | R32 | 20 | 18.5 | 26.3 | 13.9 | 18.9 | 92 | **NO** |
| medium | patch-small | README.md @ 796a7572 | current | 20 | 7.1 | 24.6 | 5.0 | 7.8 | 96 | yes |
| medium | side | old+new source README.md | R32 | 20 | 496 | 1391 | 240 | 1420 | 94 | yes |
| medium | side | old+new source README.md | current | 20 | 3.8 | 743 | 2.5 | 895 | 100 | yes |
| medium | side | old+new source README.md | current: helper | 20 | 3.2 | 301 | 2.4 | 231 | 95 | yes |
| medium | side | old+new source README.md | current: new process | 20 | 354 | 1649 | 260 | 668 | 96 | yes |
| medium | patch-large | big/rewrite-60k.txt @ 7cbc49de | git diff (reference) | 20 | 190 | 345 | 147 | 313 | 95 | yes |
| medium | patch-large | big/rewrite-60k.txt @ 7cbc49de | R32 | 20 | 206 | 719 | 173 | 968 | 94 | yes |
| medium | patch-large | big/rewrite-60k.txt @ 7cbc49de | current | 20 | 222 | 1006 | 173 | 373 | 94 | yes |
| medium | side | old+new source big/rewrite-60k.txt | R32 | 20 | 397 | 1471 | 272 | 2105 | 94 | yes |
| medium | side | old+new source big/rewrite-60k.txt | current | 20 | 34.1 | 52.9 | 24.9 | 39.8 | 92 | yes |
| medium | side | old+new source big/rewrite-60k.txt | current: helper | 20 | 31.8 | 47.1 | 24.8 | 29.8 | 95 | yes |
| medium | side | old+new source big/rewrite-60k.txt | current: new process | 20 | 393 | 2039 | 272 | 1226 | 93 | yes |
| medium | worktree-patch | README.md | git diff (reference) | 20 | 100 | 635 | 65.5 | 347 | 96 | yes |
| medium | worktree-patch | README.md | R32 | 20 | 19.2 | 39.9 | 16.1 | 125 | 96 | **NO** |
| medium | worktree-patch | README.md | current | 20 | 9.7 | 22.0 | 7.7 | 19.8 | 94 | yes |
| medium | inventory | branches + worktrees + remotes | R32 | 20 | 204 | 657 | 122 | 736 | 97 | yes |
| medium | inventory | branches + worktrees + remotes | current (3 calls) | 20 | 160 | 880 | 92.8 | 885 | 96 | yes |
| medium | inventory | branches + worktrees + remotes | current: ReadInventoryAsync | 20 | 18.2 | 64.0 | 14.5 | 85.6 | 95 | yes |
| medium | inventory | branches + worktrees + remotes | current: unchanged since last read | 20 | 5.9 | 15.7 | 4.2 | 50.9 | 97 | yes |
| medium | stamp | ReadRepositoryStamp | current | 20 | 6.3 | 32.5 | 4.9 | 12.6 | 89 | yes |
| large | open | rev-parse discovery | R32 | 20 | 82.0 | 713 | 53.2 | 423 | 94 | yes |
| large | open | rev-parse discovery | current | 20 | 92.7 | 530 | 58.6 | 299 | 94 | yes |
| large | reopen | remembered checkout | R32 | 20 | 6.5 | 13.7 | 3.7 | 7.0 | 92 | yes |
| large | reopen | remembered checkout | current | 20 | 2.9 | 10.3 | 1.6 | 2.7 | 97 | yes |
| large | status | workspace status | R32 | 20 | 4857 | 8221 | 3973 | 6173 | 93 | yes |
| large | status | workspace status | current | 20 | 489 | 1175 | 372 | 643 | 96 | yes |
| large | status | workspace status | current: native | 20 | 3893 | 7695 | 3114 | 4923 | 93 | yes |
| large | status | workspace status | current: git status | 20 | 509 | 1480 | 356 | 1065 | 97 | yes |
| large | history | first page (200) | R32 | 20 | 177 | 690 | 137 | 218 | 96 | yes |
| large | history | first page (200) | current | 20 | 4.8 | 15.9 | 3.2 | 7.1 | 100 | yes |
| large | files | tip a5c81895 | R32 | 20 | 853 | 1145 | 669 | 911 | 95 | yes |
| large | files | tip a5c81895 | current | 20 | 4.2 | 307 | 3.2 | 4.0 | 96 | yes |
| large | files | tip a5c81895 | current: native | 20 | 36.0 | 44.4 | 30.0 | 42.9 | 92 | yes |
| large | files | tip a5c81895 | current: helper | 20 | 4.4 | 407 | 3.0 | 287 | 98 | yes |
| large | files | tip a5c81895 | current: new process | 20 | 101 | 586 | 53.8 | 261 | 96 | yes |
| large | files | widest (5000 files) 5533b779 | R32 | 20 | 894 | 1369 | 756 | 1433 | 95 | yes |
| large | files | widest (5000 files) 5533b779 | current | 20 | 71.7 | 620 | 52.7 | 96.1 | 94 | yes |
| large | files | widest (5000 files) 5533b779 | current: native | 20 | 50.7 | 492 | 41.2 | 469 | 94 | yes |
| large | files | widest (5000 files) 5533b779 | current: helper | 20 | 64.9 | 524 | 56.8 | 472 | 92 | yes |
| large | files | widest (5000 files) 5533b779 | current: new process | 20 | 502 | 1352 | 395 | 645 | 94 | yes |
| large | files | rename 888da565 | R32 | 20 | 1058 | 1596 | 713 | 979 | 94 | yes |
| large | files | rename 888da565 | current | 20 | 5.8 | 30.7 | 3.2 | 4.6 | 95 | yes |
| large | files | rename 888da565 | current: native | 20 | 42.4 | 537 | 34.8 | 162 | 96 | yes |
| large | files | rename 888da565 | current: helper | 20 | 4.3 | 14.8 | 3.3 | 6.3 | 93 | yes |
| large | files | rename 888da565 | current: new process | 20 | 80.7 | 298 | 61.6 | 125 | 93 | yes |
| large | files | merge (3 parents) 5b8b0c53 | R32 | 20 | 795 | 1092 | 702 | 932 | 94 | yes |
| large | files | merge (3 parents) 5b8b0c53 | current | 20 | 4.6 | 16.0 | 3.0 | 4.6 | 87 | yes |
| large | files | merge (3 parents) 5b8b0c53 | current: native | 20 | 37.4 | 43.4 | 31.2 | 50.1 | 91 | yes |
| large | files | merge (3 parents) 5b8b0c53 | current: helper | 20 | 3.8 | 11.6 | 3.2 | 5.4 | 97 | yes |
| large | files | merge (3 parents) 5b8b0c53 | current: new process | 20 | 87.2 | 272 | 65.2 | 612 | 97 | yes |
| large | patch-small | README.md @ a5c81895 | git diff (reference) | 20 | 101 | 550 | 64.2 | 360 | 95 | yes |
| large | patch-small | README.md @ a5c81895 | R32 | 20 | 130 | 177 | 113 | 177 | 96 | **NO** |
| large | patch-small | README.md @ a5c81895 | current | 20 | 8.4 | 57.9 | 5.8 | 161 | 92 | yes |
| large | side | old+new source README.md | R32 | 20 | 496 | 1651 | 251 | 1178 | 93 | yes |
| large | side | old+new source README.md | current | 20 | 3.5 | 856 | 2.2 | 106 | 86 | yes |
| large | side | old+new source README.md | current: helper | 20 | 3.5 | 176 | 2.4 | 145 | 90 | yes |
| large | side | old+new source README.md | current: new process | 20 | 423 | 2136 | 254 | 1089 | 95 | yes |
| large | patch-large | big/rewrite-60k.txt @ f30dac5f | git diff (reference) | 20 | 204 | 496 | 144 | 502 | 94 | yes |
| large | patch-large | big/rewrite-60k.txt @ f30dac5f | R32 | 20 | 327 | 928 | 275 | 776 | 96 | yes |
| large | patch-large | big/rewrite-60k.txt @ f30dac5f | current | 20 | 241 | 803 | 181 | 653 | 94 | yes |
| large | side | old+new source big/rewrite-60k.txt | R32 | 20 | 453 | 1473 | 282 | 1135 | 95 | yes |
| large | side | old+new source big/rewrite-60k.txt | current | 20 | 29.0 | 35.2 | 24.5 | 55.6 | 95 | yes |
| large | side | old+new source big/rewrite-60k.txt | current: helper | 20 | 28.9 | 45.5 | 23.7 | 40.7 | 96 | yes |
| large | side | old+new source big/rewrite-60k.txt | current: new process | 20 | 416 | 1530 | 270 | 1568 | 93 | yes |
| large | worktree-patch | README.md | git diff (reference) | 20 | 152 | 630 | 88.3 | 254 | 96 | yes |
| large | worktree-patch | README.md | R32 | 20 | 128 | 209 | 110 | 158 | 94 | **NO** |
| large | worktree-patch | README.md | current | 20 | 17.3 | 41.7 | 11.7 | 29.8 | 94 | yes |
| large | inventory | branches + worktrees + remotes | R32 | 20 | 300 | 912 | 116 | 646 | 96 | yes |
| large | inventory | branches + worktrees + remotes | current (3 calls) | 20 | 161 | 895 | 83.9 | 220 | 97 | yes |
| large | inventory | branches + worktrees + remotes | current: ReadInventoryAsync | 20 | 19.1 | 98.2 | 13.3 | 95.8 | 95 | yes |
| large | inventory | branches + worktrees + remotes | current: unchanged since last read | 20 | 6.5 | 38.9 | 4.7 | 124 | 99 | yes |
| large | stamp | ReadRepositoryStamp | current | 20 | 6.5 | 43.1 | 4.8 | 11.9 | 99 | yes |

## Results: Linux (container), before and after, interleaved

Ubuntu 24.04.5 LTS in Docker (`gwc-proto-linux` image, self-contained linux-x64 build), Git 2.43.0 (distribution package), 8 logical processors in the Docker VM; load inside the VM is shown per series (host load is not visible from inside). `ref` and `medium` were mounted read-only and copied inside the container. The copies carry Windows stat data in their indexes, and with `GIT_OPTIONAL_LOCKS=0` nothing refreshes them, so every status hashes every file: about 0.8 s on `ref` for Git and libgit2 alike. That is a property of the copy, not of Linux. R32 never used its native paths off Windows (it needed Git for Windows' layout), so its Linux rows are the command line. Process creation costs only 2–5 ms here, so the absolute gains are small; the large fixture was not copied (8.9 GB of checkouts).

Machine: Ubuntu 24.04.5 LTS, 8 logical processors, load at start 31.8 %, at end 8.5 %, n = 20 (+1 warm-up).

| Repository | Operation | Detail | Strategy | n | Median ms | p95 ms | Best ms | First ms | Load % | Same result |
| --- | --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| ref | open | rev-parse discovery | R32 | 20 | 3.1 | 5.6 | 1.6 | 97.2 | 26 | yes |
| ref | open | rev-parse discovery | current | 20 | 3.2 | 5.1 | 2.0 | 3.1 | 27 | yes |
| ref | reopen | remembered checkout | R32 | 20 | 3.7 | 11.4 | 2.3 | 5.7 | 34 | yes |
| ref | reopen | remembered checkout | current | 20 | 1.1 | 2.3 | 0.5 | 3.8 | 18 | yes |
| ref | status | workspace status | R32 | 20 | 807 | 1445 | 555 | 984 | 34 | yes |
| ref | status | workspace status | current | 20 | 835 | 1221 | 595 | 1051 | 33 | yes |
| ref | status | workspace status | current: native | 20 | 858 | 1384 | 602 | 918 | 34 | yes |
| ref | status | workspace status | current: git status | 20 | 813 | 1525 | 638 | 1259 | 30 | yes |
| ref | history | first page (200) | R32 | 20 | 4.0 | 17.3 | 2.8 | 41.6 | 48 | yes |
| ref | history | first page (200) | current | 20 | 1.1 | 1.7 | 0.7 | 4.2 | 23 | yes |
| ref | files | tip 4c1e9a7d | R32 | 20 | 9.2 | 27.8 | 5.0 | 19.0 | 37 | yes |
| ref | files | tip 4c1e9a7d | current | 20 | 3.2 | 8.0 | 1.7 | 6.5 | 34 | yes |
| ref | files | tip 4c1e9a7d | current: native | 20 | 2.9 | 14.5 | 1.5 | 9.3 | 19 | yes |
| ref | files | tip 4c1e9a7d | current: helper | 20 | 7.5 | 16.2 | 3.8 | 16.1 | 41 | yes |
| ref | files | tip 4c1e9a7d | current: new process | 20 | 9.7 | 22.7 | 5.3 | 14.6 | 38 | yes |
| ref | patch-small | notes/small.md @ 4c1e9a7d | git diff (reference) | 20 | 5.3 | 12.9 | 2.6 | 31.7 | 42 | yes |
| ref | patch-small | notes/small.md @ 4c1e9a7d | R32 | 20 | 5.2 | 12.8 | 3.0 | 34.3 | 34 | yes |
| ref | patch-small | notes/small.md @ 4c1e9a7d | current | 20 | 2.6 | 10.3 | 1.1 | 107 | 33 | yes |
| ref | side | old+new source notes/small.md | R32 | 20 | 14.8 | 29.3 | 9.7 | 27.5 | 42 | yes |
| ref | side | old+new source notes/small.md | current | 20 | 2.4 | 9.2 | 1.0 | 55.1 | 38 | yes |
| ref | side | old+new source notes/small.md | current: helper | 20 | 2.5 | 13.1 | 1.0 | 9.7 | 32 | yes |
| ref | side | old+new source notes/small.md | current: new process | 20 | 15.6 | 37.1 | 7.7 | 19.4 | 39 | yes |
| ref | worktree-patch | .ci.yml | git diff (reference) | 20 | 4.9 | 16.4 | 2.9 | 12.6 | 44 | yes |
| ref | worktree-patch | .ci.yml | R32 | 20 | 6.0 | 62.7 | 3.1 | 12.8 | 33 | yes |
| ref | worktree-patch | .ci.yml | current | 20 | 2.1 | 3.2 | 1.1 | 19.0 | 28 | yes |
| ref | inventory | branches + worktrees + remotes | R32 | 20 | 5.3 | 16.8 | 2.3 | 21.0 | 56 | yes |
| ref | inventory | branches + worktrees + remotes | current (3 calls) | 20 | 4.4 | 18.5 | 2.1 | 27.8 | 54 | yes |
| ref | inventory | branches + worktrees + remotes | current: ReadInventoryAsync | 20 | 1.4 | 2.0 | 0.7 | 67.0 | 32 | yes |
| ref | inventory | branches + worktrees + remotes | current: unchanged since last read | 20 | 0.3 | 0.6 | 0.1 | 4.8 | 42 | yes |
| ref | stamp | ReadRepositoryStamp | current | 20 | 0.2 | 0.6 | 0.1 | 1.8 | 67 | yes |
| medium | open | rev-parse discovery | R32 | 20 | 5.0 | 16.2 | 1.7 | 4.1 | 36 | yes |
| medium | open | rev-parse discovery | current | 20 | 4.0 | 18.1 | 1.5 | 4.2 | 43 | yes |
| medium | reopen | remembered checkout | R32 | 20 | 4.2 | 12.3 | 1.5 | 3.6 | 37 | yes |
| medium | reopen | remembered checkout | current | 20 | 1.0 | 4.2 | 0.2 | 1.2 | 48 | yes |
| medium | status | workspace status | R32 | 20 | 91.2 | 147 | 48.9 | 133 | 35 | yes |
| medium | status | workspace status | current | 20 | 88.5 | 301 | 58.7 | 514 | 35 | yes |
| medium | status | workspace status | current: native | 20 | 422 | 666 | 264 | 947 | 34 | yes |
| medium | status | workspace status | current: git status | 20 | 94.1 | 230 | 53.0 | 140 | 37 | yes |
| medium | history | first page (200) | R32 | 20 | 13.6 | 39.2 | 7.6 | 21.6 | 44 | yes |
| medium | history | first page (200) | current | 20 | 2.5 | 11.6 | 1.2 | 4.0 | 35 | yes |
| medium | files | tip 796a7572 | R32 | 20 | 3.9 | 14.6 | 1.9 | 8.0 | 39 | yes |
| medium | files | tip 796a7572 | current | 20 | 0.8 | 4.3 | 0.4 | 1.4 | 35 | yes |
| medium | files | tip 796a7572 | current: native | 20 | 1.5 | 3.8 | 0.9 | 3.0 | 14 | yes |
| medium | files | tip 796a7572 | current: helper | 20 | 0.7 | 1.7 | 0.4 | 6.4 | 19 | yes |
| medium | files | tip 796a7572 | current: new process | 20 | 3.4 | 14.2 | 2.0 | 4.8 | 40 | yes |
| medium | files | widest (1000 files) 8a4ef11c | R32 | 20 | 42.5 | 58.2 | 19.9 | 47.2 | 36 | yes |
| medium | files | widest (1000 files) 8a4ef11c | current | 20 | 4.9 | 13.1 | 2.7 | 10.8 | 41 | yes |
| medium | files | widest (1000 files) 8a4ef11c | current: native | 20 | 3.1 | 5.4 | 1.6 | 11.1 | 25 | yes |
| medium | files | widest (1000 files) 8a4ef11c | current: helper | 20 | 4.9 | 9.3 | 3.0 | 44.5 | 40 | yes |
| medium | files | widest (1000 files) 8a4ef11c | current: new process | 20 | 35.0 | 67.6 | 19.2 | 68.8 | 34 | yes |
| medium | files | rename 5f1f6148 | R32 | 20 | 4.1 | 9.1 | 2.6 | 7.1 | 36 | yes |
| medium | files | rename 5f1f6148 | current | 20 | 1.1 | 4.8 | 0.6 | 1.4 | 17 | yes |
| medium | files | rename 5f1f6148 | current: native | 20 | 2.4 | 4.0 | 1.3 | 9.0 | 37 | yes |
| medium | files | rename 5f1f6148 | current: helper | 20 | 0.9 | 4.1 | 0.7 | 1.5 | 42 | yes |
| medium | files | rename 5f1f6148 | current: new process | 20 | 4.4 | 10.3 | 2.5 | 5.8 | 33 | yes |
| medium | files | merge (3 parents) 95a0cb09 | R32 | 20 | 4.5 | 18.7 | 2.2 | 13.7 | 30 | yes |
| medium | files | merge (3 parents) 95a0cb09 | current | 20 | 0.8 | 1.4 | 0.6 | 1.3 | 38 | yes |
| medium | files | merge (3 parents) 95a0cb09 | current: native | 20 | 1.5 | 3.0 | 1.0 | 1.9 | 48 | yes |
| medium | files | merge (3 parents) 95a0cb09 | current: helper | 20 | 0.7 | 1.7 | 0.4 | 1.0 | 33 | yes |
| medium | files | merge (3 parents) 95a0cb09 | current: new process | 20 | 4.6 | 14.1 | 2.6 | 3.6 | 41 | yes |
| medium | patch-small | README.md @ 796a7572 | git diff (reference) | 20 | 3.9 | 16.6 | 2.8 | 5.5 | 32 | yes |
| medium | patch-small | README.md @ 796a7572 | R32 | 20 | 4.2 | 9.0 | 3.3 | 8.4 | 33 | yes |
| medium | patch-small | README.md @ 796a7572 | current | 20 | 1.3 | 1.7 | 0.8 | 1.7 | 18 | yes |
| medium | side | old+new source README.md | R32 | 20 | 12.1 | 24.2 | 8.0 | 23.0 | 36 | yes |
| medium | side | old+new source README.md | current | 20 | 1.3 | 7.2 | 0.6 | 5.1 | 31 | yes |
| medium | side | old+new source README.md | current: helper | 20 | 1.3 | 3.1 | 0.6 | 4.5 | 20 | yes |
| medium | side | old+new source README.md | current: new process | 20 | 14.3 | 42.9 | 8.7 | 15.7 | 35 | yes |
| medium | patch-large | big/rewrite-60k.txt @ 7cbc49de | git diff (reference) | 20 | 122 | 296 | 80.4 | 283 | 40 | yes |
| medium | patch-large | big/rewrite-60k.txt @ 7cbc49de | R32 | 20 | 119 | 225 | 76.5 | 418 | 39 | yes |
| medium | patch-large | big/rewrite-60k.txt @ 7cbc49de | current | 20 | 133 | 283 | 86.8 | 284 | 37 | yes |
| medium | side | old+new source big/rewrite-60k.txt | R32 | 20 | 58.2 | 114 | 26.4 | 69.7 | 36 | yes |
| medium | side | old+new source big/rewrite-60k.txt | current | 20 | 35.1 | 99.3 | 23.0 | 81.6 | 36 | yes |
| medium | side | old+new source big/rewrite-60k.txt | current: helper | 20 | 34.7 | 74.1 | 19.4 | 82.1 | 37 | yes |
| medium | side | old+new source big/rewrite-60k.txt | current: new process | 20 | 54.3 | 117 | 28.5 | 84.0 | 37 | yes |
| medium | worktree-patch | README.md | git diff (reference) | 20 | 6.8 | 15.9 | 3.4 | 5.6 | 33 | yes |
| medium | worktree-patch | README.md | R32 | 20 | 5.4 | 20.1 | 3.1 | 5.6 | 32 | yes |
| medium | worktree-patch | README.md | current | 20 | 1.6 | 4.7 | 0.8 | 1.9 | 28 | yes |
| medium | inventory | branches + worktrees + remotes | R32 | 20 | 3.9 | 11.8 | 1.7 | 7.1 | 48 | yes |
| medium | inventory | branches + worktrees + remotes | current (3 calls) | 20 | 4.3 | 16.4 | 2.0 | 9.2 | 45 | yes |
| medium | inventory | branches + worktrees + remotes | current: ReadInventoryAsync | 20 | 5.5 | 19.8 | 2.3 | 12.2 | 48 | yes |
| medium | inventory | branches + worktrees + remotes | current: unchanged since last read | 20 | 0.5 | 3.0 | 0.3 | 7.8 | 32 | yes |
| medium | stamp | ReadRepositoryStamp | current | 20 | 0.4 | 0.8 | 0.2 | 0.8 | 28 | yes |

## Strategy thresholds and why

**Status (B).** The entry count comes from the 12-byte index header. Above **12,000 entries** Git's `status` is used directly, with no native pre-check at all. Below it the route is chosen per repository from observed times (`RouteSelector`): native first; a native read of 100 ms or less is kept without ever measuring Git (50 ms until the final performance pass, which found small checkouts probing a much slower `git status` on every other refresh under load, `FINAL.md` gap 6); the first native read of a repository is a warm-up and is measured again before the routes are compared; otherwise both routes are measured and the cheaper one (exponentially weighted mean, weight 0.3) is used, re-measuring the other every 16th read; a native read that declines counts as infinitely slow until the next probe. Why not a count alone: the crossover depends on directories and repository contents as much as on entries. Synthetic checkouts (`gwc-corebench synth`, 100 files per directory) and the real repositories, forced routes, n = 20, interleaved, Windows under 84–100 % load:

| Repository | Entries | Directories | Native median / best (ms) | `git status` median / best (ms) |
| --- | ---: | ---: | ---: | ---: |
| s1000 | 1,000 | 11 | 21.8 / 16.6 | 82.4 / 60.2 |
| ref | 1,160 | 121 | 98.9 / 83.0 | 94.6 / 73.4 |
| s2000 | 2,000 | 21 | 29.6 / 22.1 | 184 / 133 |
| s4000 | 4,000 | 41 | 39.4 / 33.3 | 114 / 86.3 |
| medium | 5,000 | 513 | 239 / 179 | 110 / 73.3 |
| s8000 | 8,000 | 81 | 62.0 / 50.2 | 91.1 / 66.4 |
| s16000 | 16,000 | 161 | 112 / 89.6 | 96.6 / 79.9 |
| s32000 | 32,000 | 321 | 202 / 166 | 117 / 88.7 |
| large | 100,000 | 10,108 | ≈ 7,000 (R32 baseline) | 470–620 |

Native wins below ~10,000 entries in shallow trees and loses at 16,000; `medium` (5,000 entries in 513 directories) and `ref` (untracked trees, CRLF conversion) show that the count alone is not enough, hence the per-repository measurement below the cap. Raw rows: `gwc-corebench core --ops status` over these repositories.

**Commit file lists (C).** A running `diff-tree` helper answers in about 1–10 ms on every size (it prunes unchanged subtrees; libgit2 compared whole 100,000-path trees in 1.2–1.5 s). Without a running helper, repositories at or below the status cap use libgit2 (no process start) and start nothing; larger ones start the helper, which costs one process start, the same as R32's command line, and makes every later selection cheap. `WarmUpAsync` starts helpers ahead of time.

**Syntax sources (C).** Always the `cat-file` helper (R32 started two processes per side, four per diff).

**Commit and worktree patches (D).** In-process up to **512 KiB per side** (R32: 64 KiB and 2,500 lines). libgit2's hunks were byte-identical to `git diff` up to 4 MiB in every test, but for the 1.2 MB, 60,005-line rewrite libgit2 plus the guards took about 230 ms against 130–200 ms for a new `git diff` process, and at 585 KB (long lines) they tied, so larger files go to Git.

**Inventory (F).** In-process whenever the layout is one whose answer is reproduced exactly; otherwise the three commands in parallel. **History (extra).** In-process for the first 256 commits of Git's default walk, then `git log --skip`.

**Handles and helpers (C, E).** At most 2 idle libgit2 handles per directory and 2 helpers per repository and kind, closed after 30 s idle, before every write through the library, on `CloseRepository`/`Dispose`, and (helpers) at process exit; helpers also exit by themselves when their input closes.

## New public API for the UI layer

| Member | Contract |
| --- | --- |
| `GitRepository : IDisposable` | `Dispose()` stops every helper process and closes every cached handle. |
| `CloseRepository(location)` | Stops helpers and closes handles of every checkout of that repository; later reads reopen what they need. Call when the UI closes a repository. |
| `WarmUpAsync(location, token)` | Starts the `cat-file` and `diff-tree` helpers ahead of the first History selection; optional and idempotent. |
| `ReadRepositoryStamp(location)` → `GitRepositoryStamp` | Sizes and write times of HEAD, index, loose and packed refs, configuration (all levels and literal includes), worktree metadata and FETCH_HEAD, without a process (0.2–6 ms). |
| `GitRepositoryStamp.CompareTo(previous)` → `GitRepositoryChanges` | Flags of what changed (`Head`, `Index`, `References`, `Configuration`, `Worktrees`, `FetchHead`; `Inventory` mask). Working files are not covered: status must still be read after edits. |
| `ReadInventoryAsync(location[, previous], token)` → `GitRepositoryInventory` | Branches, worktrees and remotes equal to `ListBranchesAsync`, `ListWorktreesAsync`, `ListRemotesAsync`; in-process where exact; returns `previous` when the stamp shows no inventory change. Use it instead of the three calls on refresh. |
| `GitProgress(Phase, Percent, Completed, Total, CanCancel, IsRemote, Detail)` | Git's phase names plus `Waiting`, `Connecting`, `Finishing`. When `CanCancel` is false show "Finishing…" instead of Cancel; a cancellation then is ignored and the task completes normally. |
| `FetchAsync(location, progress, token, auth?)`, `PullAsync(…)`, `PushAsync(location, branch, firstRemote, progress, token, auth?)`, `CloneAsync(remote, directory, progress, token, auth?)` | Transfers with progress; cancellable while data moves (fetch/pull until the pack is complete or reference updates are reported, push until all objects are written, clone throughout with the new directory removed). Cancellation throws `OperationCanceledException`; lock files left by a stopped Git are reported as a `GitException`. |
| `RewriteRemoteAsync(location, rewrite, progress, token, auth?)` | The prepared, leased rewrite with push progress and push phase rules; a stopped push changes neither repository and the prepared rewrite stays valid. |
| `PatchReadOptions(LineLimit, KeepCarriageReturn)` with `OpenDiff`, `ReadDiffLinesAsync`, `ReadPreviewDiffLinesAsync` overloads | `PatchReadOptions.Complete`: lines up to 1 MiB characters (default 8,192 as before) and the `\r` of CRLF lines kept; both routes split identically. |
| `ListUnpushedCommitsAsync(location, limit = 2000, token)` → `GitUnpushedCommits(Ids, Truncated)` | IDs reachable from HEAD and not from its upstream, exactly `git rev-list --max-count=limit @{upstream}..HEAD` (Git's order, merges included); `Truncated` when more exist; empty for an unborn or detached HEAD, no upstream or a missing upstream ref. One `git rev-list` process off the calling thread, reused while HEAD, references and configuration are unchanged. Median (Windows, n = 20, load 90–100 %): 238 ms on ref (ahead 1), 122 ms on medium and 124 ms on large (no upstream: Git answers at once); 3–6.5 ms when unchanged. |
| `GitRepository.HistoryPageSize`, `GitRepository.ExecutablePath` | 200 (OpenHistory's default); the selected Git executable. |
| `SwitchAsync(location, branch, progress, token)`, `MergeBranchAsync(…, progress, token)`, `CommitAsync(location, message, identity, progress, token)`, `AddWorktreeAsync(…, progress, token)` | Local writes; the token applies only while waiting for another write to the same repository; `CanCancel` is false once started. |

Existing members are unchanged in signature. `ReadWorkspaceStatusAsync`, `ListCommitFilesAsync`, `ReadPreviewDiffLinesAsync`, `ReadDiffSideAsync`, `OpenHistory` and the write methods use the new routes automatically.

## Tests

`tests/GitWorktreeClient.Core.Tests` (xUnit v3, 51 tests; each creates its own repositories under the temporary directory with a private HOME) compares every fast path with the Git command line: status (CRLF/autocrlf, Unicode and space paths, ignored and nested untracked files, staged and unstaged, upstream ahead/behind, detached HEAD, renames, filters, index v3, linked worktrees); commit file lists for every commit and parent (renames with edits, copies, deletes, type change, gitlink, mode change, binary, Unicode, two-parent merge, octopus, root; native, helper, automatic and command routes); syntax sources (BOM, UTF-16, NUL, Unicode paths, > 2 MiB, missing paths, HEAD and index moving between requests, conflicted paths); index versions 2–4 against `ls-files --stage`; patches byte for byte against `git diff` (function context with trailing spaces and multibyte characters at the 80-byte cut, CRLF, no newline at end of file, added and deleted files, 10k-character lines, a 30,000-line rewrite, 70,000 packed objects for abbreviations, medium and large fixture histories); reused handles after a commit, index change, ref update, packed refs, configuration change and repack; helper cancellation at random points (the next answer is always exactly the next object) and lifecycle; inventory (packed and loose branches, Unicode names, locked with and without reason, prunable, detached, new-branch worktrees, bare repository with worktrees, remote naming and order); stamps; History pages against `git log` (merges, octopus, equal dates, clock skew, odd messages, fixtures); progress parsing; cancelled fetch and push against a local bare remote (throttled by `gwc-throttle`): references unchanged on both sides, `fsck` clean, no lock files, the next fetch or push succeeds; cancellation during a `reference-transaction` hook ignored; cancelled clone removed; remote rewrite with a stale lease rejected and a cancelled rewrite left intact; patch read options identical on both routes; unpushed commits against `git rev-list @{upstream}..HEAD` (ahead 3, a merge bringing 2 side commits, no upstream, missing upstream ref, detached, unborn, diverged ahead 2 / behind 3, more than the cap); hook environment identical through the real binary and the wrapper.

| Platform | Core tests | Integration harness (`tests/GitWorktreeClient.IntegrationTests`) |
| --- | --- | --- |
| Windows 11, Git for Windows 2.46.2 | 51 passed, 0 skipped, 0 failed; 490 s under load | all 64 checks pass |
| Ubuntu 24.04.5 (Docker), Git 2.43.0 | 46 passed, 5 skipped (four tests over the Windows-path fixtures and the Windows-only wrapper test), 0 failed; 64 s (run at the commit that adds ListUnpushedCommitsAsync) | all 64 checks pass (Git Credential Manager reported as not installed) |

**Not tested:** macOS (no Mac available): Homebrew and Xcode tool discovery, the `/usr/bin/git` stub replacement, case-insensitive APFS with `core.ignorecase`, `/var` → `/private/var` real paths (native paths would decline if libgit2 and Git disagree), `proc_listchildpids` (cancellation there ends the process tree in one step instead of gracefully). Not tested either: network remotes (only local bare remotes), SSH agents, Git older than 2.42 (`git var GIT_ATTR_SYSTEM`; native paths then stay off), SHA-256 repositories (native paths decline), multi-pack index and alternates (native patches decline).

## Behaviour that changed

- **Correctness fixes found by the equivalence tests (R32 differed from Git):**
  - Native patch headers: the `index` line now uses Git's abbreviation (9 digits on `medium`, 12 on `large`, where R32 printed 7), and hunk-header function context follows Git (cut at 80 bytes, then trailing white space trimmed, then a cut UTF-8 sequence dropped; R32 kept a trailing space on Reference's `docs/README.md`).
  - Native History rows: UTC author dates follow the selected Git's `%aI` (Git 2.46 prints `Z`, R32 printed `+00:00` for every fixture commit; Git 2.43 prints `+00:00`); subjects follow `format_subject`. Native History waits for the background `git var`/`git version` check (one-time, about 100 ms after the first native read).
  - libgit2 (LibGit2Sharp 0.32) does not load the repository's own configuration when opened on a linked worktree. R32's native status there ignored local settings and upstreams (no upstream, ahead/behind 0). Linked worktrees now use Git for status and worktree previews; commit, object and reference reads open the common directory.
- Status above 12,000 index entries uses Git (the large fixture: ≈ 7 s → ≈ 0.5 s); below, the route is measured per repository.
- New long-lived `git cat-file --batch-command -Z` and `git diff-tree --stdin` processes (at most two each per repository) appear in process lists while History is used; they stop after 30 s idle, before writes, on close and at exit, never take locks (`GIT_OPTIONAL_LOCKS=0`) and run in the Git directory so they never hold a worktree folder open.
- Native commit and worktree previews cover files up to 512 KiB, and their lines are now shortened at the same limit as the Git route (R32 delivered them unshortened).
- Reads and local writes start `<mingw>\bin\git.exe` directly with the wrapper's environment (one process instead of two per command); fetch, pull, push, clone, ls-remote, credential-manager and the version check still use the selected executable.
- libgit2's process-wide configuration search paths (system, global, XDG) are set to the files the selected Git reads (`git var -l`), which enables the native paths off Windows. The answer is cached in `%LOCALAPPDATA%/GitWorktreeClient/git-locations-v1.json` (per executable, HOME and XDG_CONFIG_HOME). `GIT_CONFIG_NOSYSTEM`, `GIT_ATTR_NOSYSTEM`, `GIT_NO_REPLACE_OBJECTS` and `GIT_GRAFT_FILE` now also turn the native paths off, and so does `%ProgramData%\Git\config`.
- Path comparisons follow `core.ignorecase` (else Windows and macOS ignore case, Linux does not); the attribute directory set is ordinal everywhere.
- Authentication off Windows: no `.exe` requirement for the SSH client (execute permission instead), Pageant refused, the OpenSSH agent route requires `SSH_AUTH_SOCK`. Git discovery adds Homebrew (both prefixes), Linuxbrew, MacPorts and Xcode tools.
- The new transfer overloads run Git with `--progress` and keep progress lines out of error messages; the existing overloads are unchanged (the existing `FetchAsync(location, token)` still stops Git at any point, as in R32).
