# Final performance pass

Written before the project was renamed from Git Worktree Client to Simple Git Desktop; names are as they were then.

Measured 2026-12-06 on branch `perf/final`, packaged configuration (self-contained, ReadyToRun composite), against
the unmodified R32 package, in interleaved A-B-B-A pairs on the private-desktop runner.

**Verdict.** At R32's own measuring point (the UI-thread commit of the frame) every target is met at p95 on this
machine under 13–94 % background load, and the new app is faster than R32 in the median of every paired target
row except Cancel acknowledgement (8.8 ms against R32's 3.9 ms; both far under 50 ms). Timed at the presented
frame (later in the pipeline; R32 cannot be observed there) every target except one is met too: the History tab's
first entry missed once at p95 (67 ms, 93 % load) in one series. The ten gaps:

| # | Gap | Profile finding | Change | Before → after (median / p95, n) |
| --- | --- | --- | --- | --- |
| 1 | Startup slower than R32 | With the packaged composite build the app is no longer slower; what is left is Avalonia platform setup, window construction and the first frame | none needed beyond measuring what ships; startup Git work moved earlier (gap 7) | usable (Reference, presented): R32 1,092 / new 965 (−142, 16/20 faster, n = 20) → R32 800 / new 651 (−101, 16/20) |
| 2 | Cancel ack 52 / 70 ms | Ack already set synchronously; its frame waited for the render thread because the spinner's style animation committed a frame every frame | spinner turns on the render thread (composition animation) | @commit 16.4 / 31.8 → 8.8 / 15.5; presented 47.9 / 63.0 → 20.9 / 38.2 (n = 40) |
| 3 | Large-diff scroll step 24.6 ms | Timing point only: the step commits in about 1 ms; the UI thread is idle while scrolling | readout coalesced to one update per frame; binary search for the change position | @commit 1.3 / 2.0 → 1.2 / 2.1 (R32 16.7 / 31.9); presented 19.4 / 34.9 → 19.3 / 35.1 (n = 250) |
| 4 | Search by commit ID 1,138 ms | Two process starts (`rev-parse`, then `git log -1`) before the first row | ID resolved in-process (libgit2 revparse, same guards as the in-process History) | first @commit 137 / 550 → 21.4 / 47.2 (R32 174 / 484, n = 20) |
| 5 | Unpushed marks first-parent only | — | Core's `ListUnpushedCommitsAsync` after the rows; test with a merge bringing side commits | marks now equal `git rev-list @{upstream}..HEAD` |
| 6 | Refresh 376 ms median | The refresh scenario itself hung (60 s timeout) after the History merge; the first status read of a checkout poisoned the route choice; 50 ms "fast enough" made every second F5 probe a 230–520 ms `git status` | `Presented` raised again on revalidation; first native read is a warm-up; native kept up to 100 ms | done 63.2 / 395 (base-fix) → 36.6 / 125 (n = 100) |
| 7 | Large fixture startup | Status (Git, 100,000 paths) started only after the window was built | first open and status read start in `Main` (`StartupRead`) | usable base 1,458 / 2,069 → 867 / 1,073 (−572, 10/10, n = 10) |
| 8 | 1,521 ms untraced stall | It was the startup block (window construction, show and first frame under 94 % load), labelled "after startup" because the app's stalls had no phase | stalls now carry the phase | startup block now 254–527 ms worst per series; worst stall after startup 145 ms (first History entry) |
| 9 | Memory | 270–290 MB working set at usable, of which ~40 MB is the GC heap | none (report) | see "Memory" |
| 10 | 30 px band above the file list | Real: the virtualizing panel anchored a replaced list at the previous list's scrolled viewport | list reset to the top and laid out before rows are replaced | band gone (screenshot below) |

## Reference machine and builds

| | |
| --- | --- |
| CPU | Intel Core i7-12700 (12 cores, 20 logical processors) |
| RAM | 128 GB (127.7 GB visible) |
| Disk | SK hynix PC801 NVMe 1 TB (C:, apps, fixtures and `reference-repo`) |
| OS | Windows 11 Pro, build 26300.9974 |
| Session | Remote Desktop (`RDP-Tcp#0`); every window on a private desktop created by the runner, never on the interactive desktop |
| Presentation | `GWC_COMPOSITION=redirection` (ANGLE, GDI-redirected presentation) as in all earlier series; the private desktop is never composed and ticks about every 30 ms |
| Git | Git for Windows 2.46.2 |
| .NET | SDK 10.0.404; apps self-contained .NET 10.0.15 |
| Load | Other jobs kept 12–94 % of all logical processors busy (per-run values in every `compare-paired.md`); every run counts as disturbed (> 25 %) except a few in the cold-launch series |

| Build | Source | Notes |
| --- | --- | --- |
| R32 | `artifacts\qa-fix-review\win-x64-r32` of the main checkout (hashes of `.exe`/`.dll` match `BASELINE-R32.md`) | WPF, probe `tools/GitWorktreeClient.WpfProbe` |
| before | starting commit `b63e7b7` | packaging configuration: self-contained, `PublishReadyToRun` + `PublishReadyToRunComposite`, not trimmed (`packaging/build.ps1`) |
| base | `b63e7b7` + the trace extension (`44b4229`) | same; "before" with commit times |
| base-fix | `base` + the one-line `Presented` fix (gap 6) | the refresh scenario cannot run without it |
| v2 | `7ac725a` | large-diff series |
| v3 | `b4872ba` (v2 + `Presented` fix + memory trace field) | search, startup, History, tabs, file selection, refresh |
| v4 | `7d1ac01` (v3 + status threshold 100 ms) | refresh; differs from v3 only in the status route choice |

## Method

`gwc-bench run --target <R32> --hook <WpfProbe> --target-b <new> --hook-b none --abba --env GWC_COMPOSITION=redirection`
(base vs v2 uses two new-app builds). A-B-B-A rounds, a fresh process per run, settings in a throwaway file seeded with
the repository. Columns: n samples, median, p95 (nearest rank: the sorted sample at ⌈0.95 n⌉), best of n, the median
over rounds of (B − A) of the per-run medians, and rounds in which B was faster. Times in ms. Every p95 is
load-affected; best of n is the closest estimate of unloaded behaviour. A p95 marked † was obviously inflated by load
(the run's other-process load was ≥ 85 % and the same run is the outlier on both sides).

**Commit and presented times.** R32's probe stops at WPF's UI-thread commit; the new app was timed at the presented
frame. Milestones now also carry the UI-thread commit (`@commit`; `tools/README.md`, "Commit and presented times").
Targets are judged on `@commit`, R32's point; presented values are listed too. On this desktop presentation adds up to
one 30 ms tick plus drawing (WARP/ANGLE under RDP).

**Pairing caveats.** R32's large-diff driver reports the first file row as `first` and the first diff lines as mark
`diff`; the new app reports `file` and `first`. Rows below pair them by meaning. R32's large-fixture numbers in this
session (usable 0.76–1.35 s, large diff 0.3 s) are far below `BASELINE-R32.md` (9.8 s, 1.9 s): the fixture or its index
stat data evidently changed since the baseline (both apps read it the same way in each pair); only paired numbers are
compared here.

Raw data: `artifacts/perf-final/` in this worktree (git-ignored): `runs/<build>/<series>/{A,B}/run-NN/trace.jsonl`,
`results.json`, `compare.md`, `compare-paired.md`; EventPipe profiles and digests in `profiles/`; helper scripts
`pair.sh`, `pairx.sh`, `profile.sh`, `pairstat.py`, `mem.py`.

## Targets

Reference = `C:\dev\reference-repo`, large = `C:\dev\gwc-fixtures\large\repo`. Verdict on the new app's p95 at commit (R32's point).

| Target | Measurement (series, build) | R32 n · median · p95 · best | New @commit n · median · p95 · best | New presented median · p95 | B−A (rounds faster) | Verdict |
| --- | --- | --- | --- | --- | --- | --- |
| Input response ≤ 50 | Changes file click → selection (Reference select-file, v3) | 40 · 11.9 · 22.4 · 5.5 | 80 · 5.0 · 11.6 · 2.1 | 17.2 · 34.2 | −7.9 (20/20) | met |
| | History file click (Reference select-file, v3) | 160 · 6.9 · 10.7 · 3.6 | 200 · 4.2 · 10.0 · 1.7 | 23.2 · 39.6 | −2.9 (20/20) | met |
| | Search Enter, commit ID (large search, v3) | 20 · 22.5 · 32.8 · 12.5 | 20 · 11.5 · 14.2 · 5.2 | 21.5 · 49.3 | −13.5 (20/20) | met |
| | Search Enter, message (large search, v3) | 20 · 18.1 · 23.0 · 9.5 | 20 · 7.3 · 36.3 · 4.7 | 18.9 · 65.4† | −10.1 (18/20) | met (presented p95 missed under 88 % load) |
| | Refresh F5 → feedback (Reference refresh, v4) | 100 · 96.2 · 177 · 57.5 | 100 · 1.6 · 5.6 · 0.8 | 1.8 · 5.8 | −91.7 (20/20) | met |
| | Large-diff scroll step (large, v2) | 250 · 16.7 · 31.9 · 9.7 | 250 · 1.3 · 2.1 · 0.8 | 20.2 · 36.4 | −15.5 (10/10) | met |
| | Long-line sideways step (large, v2) | 120 · 8.0 · 20.1 · 5.1 | 120 · 1.1 · 5.1 · 0.2 | 22.8 · 40.9 | −7.0 (10/10) | met |
| Tab switching ≤ 50 | First History entry (Reference tabs, v3) | 20 · 30.4 · 40.1 · 23.5 | 20 · 11.1 · 17.0 · 7.8 | 14.7 · 21.5 | −19.6 (20/20) | met |
| | First History entry (Reference history, v3) | 20 · 42.6 · 59.3 · 20.4 | 20 · 9.8 · 13.7 · 6.2 | 13.1 · 67.4† | −31.5 (20/20) | met (presented p95 missed once, 93 % load) |
| | Later History entries (Reference tabs, v3) | 100 · 17.9 · 22.7 · 10.1 | 100 · 4.8 · 7.9 · 2.6 | 9.9 · 35.7 | −13.0 (20/20) | met |
| | To Changes (Reference tabs, v3) | 100 · 21.5 · 35.0 · 7.9 | 100 · 4.2 · 6.1 · 2.4 | 9.2 · 35.3 | −16.8 (20/20) | met |
| Cancel ack ≤ 50 | Cancel during a 1M-commit search (large, v3) | 40 · 3.9 · 20.6 · 2.1 | 40 · 8.8 · 15.5 · 2.4 | 20.9 · 38.2 | +3.8 (5/20) | met |
| | Switch to Changes during that search (large, v3) | 40 · 11.4 · 20.0 · 5.6 | 40 · 4.5 · 6.1 · 3.4 | 19.9 · 41.4 | −7.4 (20/20) | met |
| Return to unchanged History ≤ 100 | Re-enter → rows, file, diff (Reference history, v3) | 40 · 19.6 · 24.4 · 8.7 | 20 · 6.0 · 8.5 · 4.2 | 10.1 · 12.3 | −12.5 (20/20) | met |
| Return to unchanged diff ≤ 100 | History → Changes, diff visible (Reference history, v3) | 60 · 23.4 · 33.9 · 11.5 | 20 · 4.0 · 5.8 · 2.8 | 19.2 · 35.2 | −19.3 (20/20) | met |
| First History row ≤ 300 | Reference history, v3 | 20 · 163 · 286 · 75.9 | 20 · 33.0 · 102 · 18.9 | 66.2 · 125 | −105 (20/20) | met |
| | Large search series, v3 | 20 · 173 · 496 · 77.3 | 20 · 80.9 · 116 · 35.7 | – | −94.4 (20/20) | met |
| Small History diff ≤ 500 | Diff after entering History (Reference history, v3) | 20 · 375 · 591 · 176 | 20 · 131 · 301 · 76.1 | 163 · 330 | −233 (20/20) | met |
| | File selection → diff (Reference select-file, v3)¹ | 160 · 82.2 · 420 · 45.5 | 200 · 4.2 · 10.0 · 1.7 | 23.3 · 39.7 | −76.6 (20/20) | met |
| Refresh unchanged, diff open ≤ 350 | F5 → done (Reference refresh, v4)² | 100 · 510 · 908 · 158 | 100 · 36.6 · 125 · 20.2 | (state time) | −468 (20/20) | met |
| Usable ≤ 2,000 | Reference cold launch, v3 | 20 · 800 · 1,305 · 610 | 20 · 651 · 1,025 · 528 | 651 · 1,025 | −102 (16/20) | met |
| | Large cold launch, v3 | 10 · 755 · 841 · 681 | 10 · 636 · 1,028 · 561 | 636 · 1,028 | −98 (7/10) | met |
| | Large, launches of the large-diff series, v2 | 10 · 1,276 · 1,875 · 739 | 10 · 1,038 · 1,751 · 717 | 1,066 · 1,752 | −425 (6/10) | met |
| First small diff ≤ 3,000 | Reference cold launch, v3 | 20 · 886 · 1,303 · 638 | 20 · 533 · 900 · 437 | 638 · 1,022 | −252 (19/20) | met |
| Progress after 150 ms | `OperationTracker.ProgressDelay` = 150 ms; `ShellTests` checks it is hidden before and shown after | – | – | – | – | met (by design, tested; not timed) |
| UI interactive during large reads | Worst UI stall while a 1M-commit message search runs (large, v3, 20 runs) | – | 103.7 ms once (14 stalls > 50 ms after startup in 20 runs, worst 134 ms entering History) | – | – | met (no stall near the 1 s scale) |
| No stale results | Switch away / cancel during the search; `HistoryUnpushedTests`, latest-wins tests | – | search stopped in 40/40 switch-aways; the running `git log` exited 33.5 / 53.4 ms after the switch (R32 29.2 / 53.8) | – | – | met |

¹ The new app had these commit comparisons already (no read in the interval: the diff is drawn in the selection's own
frame). R32 reads each one. ² `done` is the state time when nothing visible changed (`noFrame`); viewport, selection,
lists and comparison were kept in 100/100 refreshes.

## Gaps: what the profile showed and what changed

### 1. Startup (Reference)

Measured what ships: the packaging configuration, not `dotnet run`. With the composite image the gap was already gone
before any change (series `before/ref-cold`, n = 20, 49–95 % load):

| Reference, R32 vs new | R32 median / p95 / best | before | v3 (after) |
| --- | --- | --- | --- |
| usable (presented), before series | 1,092 / 2,506 / 898 | 965 / 2,200 / 804 (−142, 16/20) | – |
| first small diff, before series | 1,384 / 2,589 / 964 | 964 / 2,198 / 802 (−333, 19/20) | – |
| usable @commit, v3 series (13–72 % load) | 800 / 1,305 / 610 | – | 651 / 1,025 / 528 (−102, 16/20) |
| first small diff @commit, v3 series | 886 / 1,303 / 638 | – | 533 / 900 / 437 (−252, 19/20) |

EventPipe profile of 4 large-fixture launches (UI thread, process start → window, ~1 s profiled): Avalonia platform
setup 42 % (Win32 and ANGLE/D3D11 device ≈ 45 ms, Inter font collection ≈ 15 ms, Fluent theme), `MainWindow` constructor
32 % (XAML ≈ 87 ms of it; Sidebar 21 ms, ComparisonPane ×2 12 ms, TitleBar 10 ms, ChangesView 9 ms), first measure ≈ 45 ms,
`Window.Show` ≈ 40 ms. Window → usable: 73 ms, almost all `SyncWaitCompositorBatch` (WM_PAINT waits for the render
thread's first frame). Hypotheses checked: hidden History view 3 ms per launch, DialogHost 2 ms, flyouts and settings
views are not built at start; TextMate registry loading runs on the syntax thread, not the UI thread; settings parse
(≈ 50 ms) and Git discovery (≈ 50 ms) run on workers and were not awaited; GC pauses before the window 24–33 ms.
Deferring the hidden views would save under 5 ms; not done. Repository open and status now start before the window
(gap 7).

### 2. Cancel acknowledgement

`OperationTracker.Cancel` already acknowledges in the click's own turn ("Cancelling…", no await). With commit times the
cause showed: while any operation ran, the status spinner's `RotateTransform` style animation made the UI thread commit
a frame every frame; Avalonia keeps one batch in flight, so the Cancel frame waited up to a render-thread tick before
it could be committed. `Controls/Spinner.cs` animates the arc's composition visual on the render thread (0.9 s per turn,
linear, same look; screenshot `status-busy` checked); the three spinners use it.

| Large search series (n = 40 each) | R32 | base (before) | v3 (after) |
| --- | --- | --- | --- |
| Cancel ack @commit | 3.9 / 20.6 / 2.1 | 16.4 / 31.8 / 9.6 (0/20 faster) | 8.8 / 15.5 / 2.4 (5/20) |
| Cancel ack presented | – | 47.9 / 63.0 / 19.5 | 20.9 / 38.2 / 16.0 |
| Switch away ack @commit | 11.4 / 20.0 / 5.6 | 16.4 / 31.7 / 5.4 (3/20) | 4.5 / 6.1 / 3.4 (20/20) |
| Switch away ack presented | – | 48.2 / 63.8 / 24.9 | 19.9 / 41.4 / 15.8 |

(R32 columns are from each series' own pairs; base series 44–76 % load, v3 series 35–88 %.)

### 3. Large-diff scroll step

Like for like the step was never slow: it commits in about 1 ms against R32's 16.7 ms. The profile of the wheel phase
(3 runs) shows the UI thread idle (no `DiffView.Render` sample above 1 %, no render pass over 16 ms in any run); the
presented time is the render thread's tick and drawing. As asked, the change readout and the previous/next commands it
refreshes now run at most once per frame (`ComparisonPane.SchedulePosition`, via `RequestAnimationFrame`) instead of once
per input event, and the change position is a binary search over the blocks (the 60,005-line patch has thousands).

| Large fixture | R32 (v2 series) | base | v2 |
| --- | --- | --- | --- |
| scroll step @commit (n = 250) | 16.7 / 31.9 / 9.7 | 1.3 / 2.0 / 0.7 | 1.2 / 2.1 / 0.7 |
| scroll step presented | – | 19.4 / 34.9 / 4.3 | 19.3 / 35.1 / 3.2 |
| first diff lines of the 60,005-line patch @commit (R32 mark `diff`) | 308 / 571 / 190 | 230 / 514 / 171 | 205 / 342 / 149 (R32 pair −56, 6/10) |
| long-line sideways step @commit (n = 120) | 8.0 / 20.1 / 5.1 | 1.1 / 3.1 / 0.2 | 1.1 / 3.8 / 0.2 |
| wheel frame interval (frames per run ≈ 630) | – | 14.1–14.8 median | 14.3–14.6 median |

The sideways phase presents every ~30 ms (dense text on the render thread; WARP under RDP); its UI side stays at 1 ms.

### 4. Search by commit ID

Before: after Enter the search started `git rev-parse --verify <id>^{commit}` and then `git log --max-count=1 <id>`, two
process starts (130–1,000 ms each under load in the earlier series). Now `GitRepository.TryReadCommitById` answers an
exact or unique-prefix ID in-process with libgit2's revparse (references before abbreviated names, as Git does) under
the guards of the in-process History read (standard attributes, Git version for `%aI`, no grafts, replace refs or
shallow, no `log.showSignature`, UTF-8 messages); ambiguous, unknown or unguarded cases keep the two commands. Core test
`Search_by_commit_id_matches_rev_parse_and_git_log_without_a_process`: full, abbreviated, upper-case, ref-shadowed and
annotated-tag IDs against `git rev-parse` + `git log`.

| Large search series (n = 20) | R32 | base | v3 |
| --- | --- | --- | --- |
| first result @commit | 164 / 409 / 102 (base pairs); 174 / 484 / 100 (v3 pairs) | 137 / 550 / 106 (11/20) | 21.4 / 47.2 / 15.7 (20/20, −148) |
| first result presented | – | 142 / 567 / 110 | 51.7 / 81.6 / 32.6 |

### 5. Unpushed marks

`HistoryWorkflow` marks rows at once from the loaded first-parent chain (a subset of the truth) and then asks Core's
`ListUnpushedCommitsAsync` off the first-row path; the exact IDs are added when they arrive (`UnpushedApplied`). One read
per session object (each refresh makes a new one and asks again; Core answers from its stamp cache), latest request
wins, no read without an upstream or with nothing ahead. Workspace test
`Marks_follow_rev_list_including_the_side_commits_of_a_merge_and_arrive_after_the_rows`: a merge bringing two side
commits, equality with `git rev-list @{upstream}..HEAD`, unchanged refresh, then a push clears the marks. History first
row after the change: 33.0 / 102 @commit (Reference, v3), so the read stays off that path.

### 6. Refresh of an unchanged checkout

- The scenario itself was broken on this tree: the History merge added an early return to `ComparisonWorkflow.Present`
  that no longer raised `Presented` for an unchanged revalidation, so every refresh run timed out after 60 s. `Presented`
  is raised again (nothing visible changes). The "before" uses `base-fix` (base + this line).
- Profile (3 runs, 15 refreshes): the UI thread is idle; the status read is the cost (`git_status_list_new` ≈ 11 ms,
  attribute checks ≈ 12 ms per refresh); nothing else is re-read and nothing is redrawn (the comparison is revalidated by
  its key; lists, selection, comparison and viewport kept in 100/100).
- Before, the first refresh used `git status` in 20/20 runs: the first in-process status (at startup, with JIT, library
  load and startup contention) counted as the route's timing and lost to Git. Now it is a warm-up and measured again
  (`RouteSelector`, Core test `RouteSelectorTests`).
- After that, with the 50 ms "fast enough" threshold, a 60 ms native read still probed `git status` (12/20 second
  refreshes, 230–520 ms each). Native up to 100 ms is now kept (`GitReadOptions.DefaultNativeFastEnoughMs`; `CORE.md`
  updated). Repositories where Git can win (native ≈ 150–180 ms) are still measured both ways.

| Reference refresh (n = 100) | R32 | base-fix | v3 (warm-up) | v4 (warm-up + 100 ms) |
| --- | --- | --- | --- | --- |
| done | 445 / 698 / 193 · 416 / 938 / 177 · 510 / 908 / 158 | 63.2 / 395 / 27.5 | 63.6 / 377 / 28.7 | 36.6 / 125 / 20.2 |
| refreshes that started `git status` | – | 28/100 | 25/100 | 3/100 |
| other-process load | 52–72 % · 56–70 % · 37–58 % | 49–74 % | 49–73 % | 36–71 % |

(R32 values are from the three series' own pairs, in the order base-fix · v3 · v4.)

### 7. Large fixture startup

Before, the status read (Git on 100,000 paths, plus `git var -l`) began only after `MainWindow` was constructed and
finished after the window showed. `Workspace/Workflow/StartupRead.cs` starts Git discovery, the open and the status read
from `Main` before Avalonia initializes; `WorkspaceController.Open` adopts the result once, for the same checkout and Git
instance (same reads, same order, same errors), otherwise it reads as before. In the profile the status is now ready
before the window opens (`startup-read-status` at 673 ms, window opened at 845 ms).

| Large fixture | R32 | base | v2 / v3 |
| --- | --- | --- | --- |
| usable, base vs v2 in pairs (n = 10, 46–64 % load) | – | 1,458 / 2,069 / 1,011 | 867 / 1,073 / 744 (−572, 10/10) |
| usable @commit vs R32, large cold launch (n = 10) | 755 / 841 / 681 | – | 636 / 1,028 / 561 (−98, 7/10) |
| usable vs R32, launches of the search series (n = 20) | 1,127 / 1,457 / 795 (base pairs) · 1,349 / 1,735 / 702 (v3 pairs) | 1,057 / 1,445 / 822 (13/20) | 1,044 / 1,418 / 576 (19/20) |

### 8. The 1,521 ms stall

It was in `history/artifacts/history/runs/paired/large-diff/B/run-04` at 2,175 ms after launch, ending at usable
(3,696 ms), at 93.8 % load: window shown 1.2 s after construction, first layout and first frame. The app's stall events
had no `phase`, so the analysis counted it as "after startup". Stalls now carry the phase current when the wait began
(startup until usable, then the action), and `gwc-bench analyze` counts phase-less stalls that began before usable as
startup. Worst stalls in the final series: startup 254–527 ms per series; after startup at most 145 ms, every one of them
on the first History entry (template application of the History pane plus, on the large fixture, one gen-1 GC of
33–35 ms promoting startup data; profile `profiles/v2-large-diff/digest-history.md`); ack there is 9.8 / 13.7 @commit.

### 9. Memory

Working set / private / managed (MB, median / max). `gcCommitted` is the GC's committed memory (new trace field).

| Point | R32 | New |
| --- | --- | --- |
| Reference usable (v3 history series, n = 20) | 126 / 42 / 12 | 276 / 195 / 33 (GC committed 37) |
| Reference after History (end of history series) | 185 / 95 / 46 | 317 / 229 / 51 |
| Reference after file selections in both views (end of select-file) | – | 379 / 284 / 63 |
| Large usable (v2 large-diff, n = 10) | 125 / 42 / 11 | 289 / 216 / 39 |
| Large, History entered | – | 356 / 263 / 68 |
| Large, 60,005-line diff loaded (13.4 MB document) | – | 373 / 278 / 78 |
| Large, after 400 wheel steps and 30 thumb jumps | – | 405 / 303 / 93 |
| Large, after the long-line file | – | 433 / 330 / 97 |
| Large, back to a small diff (5,000-file commit's first file) | – | 421 / 318 / 92 |
| Large, end | 238 / 137 / 72 | 425 / 322 / 92 |

At usable about 155–180 MB of the private bytes are not the GC heap (graphics device and surfaces under WARP/RDP, Skia
and HarfBuzz, native libraries, code). Caches are bounded as documented: comparisons LRU 48 entries / 160 MB, History
pages 32 / 24 MB, file lists 64 / 48 MB, counts 16; in `DiffView` glyph chunks 2,400, line numbers 4,000, row measurements
4,096 each, band texts 256 / 64; grammars one per language; token caches live with their comparison document. Returning
from the large diff to a small one released 12 MB of working set; nothing grew without bound across the series.

### 10. Empty band above the file list

Reproduced headlessly (`--shots --area history`, 1040×608): the previous screenshot (root commit, `src/Orchard/Service.cs`
selected) had scrolled the file list by 40 px; after selecting the merge and its second parent the new list's first row
sat 26 px down (`ContainerFromIndex(0).Bounds.Y = 26` at offset 0) and stayed there. Avalonia's `VirtualizingStackPanel`
anchors replaced items at the last measured viewport. `HistoryView` now resets the list to the top and lays it out
before the rows are replaced when the files change (the filter keeps the offset). After the fix the same screenshot shows
the first row at the top; 1270×810 is unchanged.

## Still missed

Nothing at p95 at R32's measuring point. Presented-frame misses, all single samples under heavy load:

- **History tab, first entry, presented p95 67.4 ms** (Reference history series, v3; @commit p95 13.7). Reproduce:
  `artifacts/perf-final/pair.sh v3 history 'C:\dev\reference-repo' 20 v3/ref-history` (helper in the artifacts folder; it wraps
  the `gwc-bench run ... --abba --scenario history` command line shown in Method). The profile of the first entry shows
  template application of the History pane (layout ≈ 18 ms) and, on the large fixture, a 33 ms gen-1 GC; the rest is the
  private desktop's 30 ms presentation tick.
- **Search Enter (message), presented p95 65.4 ms** (large search, v3, 88 % load; @commit p95 36.3). Reproduce with
  `pair.sh v3 search 'C:\dev\gwc-fixtures\large\repo' 20 <out> --set repeat=1 --set cancelRepeat=2 --set searchId=143fd73b85
  --set searchMessage=checkpoint --set searchAbsent=zzqxabsent`.
- **Cancel acknowledgement is slower than R32 in medians** (8.8 against 3.9 at commit, 5/20 rounds faster) though far
  under 50 ms. Left: the first frame after the click still finds a batch in flight in some rounds (search rows and the
  status text arriving on their own frames).

## Not measured

- Avalonia's default composition (DirectComposition/WinUI) on a real composed desktop: windows may only appear on the
  runner's private desktop, where that mode is delayed by about 200 ms per frame. Redirection-surface presentation was
  used throughout.
- A local console session with a GPU (this session is RDP; ANGLE runs on WARP).
- macOS and Linux with a GPU (no Mac; Linux only under Xvfb/software in earlier work).
- True cold start (cold OS file cache after boot).
- Rapid tab alternation (R32's `tab.rapid`): the new app's tab driver has no rapid phase.
- Quiet-machine numbers: background load stayed at 12–94 % throughout.
