# R32 performance baseline

Written before the project was renamed from Git Worktree Client to Simple Git Desktop; names are as they were then.

Measured 2026-12-05 against the unmodified R32 Windows package. All raw traces, per-set `results.json`/`results.md`, sampled profiles and logs are in `artifacts/perf/baseline-r32/` (git-ignored); `summary.md` there is the generated digest these tables come from.

**Read this first: every run was disturbed.** Other jobs kept the machine at 95–100 % CPU for the whole session (run queue 25–106 at 20 logical processors). Processes outside the app's tree used a median 88–96 % of all logical processors during each set, and every one of the 149 baseline runs counts as disturbed (> 25 %). Starting any process took 0.8–1.7 s from a shell, against tens of milliseconds normally, which hits R32 directly because it starts Git child processes for many reads. Treat absolute numbers as an upper bound for this machine. Relative structure (where time goes, which paths are native vs Git CLI) is reliable. Re-run with `--max-load` on a quiet machine before comparing against a quiet-machine build.

## Verdicts

p95 is nearest-rank (sorted sample at rank ⌈0.95·n⌉); with n < 20 it is the maximum. Times in ms. Reference = `C:\dev\reference-repo` (6 commits, 1,160 tracked files, 1 modified + 3 untracked files). Large = the 1,000,000-commit, 100,000-path fixture.

| Target | Measurement (set) | n | best of n | median | p95 (load-affected) | max | Verdict (p95) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | --- |
| Usable window ≤ 2,000 from cold launch | Reference, cold-launch set | 15 | 1,339 | 1,661 | 1,932 | 1,932 | met |
| | Reference, every launch of every Reference set | 75 | 1,339 | 1,976 | 3,327 | 4,185 | **missed** |
| | Large fixture, every launch | 60 | 5,471 | 8,988 | 10,840 | 13,752 | **missed** |
| First small diff ≤ 3,000 from cold launch | Reference, cold-launch set | 15 | 1,336 | 1,667 | 1,910 | 1,910 | met |
| | Reference, every launch | 75 | 1,336 | 2,017 | 3,559 | 4,173 | **missed** |
| | Large fixture, every launch | 60 | 5,619 | 9,137 | 11,180 | 13,943 | **missed** |
| Tab switching input response ≤ 50 | First entry into History (Reference, 5 sets) | 50 | 30.5 | 45.8 | 103 | 203 | **missed** |
| | First entry into History (large, 3 sets) | 30 | 34.9 | 45.4 | 150 | 210 | **missed** |
| | Later History entries (Reference tabs set) | 50 | 17.9 | 22.4 | 34.9 | 37.5 | met |
| | Changes ← History (Reference tabs set) | 50 | 12.4 | 22.7 | 27.6 | 28.6 | met |
| | Rapid alternation every 120 ms (Reference) | 100 | 8.8 | 17.3 | 47.2 | 58.8 | met |
| Input response ≤ 50 | Changes file selection (Reference) | 20 | 9 | 18.5 | 26.3 | 27 | met |
| | History file selection (Reference) | 80 | 6 | 8.9 | 14.9 | 47.4 | met |
| | History commit selection (Reference) | 50 | 13.6 | 18.5 | 41.6 | 42.1 | met |
| | Search Enter, commit ID (Reference / large) | 10 / 10 | 28.8 / 27.3 | 41 / 29.4 | 137 / 51.6 | 137 / 51.6 | **missed** / **missed** |
| | Search Enter, message (Reference / large) | 10 / 10 | 19.7 / 15.6 | 28.2 / 18.3 | 100 / 39.8 | 100 / 39.8 | **missed** / met |
| | Refresh F5 (Reference) — first visible feedback | 50 | 90.3 | 139 | 177 | 234 | **missed** |
| | Worktree pick / repository pick (large) | 60 / 40 | 6.3 / 2 | 8.1 / 3.2 | 23.6 / 14.8 | 52 / 18.9 | met / met |
| | Stage, unstage, commit, push, fetch, branch (disposable) | 10 each | — | 6.0–15.1 | 7.7–23 | ≤ 23 | met |
| | Large diff: vertical scroll step / next change / long-line horizontal scroll | 250 / 60 / 120 | — | 18.5 / 19.5 / 10.7 | 38.9 / 33.2 / 29.7 | 76.8 / 35.9 / 35.5 | met |
| Cancel acknowledgement ≤ 50 | Cancel button during a 1M-commit search (large) | 20 | 2.9 | 3.7 | 5 | 21.1 | met |
| | Switch to Changes during that search (large) | 20 | 7.7 | 9.4 | 12.7 | 13.5 | met |
| First History row ≤ 300 | Reference, all 5 sets with a first History entry | 50 | 104 | 149 | 262 | 372 | met |
| | Large, 3 sets | 30 | 69.7 | 103 | 224 | 299 | met |
| Small History diff ≤ 500 | Diff after entering History, Reference (5 sets) | 50 | 247 | 357 | 562 | 693 | **missed** |
| | Diff after entering History, large (tip commit, 1 small file) | 30 | 1,382 | 1,659 | 2,573 | 3,026 | **missed** |
| | Commit selection → diff (Reference) | 50 | 44.2 | 85.4 | 131 | 136 | met |
| | File selection → diff (Reference tip commit, 8 files) | 80 | 28.2 | 55.6 | 614 | 812 | **missed** |
| Return to unchanged History ≤ 100 to visible content | Reference History set / tabs set | 20 / 50 | 16.1 / 17.9 | 20.5 / 22.4 | 26.2 / 34.9 | 27.3 / 37.5 | met |
| | Large | 20 | 12.7 | 15.9 | 20.5 | 29 | met |
| Return to unchanged diff ≤ 100 (Changes) | Reference History set / tabs set | 30 / 50 | 20.8 / 20.4 | 28 / 27.9 | 36.7 / 37.2 | 37.2 / 44 | met |
| | Large | 30 | 12.7 | 27 | 52.6 | 59.3 | met |
| Refresh of an unchanged checkout with a diff open ≤ 350 | Reference, F5 → done | 50 | 274 | 719 | 1,269 | 1,583 | **missed** |

