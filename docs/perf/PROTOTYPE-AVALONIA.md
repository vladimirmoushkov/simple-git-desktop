# Avalonia prototype: build and measurement report

Written before the project was renamed from Git Worktree Client to Simple Git Desktop; names are as they were then.

The Avalonia 12.2.1 prototype is built, with a frontend-neutral Workspace layer and 18 tests. It was measured 10× per scenario on Windows (published win-x64 build) and on Linux (Docker/Xvfb), and head to head against R32 in interleaved pairs.

**Verdict.** On Windows the prototype matches R32 at startup. It is faster than R32 at every interaction acknowledgement and first-content milestone except two: the first small diff at startup and the first diff lines after selecting a file inside a commit. Startup "usable" sits at the 2 s target and misses it at p95 under load (so does R32). Linux misses most targets, mainly because the Git fast paths in Core work only on Windows.

## Conditions that apply to every number

- **The machine was saturated.** Other applications kept other-process CPU at 62–98% for all runs. The R32 baseline ran under the same 88–96%, and the paired runs give both apps the same load. p95 values are therefore load-affected; best-of-n is the closest estimate of unloaded behaviour.
- **Avalonia's default Windows presentation can't be measured on a private desktop.** With the default DirectComposition/WinUI path, every frame is processed about 200 ms late there, because Windows never composes that desktop (tab ack median 208–215 ms, see below). This is a property of the non-composed private desktop, not of the app. The redirection-surface mode (`GWC_COMPOSITION=redirection`, same ANGLE GPU rendering, GDI-redirected presentation) is unaffected, so the Windows numbers below use it.
- **Open item for the team lead:** measuring default-mode presentation on a real composed desktop would mean showing a window on the owner's desktop, even an off-screen, non-activated one. That is not allowed, so it is unverified.
- **What "rendered" means here.** Prototype milestones are timed when the compositor's `RequestCompositionBatchCommitAsync().Rendered` task completes, i.e. after the render thread has drawn and presented the frame. That is later in the pipeline than R32's probe, which stops at WPF's UI-thread commit. Prototype events also carry `processedUtc`, when the render thread picked up the frame; on Windows it is 4–5 ms earlier than "rendered".
- **`done` milestones are not comparable with R32.** The prototype's `done` fires when the comparison rows are complete and drawn. It does not wait for syntax highlighting, while R32's `done` (and trace contract v1) does. `done` rows are omitted from the R32 comparisons.
- Both apps ran at normal priority, identical for A and B: the runner has no priority switch.

## 1. What was built

**`src/GitWorktreeClient.Workspace`** (net10.0, no UI framework references):

- **Threading:** `IUiDispatcher`, the single UI-thread marshalling point; `LatestRequest`/`RequestTicket`, which implement latest-request-wins with a generation counter and a cancellation source per view.
- **Caching:** `LruCache`, bounded by entries and estimated bytes.
- **Comparison:**
  - `DiffAlignment` is a direct port of R32's, adding a count of the lines hidden between hunks.
  - `ComparisonBuilder` is an incremental port of R32's `VisualDiffPage`. It appends rows to append-only lists while the patch streams, creates one row object per line, and computes intra-line ranges off the UI thread.
  - `ComparisonDocument` holds the split, stacked and unified rows.
  - `ComparisonService` caches finished comparisons. Commit diffs are keyed by object IDs and options; uncommitted ones by index stamp, file size and mtime, and HEAD.
- **Syntax:** `SyntaxService` runs TextMateSharp on one background thread for the visible range plus lookahead, keeping tokenizer state per line so scrolling resumes from the nearest tokenized line.
- **Workflows:** `WorkspaceController`, `ChangesWorkflow`, `HistoryWorkflow` (History pages cached by tip, file lists cached by commit) and `ComparisonWorkflow`.
- **Platform:** adapter interfaces only (Git discovery, credentials, file watching, clipboard, shell, theme, window chrome).
- **Tracing:** `PerfTrace` writes trace contract v1 (`tools/README.md`) when `GWC_PERF_TRACE` or `GWC_BENCH_TRACE` is set, and costs nothing otherwise.

**`src/GitWorktreeClient.Desktop`** (Avalonia 12.2.1, net10.0, one project for all three OSes):

