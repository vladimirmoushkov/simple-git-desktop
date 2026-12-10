# Performance tools

Two projects, built outside `SimpleGit.sln`:

| Project | What it is |
| --- | --- |
| `SimpleGit.Bench` (`simplegit-bench`, net10.0 console, cross-platform) | Fixture generator, benchmark runner, report and compare. Windows-only code (private desktop, job object, CPU accounting) sits behind `OperatingSystem.IsWindows()`. |
| `SimpleGit.WpfProbe` (net10.0-windows) | `DOTNET_STARTUP_HOOKS` assembly for the unmodified WPF package (R32). Drives the app by control name and writes trace contract v1. Inactive unless `SIMPLE_GIT_DESKTOP_BENCH_TRACE` is set. |

Build both into a private artifacts folder so the output never collides with a build of `src/`:

```powershell
dotnet build tools/Tools.slnx -c Release --artifacts-path artifacts/build/bench
$bench = "artifacts/build/bench/bin/SimpleGit.Bench/release/simplegit-bench.exe"
```

The runner finds the probe at `artifacts/build/bench/bin/SimpleGit.WpfProbe/release/SimpleGit.WpfProbe.dll` (or pass `--hook`).

## Core micro-benchmark (`simplegit-corebench`)

`SimpleGit.CoreBench` times `SimpleGit.Core` operations in-process, R32's Core (compiled from commit da97bb0 under the name `SimpleGit.Core.Baseline` by `Baseline/*.csproj`, which runs `git archive` at build time) against the current Core, interleaved round by round. Results and method: `docs/perf/CORE.md`.

```powershell
dotnet build tools/SimpleGit.CoreBench -c Release --artifacts-path artifacts/build/core
$core = "artifacts/build/core/bin/SimpleGit.CoreBench/release/simplegit-corebench.exe"
& $core core --n 20 --repo ref=C:\dev\reference-repo --repo large=artifacts\fixtures\large\repo [--ops status,files,...] --out r.json --md r.md
& $core synth artifacts\fixtures\synth\s8000 8000         # synthetic checkout with N tracked files (status crossover)
& $core patch-probe <repo> <commits>                      # libgit2 patch text vs `git diff`, read-only
```

Operations: `open`, `reopen`, `status`, `history`, `files`, `patch-small`, `patch-large`, `side`, `worktree-patch`, `inventory`, `stamp`. Every repository is only read.

## Fixtures

```powershell
& $bench fixture --tier medium --out artifacts\fixtures\medium      # ~1.5 min
& $bench fixture --tier large  --out artifacts\fixtures\large       # ~14 min
& $bench fixture --tier large  --hash-only                          # stream SHA-256 only, no Git needed
& $bench fixture --disposable  --out artifacts\fixtures\disposable  # ~5-15 s
```