Verdicts use p95 as required, but every p95 and max here is load-affected (all runs disturbed). **Best of n** (the fastest run) is the closest estimate of unloaded behaviour; on that basis the clear structural misses are: large-repository startup (5.5 s), the large History diff (1.4 s), the first History entry's response (best 30–35 ms is within target; the misses come from load-stretched render passes), refresh done (best 274 ms passes; median 719 ms is dominated by Git process starts) and refresh feedback (by design ≥ 160 ms unless the status arrives first: best 90 ms).
The per-set tables with every milestone (ack/first/marks/done) are in each `artifacts/perf/baseline-r32/<set>/results.md`.

## Reference machine and package

| | |
| --- | --- |
| CPU | Intel Core i7-12700 (12 cores, 20 logical processors) |
| RAM | 128 GB (127.7 GB visible) |
| Disk | SK hynix PC801 NVMe 1 TB (C:, repo and fixtures) |
| OS | Windows 11 Pro 26H2, build 26300.9974 |
| Session | Remote Desktop (`RDP-Tcp#0`); WPF reports render tier 0 (software rendering), its default under RDP |
| Display | 1920×1200; WPF DPI scale 1.5 (150 %) on the measurement desktop |
| Git | Git for Windows 2.46.2 |
| .NET | App: self-contained .NET 10.0.15 runtime (ReadyToRun). Tools: SDK 10.0.404 |
| Load | 88–96 % of all logical processors used by other processes during the sets (see top) |

R32 package `artifacts/qa-fix-review/win-x64-r32` was verified against `artifacts/qa-fix-review/evidence/package-r32.json` before each measurement (`baseline-r32/package-hashes.json`):