- The main window is built from the design team's `Theme/Controls.axaml`, `Theme/Icons.axaml`, `Controls/Icon.cs` and the `design/lab` `MainMock` layout.
- Every icon is drawn by the shared `Icon` control as a stroked Lucide outline (2 grid units, round caps and joins). There is no icon font. Windows caption glyphs are 10 px, 1 px-stroke paths, and the caption buttons carry `WindowDecorationProperties.ElementRole` so Windows treats them as caption buttons.
- `Controls/DiffView` is custom-drawn and virtualized:
  - Only visible rows are drawn, with line numbers, marker column, tinted rows, intra-line highlights, hatched filler and an overview ruler.
  - Split, stacked and unified layouts share one scroll offset, so panes always scroll together. Wheel, Shift+wheel, keyboard, and thumb drag/jump are supported.
  - Shaped text is cached per row (bounded). Plain text is turned into glyph runs directly, so 10k-character lines are shaped only near the viewport. Other text falls back to a text layout capped at 2,000 characters.
  - Inter and JetBrains Mono are bundled; the OFL license for JetBrains Mono ships with the app.
- The in-app bench driver (`GWC_BENCH` or `GWC_BENCH_SCENARIO`) injects real input: Win32 window messages on Windows, XTest on Linux.
- The headless screenshot mode is `--shots <dir> [--repo <path>]`.

**`tests/GitWorktreeClient.Workspace.Tests`** (xUnit v3, 18 tests): alignment, filler, intra-line ranges, hunk-gap counts, spill of large removed runs, LRU limits, cache keys for worktree/index/commit diffs, and latest-wins against real Git.

**Changes to Core** (`GitProcess.cs`, additive): an opt-in `GitProcessObserver` (null by default) that reports each Git child process, and Git discovery outside Windows (`git` on PATH and common prefixes). The existing integration harness passes ("All real-Git integration checks passed").

**Deviations from R32:**

- Syntax colors come from the patch text only, not full-file context.
- Staging, the composer and the selector flyouts are visual only.
- After startup, the hidden History pane is laid out once at idle so the first switch does not pay template application.

## 2. Measurements

p95 is nearest-rank, which is the maximum when n < 20.

### 2.1 Windows, published self-contained ReadyToRun build, redirection presentation (n = 10 processes per scenario)

The startup and History rows come from the second series (after the History pre-warm); the file-select rows come from the first series.

| Milestone | n | Median (ms) | p95 (ms) | Max (ms) | Target | R32 p95 (ms, baseline) |
|---|---|---|---|---|---|---|
| startup.window | 10 | 1,869 | 2,008 | 2,008 | – | 1,843 |
| startup.usable | 10 | 1,944 | **2,091 ✗** | 2,091 | ≤ 2,000 | 1,932 (2,425 in its tabs run) |
| startup.firstDiff | 10 | 2,033 | 2,216 | 2,216 | ≤ 3,000 | 1,910 |
| history.enter.ack | 10 | 24.4 | 27 | 27 | ≤ 50 | 67.6 ✗ |
| history.enter.first (first commit row) | 10 | 104 | 145 | 145 | ≤ 300 | 203 |
| history.enter.file | 10 | 206 | 252 | 252 | – | 374 |
| history.enter.diff | 10 | 245 | 302 | 302 | ≤ 500 | 427 |
| history.toChanges.first | 10 | 11 | 14.6 | 14.6 | ≤ 100 | 36.7 |
| history.reenter.first | 10 | 9.2 | 18.9 | 18.9 | ≤ 100 | 26.2 |
| tab.toChanges.ack | 50 | 12.6 | 34.1 | 36.1 | ≤ 50 | 27.6 |
| tab.toHistory.ack | 50 | 25.0 | 36.2 | 45.5 | ≤ 50 | 34.9 |
| changes.selectFile.ack | 40 | 7.8 | 33 | 80.8 | ≤ 50 | 26.3 |
| changes.selectFile.first | 40 | 185 | 512 | 693 | – | 726 |
| history.selectFile.ack | 100 | 6.6 | 30.3 | 38.7 | ≤ 50 | 14.9 |
| history.selectFile.first | 100 | 74.7 | 370 | 700 | ≤ 500 | 614 ✗ |

All Windows runs were flagged as disturbed: other-process CPU median 91–98%.

### 2.2 Paired runs: R32 (A) vs prototype (B), same session