Fixtures live in `artifacts\fixtures` of the checkout, which Git ignores. The tests that compare the app with Git on the
`medium` and `large` tiers (`HistoryTests`, `PatchEquivalenceTests`, `HistoryGitTests`) find them there, or under
`SIMPLE_GIT_DESKTOP_SCALE_FIXTURES` (from a worktree, point it at the main checkout's folder), and skip a tier that is not
there. Fixture repositories are only read; a fixture moved to another folder needs `git worktree repair` in its `repo` (and
in the disposable `work`). Earlier performance and QA records name `C:\dev\gwc-fixtures`, where the fixtures were then.

Scale fixtures are a pure function of the tier and the generator version (`gwc-bench-fixture/1`). The generator writes a `git fast-import` stream from a SplitMix64 PRNG with fixed seeds, a fixed author (`Bench Author <bench@example.invalid>`), fixed dates (2020-09-13T12:26:40Z + 60 s per commit), UTF-8 text with explicit `\n` (CRLF only inside `eol/crlf.txt`) and culture-invariant formatting. The same stream therefore produces the same object IDs on Windows, macOS and Linux. `manifest.json` records the stream SHA-256, every ref's tip, counts, special commit IDs, sizes and generation timings; compare `stream.sha256` or `refs` across platforms. Each fixture sets `core.autocrlf=false`, `gc.auto=0` and `maintenance.auto=false` locally and gets `commit-graph write --reachable` and `pack-refs --all` after the import (no full repack).

| Tier | Commits on `main` | Tracked paths | Specials |
| --- | ---: | ---: | --- |
| `medium` | 20,000 | 5,000 | as large, wide commit = 1,000 files |
| `large` | 1,000,000 | 100,000 | 5,000-file commit; 30,000-line file rewritten (60,005-line unified patch); 40 lines of 10k-20k chars; 64 KiB binary; rename with edit; two-parent merge; three-parent octopus; Unicode and space paths; CRLF and LF files; five linked worktrees `wt-1`..`wt-5` (wt-5 locked) |

History layout: one initial commit with every path, then single-file "filler" commits (every 5,000th subject ends in `checkpoint`), then 15 special commits whose subjects start with `bench: ` so they are on the first History page. Every checkout gets one uncommitted line appended to `README.md`, so Changes opens with a small diff (this edit is outside the object identity).

The disposable fixture (`remote.git`, `work`, `wt-feature`, `wt-locked`) is regenerated before every write run with `--fresh-disposable`. Directories are only deleted if they contain the `.gwc-bench-fixture` marker.

## Running scenarios

```powershell
& $bench run --target <SimpleGitDesktop.exe> --scenario <name> --repo <checkout> --runs 10 --out <dir> `
    [--set key=value]... [--recent <checkout>]... [--fresh-disposable <dir>] [--timeout 900] [--max-load 60 --max-wait 600] [--env KEY=VALUE]
& $bench run --target <A.exe> --target-b <B.exe> [--hook-b <dll>|none] [--label <a>] [--label-b <b>] [--abba] ...
                                            # paired: A, B, A, B ... (or A, B, B, A with --abba) in one session;
                                            # writes <out>/A, <out>/B and <out>/compare.md
& $bench analyze <dir>                      # recompute results.json/.md from the traces
& $bench report <dir>/results.json
& $bench compare <before>/results.json <after>/results.json --out compare.md
```

Each run is a fresh process. On Windows the runner creates a desktop with `CreateDesktop` and passes it in `STARTUPINFO.lpDesktop`, so nothing appears on the interactive desktop and focus is never taken; the process tree runs in a job object (`KILL_ON_JOB_CLOSE`) so every process is killed after the run. `--hook none` launches a target that writes trace contract v1 itself (it reads `SIMPLE_GIT_DESKTOP_BENCH_TRACE`, `SIMPLE_GIT_DESKTOP_BENCH_SCENARIO`, `SIMPLE_GIT_DESKTOP_BENCH_OPTIONS`); otherwise `DOTNET_STARTUP_HOOKS` is set to the WPF probe. `SIMPLE_GIT_DESKTOP_SETTINGS_PATH` and R32's `GIT_WORKTREE_CLIENT_SETTINGS_PATH` both point to a throwaway `run-NN/settings.json` (seeded with `--recent` entries); each target reads its own. `tools/run-baseline-r32.ps1` runs the whole R32 baseline.

| Scenario | Actions (milestone prefixes) | Options (`--set`) |
| --- | --- | --- |
| `cold-launch` | startup only | |
| `history` | `history.enter`, `history.toChanges`, `history.reenter` | `cycles` (3) |
| `tabs` | `tab.toHistory.first`, `tab.toChanges`, `tab.toHistory`, `tab.rapid` | `rounds` (5), `rapid` (10) |
| `refresh` | `refresh` (F5 with the Changes diff scrolled) | `repeat` (5) |
| `select-file` | `changes.selectFile`, `history.enter`, `history.selectFile` | `files` (6), `historyFiles` (8), `historyCommitSubject` |
| `select-commit` | `history.enter`, `history.selectCommit` | `commits` (6) |
| `search` | `search.id`, `search.message`, `search.cancel`, `search.switchAway` | `searchId`, `searchMessage`, `searchAbsent` (enables cancel cases), `repeat` (2), `cancelRepeat` (3), `cancelAfterMs` (400) |
| `large-diff` | `largeDiff.select/.scroll/.nextChange`, `longLines.select/.hscroll`, `wideCommit.select` | `scrollSteps` (25), `pages` (6), `hscrollSteps` (12), subjects |
| `worktree-switch` | `worktree.switch` (every other worktree, then back) | `worktrees` (5), `rounds` (1) |
| `repo-switch` | `repo.switch` (registered repository list) | `otherRepo` (required), `repeat` (3) |
| `writes` | `write.stage`, `write.unstage`, `write.commit`, `write.push`, `write.fetch`, `write.branch` | `switchBranch` (`bench/other`) |

Every scenario first records the startup milestones. Between actions the driver waits until the app is quiet (no read, write, diff load, syntax highlighting, warm-up, pending focus refresh or debounce timer) for 300 ms.

### Sampled profiles

`--env` values may contain `{run}` and `{runDir}`. To record an EventPipe CPU sample profile of every run and digest the UI thread inside trace intervals:

```powershell
& $bench run ... --env DOTNET_EnableEventPipe=1 --env "DOTNET_EventPipeOutputPath={runDir}\profile.nettrace" `
    --env "DOTNET_EventPipeConfig=Microsoft-DotNETCore-SampleProfiler:0:5,Microsoft-Windows-DotNETRuntime:0x4c14fccbd:5"
dotnet build tools/SimpleGit.ProfileDigest -c Release --artifacts-path artifacts/build/bench
artifacts/build/bench/bin/SimpleGit.ProfileDigest/release/simplegit-profile-digest.exe <out>/run-01 <out>/run-02 --action history.enter --milestone first
```

`simplegit-profile-digest` aligns samples to the trace by absolute time, picks the thread that runs the dispatcher loop, and classifies each ~1 ms sample (WPF render pass: layout vs render/commit, XAML load, window show, app code by outermost app method, idle waiting for messages, runtime start). Profiled runs are slower; use them for attribution, not for the baseline numbers.

## Results

`results.json` holds, per milestone, `n`, `min`, `median`, `p95`, `max`, `mean`, the first run's values and every sample `[run, ms]`. **p95 uses the nearest-rank method: the sorted sample at rank ⌈0.95 n⌉; with fewer than 20 samples this is the maximum.** The sample count is always shown. `min` is reported as **best of n**, the closest estimate of unloaded behaviour; when any run is disturbed, Markdown output marks p95 verdicts as load-affected. Milestones with a target get `targetMs` and `verdict` (p95 ≤ target). It also holds UI stalls (total, worst, per run, by phase), memory per phase, Git processes (per run, slowest), boolean outcomes recorded at `done` (e.g. `viewportKept`), a per-milestone time attribution (`profile`), and per-run outcome, errors, timeouts and CPU load. A run counts as disturbed when processes outside the app's tree used more than 25 % of all logical processors during it.

## Trace contract v1

One JSON object per line (UTF-8). Every event has:

| Field | Meaning |
| --- | --- |
| `utc` | Unix time in milliseconds as a double, from the precise system clock (`DateTime.UtcNow` = `GetSystemTimePreciseAsFileTime` on Windows; `CLOCK_REALTIME` elsewhere). The runner and the app share this base. |
| `ev` | Event name (below). |
| `scenario` | Scenario name. |

Frontends must emit the events marked *required*; the rest are optional. Unknown events and fields must be ignored by consumers. Action `id`s are unique within a trace (numbers); startup events use the id `"startup"`.

| `ev` | Fields | Written by | Meaning |
| --- | --- | --- | --- |
| `launch` *required* | `run`, `target`, `repo` | runner | Just before process creation. All startup milestones are measured from here. |
| `window` *required* | | app | First rendered frame with the main window visible. |
| `usable` *required* | | app | Workspace loaded (repository open, status applied, workspace visible and rendered) **and** an input-priority callback queued after that frame has run, i.e. input is accepted. |
| `first` / `done` with `id:"startup"` | `name:"startup"` | app | First rendered frame of the automatic first diff; completion of that diff (including syntax highlighting). |
| `action` *required* | `id`, `name` | app | The moment input is injected for a user action. |
| `ack` *required* | `id` | app | First rendered frame after the action that shows any visible feedback (selection, tab, status text, progress). |
| `first` | `id` | app | First rendered frame that contains useful content (first row, first diff lines). |
| `mark` | `id`, `mark` | app | Named intermediate milestone of an action (e.g. `file`, `diff`, `content`, `status`). |
| `done` *required* | `id`, optional outcome fields, `noFrame` | app | Completion: the action's work has finished (no read, write, diff load or highlighting in flight) and its content is rendered. If the end state changes nothing visible, the state time is used and `noFrame: true` is set. |
| `stall` | `ms`, `at`, `phase` | app | UI thread could not run an input-priority callback for `ms` > 50 starting at `at`. |
| `git` | `args`, `ms`, `exit`, `pid`, `ppid`, `top`, `endUtc` | runner or app | One Git child process (`utc` = process creation). `top` = direct child of the app. |
| `mem` | `phase`, `workingSetMb`, `privateMb`, `managedMb`, optional `gcCommittedMb` | app | At least at `usable` and at scenario end (`phase: "end"`). `gcCommittedMb` (Avalonia frontend): memory the GC has committed; private minus it is native and runtime memory. |
| `end` *required* | `stallCount`, `worstStallMs` | app | Scenario finished; the runner stops the process after this. |
| `op` | `ms`, `cat`, `prio`, `name`, `phase` | app | UI-thread work item ≥ 8 ms (WPF: dispatcher operation; category render/continuation/input/timer/other). |
| `input` | `id`, `route` | app | How the input was injected. |
| `env` | `dpiScale`, window size, render tier, runtime, missing state fields | app | Environment as seen by the app. |
| `hook`, `attached`, `error`, `timeout`, `proc`, `load` | | either | Diagnostics: probe load time, errors, per-action timeouts with busy state, non-Git processes, run CPU load. |

`action`, `ack`, `first`, `mark` and `done` may also carry `busy`: cumulative exclusive UI-thread milliseconds by category (`render`, `cont`, `input`, `timer`, `other`, `probe`) and `frames`; differences between two events attribute UI-thread time inside an interval.

### Commit and presented times (`committedUtc`, `@commit` milestones)

Additive to contract v1. A frame passes two points that matter here: the UI thread **commits** it (layout and the
controls' render pass are done and the result is handed to the render thread) and the render thread **presents** it.
The WPF probe can only observe the first (WPF's `MediaContext` render operation, see below); the Avalonia frontend
times `utc` at the second (`CompositionBatch.Rendered`). On the private desktop the render thread ticks about every
30 ms, so the two differ by up to a tick plus drawing, and comparing R32's `utc` with the new app's `utc` is not like
for like.

- The Avalonia frontend writes `committedUtc` (Unix ms) next to `utc` on `window`, `usable`, `ack`, `first`, `mark`
  and `done` when it knows it: the time Avalonia's internal `Compositor.AfterCommit` fired for the composition batch
  that carries the change (UI thread, end of the commit). For `usable` it is, like `utc`, an input-priority callback
  queued after that commit has run. `processedUtc` (the render thread picked the batch up) stays as before.
- `simplegit-bench analyze` adds a milestone `<name>@commit` (`startup.usable@commit`, `search.cancel.ack@commit`, ...) for
  every event that has `committedUtc`, and for traces of the WPF probe (they have a `hook` event) with the event's own
  `utc`, which already is WPF's UI-thread commit. `noFrame` events have no `@commit` value. So `@commit` rows compare
  R32 and the new app at the same point; the plain rows stay what they were (presented for Avalonia).
- Avalonia commits at most one batch ahead of the render thread: while a batch is in flight, the next commit waits
  until the render thread has picked it up. `@commit` therefore still contains that wait when something else (an
  animation, a previous frame) keeps the pipeline full.

### How the WPF probe measures

- **Rendered frame.** `Dispatcher.Hooks` reports every dispatcher operation. A frame is the completion of a `MediaContext.RenderMessageHandler` / `AnimatedRenderMessageHandler` operation, which runs layout and commits the frame to WPF's render thread. A milestone resolves at the end of the first such operation that *started after the action* and whose end state satisfies the condition: AvalonEdit `TextView.VisualLinesValid` with visual lines in every visible diff pane and a presented page (or the diff view's message for binary/empty diffs); list rows: the item container exists, is visible and has been laid out. The probe cannot observe DWM presentation (the private desktop is never composed), so "rendered" means committed by WPF's UI thread.
- **Input.** Tabs and list rows through `SelectionItem.Select` on automation peers (the same `SelectJustThisItem` path a click uses); buttons through `ButtonAutomationPeer.Invoke` (queued at input priority like a click); ComboBox items by opening the drop-down (`ExpandCollapse`, not timed), selecting the item peer and closing as `ComboBox` does after a click; text through `ValuePattern.SetValue`; F5/Enter as routed `PreviewKeyDown`/`KeyDown` events (KeyBindings fire through `CommandManager`); menu items by raising `MenuItem.ClickEvent`; scrolling with `ScrollToVerticalOffset`/`ScrollToHorizontalOffset`. No private method is called.
- **State.** In-flight work is read (never written) from private fields of `MainWindow` and `PatchView` by reflection (`_openRead`, `_refreshRead`, `_inventoryRead`, `_historyStart`, `_filesRead`, `_historyPaging`, `_writing`, `_reading`, `_highlighting`, ...). Missing fields are listed in the `env` event.
- **Stalls.** A background thread posts an input-priority operation, records how long it waited, sleeps ~4 ms (high-resolution waitable timer) and repeats; waits over 50 ms are stalls (±5 ms).
- **Git processes.** R32 strips `GIT_TRACE*` from its children, so the runner observes them from outside: the job object's completion port reports every new process in the tree; the runner opens it immediately and reads its command line (`NtQueryInformationProcess`), parent, and kernel creation/exit times and exit code (`GetProcessTimes`, `GetExitCodeProcess`). Git for Windows' `cmd\git.exe` wrapper appears as a top-level process with a nested `git.exe` child.
- **Overhead.** Hook callbacks, the 4 ms heartbeat and the driver's quiet polling used 0.9-1.8 % of wall-clock time on the UI thread in trial runs (`busy.probe`, excluded from the other categories). The app's synchronous handlers for an injected input run inside the driver's dispatcher operation; the analysis moves that time (`input.utc - action.utc`) to "input handler". The probe loads before `Main`; its assembly load is part of `startup.hook`.