| File | SHA-256 |
| --- | --- |
| GitWorktreeClient.exe | 01A543F3F980308BF558348C55A0381C0F0216D32CF7B7063E0A006A499D9C11 |
| GitWorktreeClient.dll | 237241F4724AB03253FE008B877939FB7A59E2FE31A95E93924EA6A123D7B11A |
| GitWorktreeClient.Core.dll | 34CA31393C2DEA75B62C7BA835D2AB3433FAA42A16900DAF9FE9860B6D7146B1 |
| LibGit2Sharp.dll | 82BF98AFC78DF388ADEA7AEAF110FBDEF813EBFCD15BFBDC8747C5A09A7F1DC1 |
| git2-5853918.dll | 45D0A0959F775776A499AA45119499AAE8C512553F0C414B1AB43B6C9DF73935 |
| PresentationFramework.dll | 98FC9302E6D4C5116E6DFA27B5C88E373C13941BA3515F85C4520B86164D0883 |
| Archive `GitWorktreeClient-win-x64-qa-fix-review-r32.zip` | 2AAD0B80849280712C5A79F07E82892465CF67FC30AFCEB3150E320DF75AB427 |

## Method

Harness `tools/GitWorktreeClient.Bench` (`gwc-bench run`) with the startup hook `tools/GitWorktreeClient.WpfProbe`; full description and trace contract v1 in [tools/README.md](../../tools/README.md). For every run of every scenario the runner samples machine CPU for 2 s, writes `launch`, and starts `GitWorktreeClient.exe <checkout>` as a fresh process on a private desktop (`CreateDesktop` + `STARTUPINFO.lpDesktop`) inside a job object, with `DOTNET_STARTUP_HOOKS` set to the probe and `GIT_WORKTREE_CLIENT_SETTINGS_PATH` set to a throwaway `run-NN/settings.json`. Nothing was shown on the interactive desktop; the job kills the whole tree after each run.

- **Process-cold, OS-cache-warm.** Each run is a new process, but the OS file cache was warm (the same package, fixtures and Reference checkout were read many times during the session). The very first measured launch of each set is listed separately below; it was not a cold-boot or cold-cache launch either.
- **Rendered frame**: completion of a WPF `MediaContext` render operation (layout plus commit to WPF's render thread) that started after the input. A milestone resolves at the first such frame whose end state shows the content: AvalonEdit `TextView.VisualLinesValid` with visual lines in every visible diff pane and a presented page (or the view's binary/empty message); list rows: item container generated, visible and laid out. The private desktop is not composed by DWM, so photons are not measured; with software rendering (tier 0) the render thread's rasterization is also outside the measured interval.
- **ack** = first rendered frame after the input that shows feedback; **first** = first rendered frame with useful content; **done** = nothing the action started is still running (Git reads/writes the UI waits on, diff load, syntax highlighting) and the content is rendered (if completion changes nothing visible, the state time is used and flagged `noFrame`). **usable** = repository open, status applied, workspace rendered, and an input-priority callback queued after that frame has run.
- **Input** goes through automation peers (`SelectionItem.Select`, `Invoke`, `Value.SetValue`, `ExpandCollapse`) or routed events (F5/Enter `KeyDown`, `MenuItem.ClickEvent`); scrolling uses `ScrollToVerticalOffset`/`ScrollToHorizontalOffset`. Before each action the driver waits until the app has been quiet for 300 ms.
- **Stalls**: an input-priority dispatcher callback posted every ~4 ms from a background thread waited more than 50 ms (±5 ms).
- **Git processes**: observed from outside the app through the job object's completion port (R32 strips `GIT_TRACE*`): command line, kernel creation/exit time, exit code. R32's read path starts `mingw64\bin\git.exe` directly; writes start `cmd\git.exe`, which starts a nested `git.exe`.
- **Profiles**: 7 extra runs recorded EventPipe CPU samples (~1 ms) and were digested with `tools/GitWorktreeClient.ProfileDigest` (UI thread classified by stack; background threads by innermost app/LibGit2Sharp frame). Profiled runs are slower and are not part of the tables.
- **Scenarios** (runs): Reference cold-launch 15; Reference history, tabs, refresh, select-file, select-commit, search 10 each; large cold-launch, history, search, large-diff, worktree-switch, repo-switch (large ↔ medium) 10 each; disposable writes 10 (fixture regenerated before every run). Every scenario also records the startup milestones, which is why startup has 75 Reference and 60 large samples. Rerun everything with `pwsh tools/run-baseline-r32.ps1` (single sets: `-Only <set>`).