10 interleaved A-B-B-A rounds per scenario (`gwc-bench run --abba`) on `reference-repo`. "B−A" is the median, over the 10 rounds, of the prototype's per-run median minus R32's, so negative means the prototype was faster. "Best" is best of 10. Every run's other-process CPU load is listed in each scenario's comparison output (62–95%).

| Milestone | R32 median | Prototype median | **B−A median** | Rounds prototype faster | Best R32 / prototype | p95* R32 / prototype |
|---|---|---|---|---|---|---|
| startup.usable (cold-launch) | 1,564 | 1,592 | −40 | 5/10 | 1,321 / 1,446 | 2,020 / 2,050 |
| startup.usable (history run) | 1,459 | 1,317 | −106 | 7/10 | 1,103 / 1,142 | 1,756 / 1,506 |
| startup.usable (tabs run) | 1,557 | 1,584 | −41 | 7/10 | 1,100 / 1,137 | 1,851 / 1,893 |
| startup.usable (select-file run) | 1,694 | 1,743 | +19 | 4/10 | 1,569 / 1,492 | 2,144 / 2,790 |
| startup.firstDiff (cold-launch) | 1,556 | 1,676 | **+63** | 3/10 | 1,317 / 1,544 | 2,009 / 2,111 |
| startup.firstDiff (tabs run) | 1,542 | 1,635 | **+76** | 4/10 | 1,098 / 1,238 | 2,027 / 1,995 |
| history.enter.ack | 38.8 | 20.4 | −19.9 | 10/10 | 26.9 / 14.7 | 48 / 22 |
| history.enter.first (commit row) | 102.6 | 76.0 | −25.9 | 8/10 | 64.5 / 61.6 | 139 / 78 |
| history.enter.file | 202.6 | 162.0 | −58.1 | 8/10 | 129.9 / 108.1 | 279 / 200 |
| history.enter.diff | 246.0 | 182.6 | −67.9 | 8/10 | 159.8 / 143.0 | 318 / 228 |
| history.toChanges.ack | 21.5 | 9.0 | −12.6 | 10/10 | 9.4 / 6.3 | 36 / 12 |
| history.toChanges.first | 22.3 | 9.0 | −14.1 | 10/10 | 13.5 / 6.3 | 38 / 12 |
| history.reenter.first | 17.6 | 7.2 | −9.1 | 10/10 | 13.7 / 6.9 | 22 / 13 |
| tab.toChanges.ack | 22.0 | 7.8 | −13.3 | 10/10 | 8.4 / 5.2 | 31 / 34 |
| tab.toChanges.first | 24.6 | 7.8 | −16.7 | 10/10 | 18.1 / 5.2 | 34 / 34 |
| tab.toHistory.ack | 18.0 | 8.6 | −10.2 | 8/10 | 11.7 / 5.5 | 29 / 35 |
| changes.selectFile.ack | 18.4 | 7.6 | −5.1 | 10/10 | 10.6 / 5.3 | 25 / 33 |
| changes.selectFile.first | 164.0 | 124.6 | −7.4 | 6/10 | 85.1 / 25.6 | 620 / 494 |
| history.selectFile.ack | 8.9 | 6.4 | −2.4 | 10/10 | 6.9 / 4.3 | 12 / 34 |
| history.selectFile.first | 44.2 | 68.4 | **+25.0** | 1/10 | 27.6 / 42.5 | 210 / 171 |

\* p95 is the maximum at n ≤ 20 and was taken under heavy load.

**Notes on the paired table:**

- The prototype is slower in two places: the first small diff at startup (+45 to +76 ms in every paired scenario) and the first diff lines after selecting a file inside a commit (+25 ms, slower in 9 of 10 rounds).
- Not all of that gap is real: about 4–5 ms of it is the later measurement point (render thread vs UI-thread commit).
- In the select-file scenario, the prototype's `history.enter.first` marks the first diff rows, not the first commit row as R32 does, so that row (+42 ms) is omitted here. The history scenario has the right pairing (−26 ms).
- `done` rows are omitted (highlighting not included on the prototype side).

### 2.3 Large diff (Windows, unpaired, n = 10)

**Fixture.** My own fixture from `Bench/New-LargeFixture.ps1`, generated outside the repository: an uncommitted 58,339-line patch (45,000 split rows, 58,334 unified rows, +18,334 −13,334) and a file of 40 lines of about 12,000 characters plus one 10,000-character CJK line. The comparison is loaded whole and virtualized.

R32's large-diff baseline uses a different fixture (a committed 60,005-line patch selected in History, shown in 400-row pages), so compare loosely.

| Milestone | n | Median (ms) | p95 (ms) | Max (ms) | Target | R32 p95 (ms) |
|---|---|---|---|---|---|---|
| largeDiff.select.ack | 10 | 24.8 | 43.7 | 43.7 | ≤ 50 | 32.7 |
| largeDiff.select.first | 10 | 432 | 1,016 | 1,016 | – | 1,662 |
| largeDiff.select.done | 10 | 1,107 | 1,874 | 1,874 | – | 2,392 |
| largeDiff.thumbJump.ack (input → rendered) | 300 | 34.3 | 62.3 ✗ | 112 | ≤ 50 | – |
| longLines.select.ack | 10 | 31.2 | 72.1 ✗ | 72.1 | ≤ 50 | 22.9 |
| longLines.select.first | 10 | 490 | 800 | 800 | – | 1,351 |

The comparison build took 938 ms median (estimated 16.4 MB); the `git diff` process alone took about 0.9 s.

**Scroll frames** (intervals between consecutive render ticks while scrolling, per run):

| Phase | Runs | Frames/run | Median of medians (ms) | Median of p95 | Worst p95 | Worst frame | Stalls during phase |
|---|---|---|---|---|---|---|---|
| idle (nothing changing) | 10 | 20 | 28.9 | 31.1 | 82.5 | 82.5 | – |
| wheel, 400 notches down | 10 | 420 | 29.8 | 54.2 | 92.9 | 790.8 | 4 |
| thumb jumps, 30 per run | 10 | 178 | 18.1 | 33.0 | 39.4 | 144.5 | – |
| long lines, sideways wheel | 10 | 310 | 28.7 | 56.8 | 98.8 | 202.9 | 5 |

- On this desktop, frames don't come faster than about 30 ms even when nothing changes. That floor belongs to the private desktop, not the app.
- Diff render passes over 16 ms: 41 across all runs, median 27 ms, worst 781 ms.
- UI stalls over 50 ms: 23 across all runs, median 102 ms, worst 1,955 ms (95%+ machine load).

**Memory (MB, median / max):**

| Point | Working set | Private | Managed |
|---|---|---|---|
| usable | 235 / 237 | 164 / 166 | 8 / 11 |
| before the large diff | 240 / 243 | 166 / 169 | 8 / 12 |
| large diff loaded | 276 / 279 | 200 / 204 | 29 / 36 |
| after scrolling | 310 / 313 | 228 / 232 | 44 / 47 |
| end (after long lines) | 359 / 366 | 264 / 271 | 66 / 71 |

On the small repository, the prototype at usable uses 235 MB working set and 164 MB private, against R32's 127 / 43 MB. Avalonia uses more memory than R32.

### 2.4 Windows, default composition (DirectComposition/WinUI) on the private desktop (n = 10)

| Milestone | Median (ms) | p95 (ms) |
|---|---|---|
| startup.usable | 2,912 | 4,761 |
| startup.firstDiff | 3,109 | 5,012 |
| tab.toChanges.ack | 208 | 223 |
| tab.toHistory.ack | 215 | 224 |
| history.enter.ack | 269 | 310 |

The UI thread handles the tab in about 2 ms; the compositor then processes the frame about 215 ms later. These numbers describe the non-composed private desktop, not the app on a real desktop.

### 2.5 Linux (n = 10 per scenario)

**Environment:** Docker `mcr.microsoft.com/dotnet/runtime-deps:10.0` (Ubuntu 24.04.5 LTS), Xvfb `:99` at 1920×1080×24, Skia software rendering (CPU rasterization, no GPU), XTest input, `gwc-bench` running inside the container. Machine load inside the Docker VM is not observable ("–").

The host `reference-repo` is mounted read-only and copied inside the container. The copy shows more changed files than on Windows (at least 11 versus 4, very likely line-ending or file-mode differences), so the Linux Changes datasets are not like-for-like with Windows.