### Limits of the method

- **Load.** See the top. Medians moved by up to 1.3 s between Reference sets for the same startup path (cold-launch set median 1,661 ms, search set 2,945 ms) purely with background load.
- **Probe cost inside intervals.** Hook callbacks, the heartbeat and quiet polling use 0.9–1.8 % of wall time on the UI thread. Two places matter: (1) during startup, condition checks in the hooks were 7–8 % of the UI thread's samples between process start and the first window in profiled runs (about 70 ms of ~2 s); (2) the first History entry's input injection (automation peer creation plus R32's synchronous `OnTabSelected`) took 11.8 ms median (p95 15.3), of which the profile attributes about half to the probe. Later tab switches inject in ~3 ms. No other action's injection exceeds 16 ms median.
- **Refresh "status" mark** resolved in 23 of 50 refreshes; in the others the status finished without a new frame (no visible change), so only `done` is reported.
- **Not observed**: DWM presentation, GPU work, and the render thread. Git processes are observed only on Windows (job object).
- **Software rendering.** The measurement desktop and the user's RDP session both run WPF in software (tier 0). A local console session with a GPU would render differently.
- **Private desktop and frame delay.** DirectComposition-presented apps see about 200 ms of extra frame delay on a non-composed desktop (reported by the Avalonia prototype work). WPF's UI thread does not: inside every acknowledgement interval the UI thread was busy for essentially the whole interval (time not spent in dispatcher operations, median 0.0–0.1 ms and p95 ≤ 0.6 ms for tab switches n=200, scroll steps n=370, file selections n=100, worktree picks n=60). WPF ran its render pass immediately after the input and never waited for a present. What happens after WPF's commit (software rasterization on the render thread, DWM) is not observed on either desktop.
- **Other measured series on the same machine.** Another agent's interleaved prototype runs (also through this runner, on its own private desktops) overlapped roughly 11:00–11:21 and 12:08–13:00; their CPU use is inside the recorded other-process load. That agent stopped a `gwc-bench` process by name at about 11:21, which most likely ended the first Reference refresh series (runner exit code −1, no error text); that series was discarded and rerun at 12:12–12:17. The writes set, the refresh rerun and the profiled runs fall inside the 12:08–13:00 overlap.

## Results by scenario

All Reference scenarios are read-only. `C:\dev\reference-repo\.git` was snapshotted (names, sizes, write times of all 1,456 files) before the first Reference run and after the last profiled run: no differences (`baseline-r32/ref-git-snapshot-*.txt`). Its working tree status was the same before and after.

### Cold launch

| Milestone (from launch) | Reference n=15 median / p95 / max | Reference first run | Large n=10 median / p95 / max | Large first run |
| --- | --- | ---: | --- | ---: |
| Process created (kernel) | 16.6 / 249 / 249 | 24.5 | — | 1,087 |
| Probe loaded (managed code starts) | 212 / 454 / 454 | 212 | — | 1,501 |
| Window (first frame) | 1,462 / 1,843 / 1,843 | 1,284 | 2,798 / 4,196 / 4,196 | 4,196 |
| Usable | 1,661 / 1,932 / 1,932 | 1,661 | 9,760 / 10,936 / 10,936 | 10,582 |
| First small diff | 1,667 / 1,910 / 1,910 | 1,816 | 9,970 / 11,189 / 11,189 | 10,803 |
| First diff done (highlighting) | 2,428 / 2,865 / 2,865 | 2,690 | 11,683 / 12,685 / 12,685 | 12,120 |

The first Reference run of the set had 89.6 % other load; the first large run had 96.3 % (and a 1.1 s process creation). On Reference the first diff appears about 5 ms after usable (often in the same frame).

### History (Reference, n=10 launches, 3 cycles each)

| Milestone | n | median | p95 | max |
| --- | ---: | ---: | ---: | ---: |
| Enter History → ack | 10 | 48 | 67.6 | 67.6 |
| → first commit row | 10 | 144 | 203 | 203 |
| → first changed file row (746 files) | 10 | 286 | 374 | 374 |
| → first diff lines | 10 | 324 | 427 | 427 |
| → done (incl. highlighting) | 10 | 619 | 1,073 | 1,073 |
| Back to Changes → diff visible | 30 | 28 | 36.7 | 37.2 |
| Re-enter unchanged History → rows + file + diff visible | 20 | 20.5 | 26.2 | 27.3 |

Large fixture (n=10): first row 98 (p95 139), first file 1,545 (p95 2,398), first diff 1,701 (p95 2,573), re-enter 15.9 (p95 20.5), back to Changes 27 (p95 52.6).

### Tab switching (Reference, 10 launches)

First History entry: ack 55.6 / 88 (median / p95), first row 159 / 186, diff 352 / 438. Later entries: ack = visible content 22.4 / 34.9 (n=50). To Changes: ack 22.7 / 27.6, diff visible 27.9 / 37.2 (n=50). Rapid alternation: ack 17.3 / 47.2, max 58.8 (n=100).

### Refresh (Reference, F5 with the Changes diff open; n=50 in 10 launches)

| Milestone | n | median | p95 | max |
| --- | ---: | ---: | ---: | ---: |
| First visible feedback | 50 | 139 | 177 | 234 |
| Status and diff confirmed (`_refreshRead` cleared, rendered) | 23 | 231 | 346 | 350 |
| Done (incl. branch/worktree/remote inventory and highlighting) | 50 | 719 | 1,269 | 1,583 |

The diff viewport, selection and diff stayed in all 50 refreshes (`viewportKept`, `selectionKept`, `diffKept` = true; the surface was never cleared). The page object was replaced each time (re-read and re-presented with the viewport preserved). The Reference diff fits in the pane, so the viewport offset was 0 throughout; viewport retention with a scrolled diff was exercised only in the medium-fixture trial runs.

### File and commit selection (Reference)

| Milestone | n | median | p95 | max |
| --- | ---: | ---: | ---: | ---: |
| Changes file → ack | 20 | 18.5 | 26.3 | 27 |
| Changes file → first diff lines (untracked/modified, ≤ 16 rows) | 20 | 322 | 726 | 772 |
| History file → ack | 80 | 8.9 | 14.9 | 47.4 |
| History file → first diff lines | 80 | 55.6 | 614 | 812 |
| History file → done | 80 | 1,225 | 3,029 | 3,826 |
| History commit → ack | 50 | 18.5 | 41.6 | 42.1 |
| History commit → first file row | 50 | 56.2 | 95.6 | 118 |
| History commit → first diff lines | 50 | 85.4 | 131 | 136 |
| History commit → done | 50 | 624 | 1,100 | 1,133 |

History file selection is bimodal by file: six files ≤ 64 KiB show their diff in 28–177 ms; `docs/index.html` (518 KB) and `page.html` (147 KB) take 150–812 ms (see "missed targets").

### Search

| Milestone | Reference n=10 median / p95 | Large n=10 median / p95 |
| --- | --- | --- |
| Commit ID prefix → ack | 41 / 137 | 29.4 / 51.6 |
| Commit ID prefix → first result row | 964 / 1,483 | 807 / 1,220 |
| Message → ack | 28.2 / 100 | 18.3 / 39.8 |
| Message → first result row | 403 / 967 | 633 / 1,445 |
| Message → page complete | 412 / 980 | 14,238 / 20,418 (200 matches of "checkpoint" over 1M commits) |
| Cancel during a full-history search → ack | — | 3.7 / 5 (n=20) |
| Cancel → running `git log` exited | — | 71.7 / 143 (n=18) |
| Switch to Changes during the search → ack / diff visible | — | 9.4 / 12.7; 23.6 / 52 (n=20) |
| Switch away → `git log` exited | — | 93.9 / 204 (n=20) |

### Large diff (large fixture, n=10 launches)

| Milestone | n | median | p95 | max |
| --- | ---: | ---: | ---: | ---: |
| Select the 60,005-line-patch commit → ack | 10 | 28.4 | 32.7 | 32.7 |
| → first file row | 10 | 1,310 | 1,662 | 1,662 |
| → first diff lines (page 1 of 400 rows) | 10 | 1,927 | 2,372 | 2,372 |
| → done | 10 | 1,937 | 2,392 | 2,392 |
| Scroll step through the page → frame | 250 | 18.5 | 38.9 | 76.8 |
| Next change (reads the next 400-row page) → ack / page shown / done | 60 | 19.5 / 72.9 / 87.4 | 33.2 / 127 / 143 | 35.9 / 138 / 150 |
| Long-line file (40 lines of 10–20k chars) → first diff lines | 10 | 2,069 | 3,206 | 3,206 |
| Horizontal scroll step → frame | 120 | 10.7 | 29.7 | 35.5 |
| 5,000-file commit → first file row / first diff | 10 | 1,481 / 1,647 | 1,766 / 1,908 | 1,766 / 1,908 |

Worst UI stalls in this set: 674 ms while presenting the long-line diff, 223 ms during page scrolling.

### Worktree and repository switching (large fixture)

| Milestone | n | median | p95 | max |
| --- | ---: | ---: | ---: | ---: |
| Worktree pick → ack | 60 | 8.1 | 23.6 | 52 |
| → status shown (first change row) | 60 | 5,700 | 10,052 | 10,418 |
| → diff shown | 60 | 5,869 | 10,230 | 10,684 |
| → done | 60 | 6,494 | 10,611 | 11,335 |
| Repository pick (large ↔ medium) → ack | 40 | 3.2 | 14.8 | 18.9 |
| → status shown | 40 | 2,710 | 6,025 | 6,408 |
| → done | 40 | 3,410 | 6,737 | 7,038 |

Each switch opens a 100,000-path checkout (five linked worktrees, then back to `repo`); the repository switch alternates a 5,000-path and a 100,000-path checkout.

### Writes (disposable fixture, regenerated per run, n=10)

| Action | ack median / p95 | done median / p95 | outcome |
| --- | --- | --- | --- |
| Stage one file (menu) | 15.1 / 23 | 877 / 1,026 | 10/10 ok |
| Unstage it | 9.5 / 10.8 | 866 / 1,123 | 10/10 ok |
| Commit (2 staged files) | 8.4 / 9.3 | 872 / 1,825 | 10/10 ok |
| Push (1 commit ahead, local bare remote) | 9.9 / 11.2 | 1,134 / 2,692 | 10/10 ok |
| Fetch | 6.0 / 7.7 | 994 / 1,617 | 10/10 ok |
| Switch branch (`bench/other`) | 10.7 / 12.6 | 530 / 1,266 | 10/10 ok |

### UI stalls (> 50 ms) and memory

| Set | worst stall at startup | worst stall after startup (phase) | per-run worst, median |
| --- | ---: | --- | ---: |
| Reference cold-launch | 1,556 | none | 1,248 |
| Reference history / tabs | 1,535 / 1,516 | 386 (entering History) / 404 (first History entry) | 1,348 / 1,434 |
| Reference refresh | 2,401 | 138 (refresh) | 1,649 |
| Reference select-file / select-commit / search | 1,881 / 2,990 / 2,367 | 490 / 452 / 568 (entering History) | 1,574 / 1,618 / 1,922 |
| Large cold-launch / history / search | 2,488 / 3,054 / 2,489 | none / 309 / 340 (message search) | 1,798 / 1,852 / 1,707 |
| Large diff | 2,148 | 674 (long-line diff) | 1,373 |
| Large worktrees / repo switch | 1,831 / 2,608 | 104 / 75 | 1,582 / 1,228 |
| Disposable writes | 1,838 | 121 (fetch) | 1,366 |

In every set the worst stall is the startup block between the `Application` object's creation and the dispatcher loop (window construction). After startup, the recurring stall is the first History entry (230–570 ms).

| Memory (MB, median) | working set | private | managed |
| --- | ---: | ---: | ---: |
| Reference at usable | 129 | 42.9 | 12.0 |
| Reference after cold launch settles | 166 | 74.4 | 39.7 |
| Reference at end of history / select-file scenarios | 190 / 264 | 96.3 / 159 | 46.6 / 49.4 |
| Large at usable | 179–186 | 93–101 | 36.3 |
| Large at end of large-diff / worktree scenarios | 245 / 251 (max 281) | 139 / 144 (max 173) | 76.5 / 44.8 (max 103) |

## Where the time went for missed targets

Evidence: per-interval UI-thread time by dispatcher-operation category and the app's Git child processes from every baseline run (`profile` in each `results.json`), plus EventPipe samples from profiled runs (`baseline-r32/profiles/digests/*.md`).

**Usable window / first diff (Reference misses only under load; large misses by 4–5×).**
- Reference: almost all time is before the window. In profiled runs the UI thread's samples between process start and the first frame were: XAML/BAML load 45 %, window creation and show 15 %, `Application` construction 8 %, first layout 8 %, probe 7–8 %, `OnStartup` 6 %, runtime start before `Main` 5 %. Window → usable was 150 ms (diff page presentation and layout). The 0.7–3.1 s UI stall at startup in every run is this same block. Background threads meanwhile ran `GitProcess.Start` (Git discovery and child processes), `SettingsStore.Read` and the native status. The cold-launch set met both targets at 76–93 % other load; with every Reference launch pooled, p95 is 3.3–3.6 s, so the margin disappears under the load seen here.
- Large: window at 2.8 s median, then 7 s with the UI thread 90 % idle. Background samples: `TryReadWorkspaceStatus → git_status_list_new` (libgit2 status over 100,000 paths) dominates, followed by `SupportsWorkspaceAttributes` and `HasSimpleAttributes`. No Git child process is on this path.

**Tab switching input response — first History entry (p95 103 Reference, 150 large).** The first frame after selecting History is a long render pass: `MediaContext.RenderMessageHandler` medians 25–31 ms in the baseline sets, 55 % of the profiled ack interval in `ContextLayoutManager.UpdateLayout` (first layout of the History tab: commit list, file list, second diff view), 21 % in R32's synchronous `OnTabSelected`, and the probe's injection (see limits). No Git process overlaps the interval. Later entries reuse the laid-out tab and ack in 22 ms.

**Search Enter input response (Reference p95 137/100, large p95 52).** Median ack is 18–41 ms; the misses are single outliers per set. The ack interval contains one render pass (median 12.6–20.5 ms) and R32's synchronous `ApplyHistorySearchAsync` start (10–16 ms injection, which includes resetting the commit list); the outliers coincide with stalls during the same action (up to 568 ms) under load. No Git process is awaited before the ack.

**Refresh F5 feedback (p95 177).** R32 shows nothing for the first 160 ms by design: `UpdateProgress` starts a 160 ms `_progressDelay` timer and the status read is silent until then. UI busy time in the interval is about 6 ms (one render pass); the measured ack is the progress indicator appearing, or the refreshed status if it arrives first.

**Refresh done (p95 1,269 vs 350).** The UI thread is idle 92 % of the interval. Each refresh starts five to six Git child processes (`for-each-ref`, `worktree list` and `remote` for the inventory, `config` in 38 of 50, and two `cat-file` for syntax sources) whose wall time overlapping the interval is 432 ms median; background samples are dominated by `GitProcess.Start` (1,283 samples vs 366 in `git_status_list_new`). The status-and-diff part alone finished in 231 ms median (p95 346, n=23); the rest is the inventory read that R32 runs after every refresh and the syntax-source reads. With process creation at 0.2–1 s on this loaded machine, the Git starts decide the result.

**Small History diff — file selection (p95 614) and diff after entering History on Reference (pooled p95 562).** File selection is fast for files R32 reads natively (28–177 ms) and slow for the two files above R32's 64 KiB native limit (`IsPlainCommitText` requires ≤ 64 KiB): for those, R32 starts `git diff` and two `cat-file` processes (20 `diff` processes over the 80 selections), so the diff waits for process creation. On entering History the profile shows 68 % of UI samples in render passes (first layout of the History panes) and background time in `GitProcess.Start` (the `git log` continuation) and `TryListPlainCommitFiles → git_diff_tree_to_tree`.

**Small History diff — large fixture (p95 2,573 for a one-file tip commit).** The first commit row arrives in ~100 ms (native recent-history read), but the file list takes 1.3–1.5 s. In the profile the UI thread is idle 72 % of the interval; background samples are `TryListPlainCommitFiles → git_diff_tree_to_tree` (927 of ~1,200 app samples over two intervals) and the handle release after it, while a `git log` process for the rest of the page runs in parallel (1.5–1.6 s wall). The same 1.2–1.5 s appears for every commit selected on this fixture (60k-line rewrite, long lines, 5,000-file commit), so the cost is the native tree comparison on a 100,000-path tree, not the size of the change.

## Fixtures

Generated by `gwc-bench fixture` (generator `gwc-bench-fixture/1`) under `C:\dev\gwc-fixtures\`. Regenerating the stream without Git (`--hash-only`) reproduced both stream hashes.

| Fixture | Contents | Stream SHA-256 | Generation time | Size |
| --- | --- | --- | ---: | --- |
| `medium` | 20,000 commits, 5,000 paths, 1,000-file commit, all special cases, 5 worktrees | 7857ea4b…dbee99e (10.8 MB) | 84 s | 32.4 MB, 30,072 files incl. 6 checkouts; `.git` 18.8 MB |
| `large` | 1,000,000 commits, 100,000 paths, 5,000-file commit, 60,005-line patch, 5 worktrees (wt-5 locked) | 5b715d59…b74c92d (334.7 MB) | 825 s (fast-import 568 s, six checkouts 206 s) | `.git` 834 MB; each checkout 8.9 MB in 100,000 files (6 checkouts, ~600,000 files; allocated space on disk is larger because of 4 KiB clusters) |
| `disposable` | bare remote, main checkout, 2 linked worktrees (1 locked), staged/unstaged/untracked changes, 1 commit ahead | — | 7–15 s per run | 107 KB |

Large fixture tips (`manifest.json` has every ref): `main` = `wt/1` = a5c818951c9ff548b00aaa63c674d13f732d606a; 60k-line rewrite f30dac5fd42e35fc9ca386bcfaaf59eeb04e946b; 5,000-file commit 5533b779ef29f1e13f59d0e93865b9c8f60779e2; octopus 5b8b0c5311c14a7bf8828b9f14b7b6f16e7368c4 (3 parents). Medium: `main` = 796a757264253f099cc87c0b51d9f9463f171d4e.

## Not measured, or measured with caveats

- **Quiet-machine numbers.** Not available: the machine stayed saturated by other jobs all session.
- **True cold start** (cold OS cache, first launch after boot): not measured.
- **Refresh viewport retention with a scrolled diff on Reference**: the Reference diff does not scroll; retention was confirmed on the medium fixture only in trial runs.
- **Changes file selection on the large fixture**: each fixture checkout has one changed file, so file selection was measured on Reference only.
- **Fetch/push against a network remote**: only a local bare remote.
- **Presentation on screen and render-thread time** (see method).