| Milestone | n | Median (ms) | p95 (ms) | Target |
|---|---|---|---|---|
| startup.window (cold) | 10 | 1,858 | 2,414 | – |
| startup.usable (cold) | 10 | 2,902 | 3,712 ✗ | ≤ 2,000 |
| startup.firstDiff (cold) | 10 | 2,961 | 3,781 ✗ | ≤ 3,000 |
| history.enter.ack | 10 | 61.8 | 121 ✗ | ≤ 50 |
| history.enter.first | 10 | 106 | 208 | ≤ 300 |
| history.enter.diff | 10 | 292 | 542 ✗ | ≤ 500 |
| history.toChanges.first | 10 | 61.8 | 169 ✗ | ≤ 100 |
| history.reenter.first | 10 | 68.8 | 84 | ≤ 100 |
| tab.toChanges.ack | 50 | 71.6 | 158 ✗ | ≤ 50 |
| tab.toHistory.ack | 50 | 62 | 133 ✗ | ≤ 50 |
| changes.selectFile.ack / first | 110 | 41.2 / 69 | 90.3 ✗ / 155 | ≤ 50 / – |
| history.selectFile.ack / first | 100 | 39.2 / 59.8 | 75.3 ✗ / 119 | ≤ 50 / ≤ 500 |
| largeDiff.select.ack / first / done | 10 | 35.4 / 121 / 614 | 58.4 ✗ / 163 / 760 | ≤ 50 / – / – |
| largeDiff.thumbJump.ack (input → rendered) | 300 | 29.3 | 66.7 ✗ | ≤ 50 |
| startup.usable (large fixture, small repo) | 10 | 831 | 1,017 | ≤ 2,000 |

- **Large-diff frames:** wheel scrolling median 16.4 ms, p95 24.6 ms, worst frame 107 ms (Xvfb ticks at 60 Hz, idle median 17.3 ms); thumb-jump phase median 13.9 ms, p95 20.5 ms.
- **Linux memory:** working set / private / managed: 132 / 179 / 4 MB at usable; 196 / 248 / 37 MB at the end of the large-diff scenario.
- **Long-line sideways scrolling: unmeasured on Linux.** Avalonia's X11 backend did not turn XTest wheel buttons 6/7 into horizontal scrolling, and the 41-row long-line file has nothing to scroll vertically.

### 2.6 macOS

`osx-arm64` publishes (self-contained ReadyToRun, 143 MB, 230 files). It includes the native libraries for Avalonia, Skia, HarfBuzz, libgit2 and Onigwrap. It has no .app bundle, signing or notarization, and it was not run (no Mac available).

## 3. Where the time goes for missed targets

- **startup.usable p95 (Windows, about 2.0–2.1 s).** EventPipe profile of the UI thread (inflated by the profiler):
  - Avalonia platform setup about 0.85 s, including ANGLE/D3D11 device creation (about 80 ms) and Inter font registration (about 40 ms).
  - Main window XAML about 0.35 s.
  - First layout and template pass about 0.31 s; the commit-message text box measure took about 114 ms, which includes first-use text shaping (HarfBuzz).
  - The first frame with code text costs about 300 ms on the render thread.
  - The repository read is not on the critical path: status is read by about 1.25 s, with zero Git processes thanks to the LibGit2 fast paths, and the comparison is built in 45–70 ms.
  - Under load, process creation alone took up to 535 ms. In paired runs R32 is within ±100 ms of the prototype, so this cost is the framework's startup rather than this app's code.
- **startup.firstDiff (+45 to +76 ms vs R32).** The diff is ready about 1.4 s after launch, but its first frame waits for the UI thread to finish the first layout (450–630 ms startup stall) and then for render-thread work on the first frame with the code font.
- **history.selectFile.first (+25 ms vs R32).** About 4–5 ms is the measurement point. The rest is the prototype's path: work handed to a background thread, a file-stamp check, a post back to the UI thread, then the frame. This was not profiled further.
- **history.enter.ack (51–66 ms before the fix).** Template application for the hidden History pane. It is now done once at idle about 400 ms after the workspace opens, which brought p95 to 27 ms.
- **largeDiff.thumbJump.ack p95 62 ms.** The about 30 ms frame floor of the private desktop, plus one frame of render work at the new position. Input to UI-thread pickup is a few ms.
- **Large-diff stalls.** Before the fix, garbage collection caused 0.6–1.1 s stalls (GC pause total about 950 ms) because the builder copied every row two or three times; it now creates one row object per line. The remaining worst stalls and slow render passes coincide with 95%+ machine load.
- **Long lines, sideways scrolling, worst frame 203 ms.** Glyph runs are rebuilt for the visible rows each time the shaped window shifts (every 256 characters). Shaped fallback rows (the CJK line) are no longer rebuilt on sideways scrolling.
- **Linux:**
  - `git status` alone takes about 1.0 s: Core's LibGit2 fast paths require the Git for Windows layout, so Linux uses the Git command line.
  - Software rasterization adds 20–40 ms to every frame (the gap between "processed" and "rendered").
  - One run had a 700 ms UI stall exactly at the first injected click; it did not reproduce, and the profile was truncated, so its cause is unproven.

## 4. Avalonia risks

- **Windows presentation.** The default DirectComposition/WinUI path cannot be measured off-screen and needs a check on a composed desktop (open item). Redirection-surface presentation is a measurable fallback.
- **Rendering.** The immediate `RenderTargetBitmap` renderer corrupts output when a cached `GlyphRun` is drawn a second time; the live compositor path is fine, and `--shots` now uses it. Private-desktop frame cadence is about 30 ms; Xvfb's is 16.7 ms.
- **Text shaping.** `GlyphTypeface` is a class in 12 (`CharacterToGlyphMap`, `TryGetHorizontalGlyphAdvance`). The direct glyph-run path skips HarfBuzz, so it has no ligatures or complex scripts; those rows fall back to a text layout capped at 2,000 characters. HarfBuzz is a separate package (`Avalonia.HarfBuzz`) required when Skia is configured explicitly, as in headless mode.
- **Window chrome per OS.**
  - Windows: `WindowDecorations` replaces `SystemDecorations` and the old chrome hints. Custom caption buttons use `WindowDecorationProperties.ElementRole`, which should give snap layouts on the maximize button; not verified on screen.
  - macOS: native traffic lights with a 78 px inset; untested.
  - Linux: system frame by default; client-side decorations are untested.
- **Linux input.** XTest horizontal wheel buttons were not handled as sideways scrolling (see 2.5).
- **Testing.** xUnit v3 4.x needs the new test-runner opt-in on the .NET 10 SDK, so the tests use xUnit v3 3.2.2 with VSTest.
- **Package size** (self-contained ReadyToRun): win-x64 133 MB, after removing native symbol files (`libSkiaSharp.pdb` alone is 80 MB); linux-x64 130 MB; osx-arm64 143 MB. The largest files are `libSkiaSharp` (11 MB), `System.Private.CoreLib` (15 MB), `Avalonia.Base` (7.3 MB) and `TextMateSharp.Grammars` (6.5 MB).
- **Trimming.** A trimmed win-x64 publish is 56.4 MB, reports zero trim/AOT analysis warnings, and produced all 28 screenshots, syntax colors included.
- **Native AOT.** It could not be linked here (no C++ linker). The likely remaining risk is LibGit2Sharp's custom marshalers; that is not proven.
- **Memory.** Higher than R32 (235 vs 127 MB working set at usable on Windows).
- **Startup.** Platform setup, XAML loading and the first layout cost about 1.2 s before any app logic; it matches R32 but leaves little headroom under the 2 s target.

## 5. Recommendation

Proceed with Avalonia for Windows. Under identical load, interaction responsiveness is better than R32: 8–10 of 10 rounds faster for History, tab and file acknowledgements and first content, by 2–68 ms on medians. Startup is on par. Close two remaining gaps: the first diff at startup and the first diff after selecting a commit file (+25 to +76 ms). Two things must happen before Linux and macOS can meet the targets:

1. Validate default composition on a real composed desktop.
2. Give Core a native status and patch path outside Windows (the LibGit2 fast paths are Windows-only).

## 6. Process notes

- I briefly overwrote the design team's `Theme/Icons.axaml` and restored it from git within a minute; nothing was lost.
- I once stopped `gwc-bench` processes by name, which likely ended the bench agent's first `ref-refresh` series; they reran it. Since then only PIDs I started, and only containers from my own image, have been stopped.
- My unpaired series overlapped the bench agent's large-fixture runs from 12:07 to about 13:10.
- No process or container of mine is left running.

## 7. Screenshots and rerun commands

**Screenshots:** `artifacts/prototype/shots/` (28 PNGs):

- `changes|history-light|dark-1040x608|1270x810@1.0|1.5|2.0x.png` (24 views)
- `icons-light|dark@1.0|2.0x.png` (every icon at 16 px and 32 px with its name)

**Raw results:** `artifacts/prototype/runs/`:

- `final-win-v2/`: Windows startup, History, tabs, file-select, second series
- `final-win/`: first series and large diff
- `final-win-default/`: default composition
- `final-linux/`
- `paired/<scenario>/`: A, B and `compare.md`, with every sample and the load of every run

**Rerun commands** (from the repository root, PowerShell):

```powershell
# Screenshots (headless Skia, real repository data)
dotnet build src/GitWorktreeClient.Desktop -c Release
dotnet src/GitWorktreeClient.Desktop/bin/Release/net10.0/GitWorktreeClient.Desktop.dll --shots artifacts/prototype/shots --repo C:\dev\reference-repo

# Tests
dotnet test tests/GitWorktreeClient.Workspace.Tests
dotnet run --project tests/GitWorktreeClient.IntegrationTests -c Release

# Publish
dotnet publish src/GitWorktreeClient.Desktop -c Release -r win-x64   --self-contained -p:PublishReadyToRun=true -o artifacts/prototype/win-x64
dotnet publish src/GitWorktreeClient.Desktop -c Release -r linux-x64 --self-contained -p:PublishReadyToRun=true -o artifacts/prototype/linux-x64
dotnet publish src/GitWorktreeClient.Desktop -c Release -r osx-arm64 --self-contained -p:PublishReadyToRun=true -o artifacts/prototype/osx-arm64

# Runner (private desktop, job object, load accounting)
dotnet build tools/Tools.slnx -c Release --artifacts-path artifacts/build/bench
$bench = 'artifacts/build/bench/bin/GitWorktreeClient.Bench/release/gwc-bench.exe'
$probe = 'artifacts/build/bench/bin/GitWorktreeClient.WpfProbe/release/GitWorktreeClient.WpfProbe.dll'
$proto = (Resolve-Path artifacts/prototype/win-x64/GitWorktreeClient.Desktop.exe).Path
$env:GWC_COMPOSITION = 'redirection'   # remove to measure default composition

# Windows, unpaired, per scenario: cold-first-diff | history-enter-return | tab-switch | file-select
& $bench run --target $proto --hook ($proto -replace '\.exe$','.dll') --scenario history-enter-return `
    --repo C:\dev\reference-repo --recent C:\dev\reference-repo --runs 10 --out artifacts/prototype/runs/win/history-enter-return

# Paired with R32 (interleaved A-B-B-A), per scenario: cold-launch | history | tabs | select-file
& $bench run --target artifacts\qa-fix-review\win-x64-r32\GitWorktreeClient.exe --hook $probe --label r32 `
    --target-b $proto --hook-b none --label-b avalonia --abba --scenario history `
    --repo C:\dev\reference-repo --recent C:\dev\reference-repo --runs 10 --out artifacts/prototype/runs/paired/history
./src/GitWorktreeClient.Desktop/Bench/Compare-Paired.ps1 artifacts/prototype/runs/paired/history

# Large diff (fixture outside the repository)
./src/GitWorktreeClient.Desktop/Bench/New-LargeFixture.ps1 -Path C:\temp\gwc-large-fixture
& $bench run --target $proto --hook ($proto -replace '\.exe$','.dll') --scenario large-diff-scroll `
    --repo C:\temp\gwc-large-fixture --recent C:\temp\gwc-large-fixture --runs 10 --out artifacts/prototype/runs/win/large-diff-scroll `
    --set file=big/Large.cs --set long_file=long/minified.js
./src/GitWorktreeClient.Desktop/Bench/Summarize-Frames.ps1 artifacts/prototype/runs/win/large-diff-scroll

# Linux (Docker, Xvfb, software rendering)
dotnet publish tools/GitWorktreeClient.Bench -c Release -r linux-x64 --self-contained -o artifacts/prototype/bench-linux --artifacts-path artifacts/build/bench-linux
Copy-Item src/GitWorktreeClient.Desktop/Bench/linux/run-xvfb.sh artifacts/prototype/linux-x64/
docker build -t gwc-proto-linux -f src/GitWorktreeClient.Desktop/Bench/linux/Dockerfile artifacts/prototype/linux-x64
./src/GitWorktreeClient.Desktop/Bench/linux/Run-LinuxSeries.ps1 -Repo C:\dev\reference-repo -Fixture C:\temp\gwc-large-fixture -Out artifacts/prototype/runs/final-linux
```

Without the runner, `src/GitWorktreeClient.Desktop/Bench/Run-PrivateDesktop.ps1` runs any scenario N times on its own private desktop and writes one trace per run.
