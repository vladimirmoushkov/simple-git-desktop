# Windows performance of Simple Git Desktop 1.0 RC1

The comparison uses the [0.34.3 ZIP](https://github.com/vladimirmoushkov/simple-git-desktop/releases/tag/v0.34.3)
and the installed [1.0 RC1 MSI](https://github.com/vladimirmoushkov/simple-git-desktop/releases/tag/v1.0.0-rc.1)
on one Windows PC. On 2026-12-13, 68 pairs of fresh processes ran on the generated repositories below.
These are measurements under background load. Results will vary with the hardware and checkout.

The display went to sleep during file selection. The median idle frame interval jumped from about 31 ms to 257 ms. We retained the first 18 complete file-selection pairs and excluded pairs 19–20, the refresh series and the interrupted large-diff series. This is a partial result. The launch tests on the large fixture show a small README edit. The 30,000-line rewrite is a separate task.

## Results at a glance

| Test | Passed | Missed | Criterion |
| --- | ---: | ---: | --- |
| Key timings | 10 | 1 | Median ≤ 0.75× and faster in ≥ 75% of paired rounds |
| Private memory | 8 | 0 | Median ≤ 0.60× at usable and end in every series |
| Other timings | 29 | 0 | Median ≤ 1.10× or absolute difference under 2 ms |

**Key timings outside the target**

- Select files, changes, `history.enter.first` went from 40.7 to 33.7 ms (0.828×, faster in 10/18 paired rounds).

In the file-selection scenario, launch was unusually slow in one RC1 run. Process creation alone took 5,530.8 ms and the window became usable at 5,715.6 ms. That run remains in the sample. With 18 pairs the p95 is the slowest launch.

## Method and load

- Windows x64 build 26300, 12th Gen Intel(R) Core(TM) i7-12700, 20 logical processors, 127.7 GB RAM, git version 2.46.2.windows.1. The runner used .NET 10.0.15.
- The medium fixture has 20,000 commits and 5,000 tracked paths. The large fixture has a million commits and 100,000 paths, including a 30,000-line rewrite. The changes fixture has 500 commits and about 3,000 files with staged, unstaged and untracked changes.
- A is 0.34.3 and B is RC1. Each series starts with a discarded warm-up pair. The measured order alternates A–B then B–A. Each launch starts a fresh process. Filesystem caches stay warm.
- Times use the runner's plain milestones. UI timings use the presented frame reported by the app. We exclude `@commit` and compare every shared milestone, including startup within each scenario.
- For repeated actions, the tables give the median and nearest-rank p95 over all samples. The wins column counts paired rounds where RC1 was faster, using each round's median for repeated actions. The p95 is the maximum for a ten-sample row. Ratios divide RC1 by 0.34.3. Lower is better. Verdicts use unrounded ratios.
- The runner flags a process when other work consumes more than 25% of CPU capacity. It flagged 136 of 136 processes. The table also shows median background CPU use for each build.

| Series | Pairs | 0.34.3 flagged | RC1 flagged | 0.34.3 load | RC1 load |
| --- | ---: | ---: | ---: | ---: | ---: |
| Cold launch, medium | 20 | 20 | 20 | 45.4% | 44.3% |
| Cold launch, large | 10 | 10 | 10 | 47.7% | 47.3% |
| History, medium | 20 | 20 | 20 | 42.7% | 48.6% |
| Select files, changes | 18 | 18 | 18 | 57.2% | 59.1% |

## Private memory

Median process private memory in MiB when the window is usable and at the end of the scenario.

| Series | Phase | 0.34.3 | RC1 | Ratio | Result |
| --- | --- | ---: | ---: | ---: | --- |
| Cold launch, medium | usable | 203.6 | 104.2 | 0.512× | Pass |
| Cold launch, medium | end | 232.6 | 105.6 | 0.454× | Pass |
| Cold launch, large | usable | 217.2 | 103.5 | 0.477× | Pass |
| Cold launch, large | end | 260.9 | 119.2 | 0.457× | Pass |
| History, medium | usable | 209.4 | 104.3 | 0.498× | Pass |
| History, medium | end | 239.5 | 108.5 | 0.453× | Pass |
| Select files, changes | usable | 198.4 | 105 | 0.529× | Pass |
| Select files, changes | end | 250.6 | 101.9 | 0.407× | Pass |

## Timings

All durations are in milliseconds. Bold names use the key timing criterion. Sample counts and p95
are given for 0.34.3 and RC1, in that order. Wins count paired rounds, including rows with repeated actions.

### Cold launch, medium

| Milestone | Samples | 0.34.3 | RC1 | Ratio | Wins | p95 | Result |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| `startup.diffDone` | 20 / 20 | 736.6 | 164.5 | 0.223× | 20/20 | 849.2 / 191.3 | Pass |
| **`startup.firstDiff`** | 20 / 20 | 736.6 | 164.5 | 0.223× | 20/20 | 849.2 / 191.3 | Pass |
| `startup.processCreated` | 20 / 20 | 2.7 | 3 | 1.111× | 4/20 | 3 / 9.1 | Pass |
| **`startup.usable`** | 20 / 20 | 755.4 | 155.6 | 0.206× | 20/20 | 855.1 / 183 | Pass |
| `startup.window` | 20 / 20 | 689.8 | 141.1 | 0.205× | 20/20 | 796 / 154.6 | Pass |

### Cold launch, large

| Milestone | Samples | 0.34.3 | RC1 | Ratio | Wins | p95 | Result |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| `startup.diffDone` | 10 / 10 | 1,025 | 451 | 0.440× | 10/10 | 1,472.6 / 504.6 | Pass |
| **`startup.firstDiff`** | 10 / 10 | 1,025 | 451 | 0.440× | 10/10 | 1,472.6 / 504.6 | Pass |
| `startup.processCreated` | 10 / 10 | 3.2 | 3.2 | 1.000× | 5/10 | 13.6 / 3.8 | Pass |
| **`startup.usable`** | 10 / 10 | 919.8 | 355 | 0.386× | 10/10 | 1,375.4 / 390 | Pass |
| `startup.window` | 10 / 10 | 881.2 | 172.1 | 0.195× | 10/10 | 1,343.1 / 197.1 | Pass |

### History, medium

| Milestone | Samples | 0.34.3 | RC1 | Ratio | Wins | p95 | Result |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| `history.enter.ack` | 20 / 20 | 14.1 | 3.9 | 0.277× | 20/20 | 22.2 / 6 | Pass |
| `history.enter.diff` | 20 / 20 | 108.1 | 22.8 | 0.211× | 20/20 | 134.7 / 48.9 | Pass |
| `history.enter.done` | 20 / 20 | 108.1 | 22.8 | 0.211× | 20/20 | 134.7 / 48.9 | Pass |
| `history.enter.file` | 20 / 20 | 105.3 | 17.2 | 0.163× | 20/20 | 123.1 / 23.5 | Pass |
| **`history.enter.first`** | 20 / 20 | 31.2 | 13 | 0.417× | 20/20 | 61.5 / 19.4 | Pass |
| `history.reenter.ack` | 20 / 20 | 6.4 | 4 | 0.625× | 16/20 | 11.9 / 6.4 | Pass |
| `history.reenter.done` | 20 / 20 | 30.4 | 6.3 | 0.207× | 19/20 | 31.1 / 11.9 | Pass |
| `history.reenter.first` | 20 / 20 | 6.4 | 4 | 0.625× | 16/20 | 11.9 / 6.4 | Pass |
| `history.toChanges.ack` | 20 / 20 | 31.4 | 3 | 0.096× | 20/20 | 32.8 / 5.6 | Pass |
| `history.toChanges.done` | 20 / 20 | 46 | 5 | 0.109× | 20/20 | 61.7 / 8.2 | Pass |
| `history.toChanges.first` | 20 / 20 | 31.4 | 3 | 0.096× | 20/20 | 32.8 / 5.6 | Pass |
| `startup.diffDone` | 20 / 20 | 713.4 | 173.6 | 0.243× | 20/20 | 879.1 / 261.4 | Pass |
| **`startup.firstDiff`** | 20 / 20 | 713.4 | 173.6 | 0.243× | 20/20 | 879 / 261.4 | Pass |
| `startup.processCreated` | 20 / 20 | 2.6 | 3.1 | 1.192× | 3/20 | 10.5 / 5.4 | Pass |
| **`startup.usable`** | 20 / 20 | 717.1 | 158.4 | 0.221× | 20/20 | 884.9 / 250.2 | Pass |
| `startup.window` | 20 / 20 | 660.2 | 139 | 0.211× | 20/20 | 803.5 / 231.8 | Pass |

### Select files, changes

| Milestone | Samples | 0.34.3 | RC1 | Ratio | Wins | p95 | Result |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| `changes.selectFile.ack` | 198 / 198 | 20 | 4.5 | 0.225× | 18/18 | 34.7 / 6.8 | Pass |
| `changes.selectFile.done` | 198 / 198 | 62.8 | 21 | 0.334× | 18/18 | 80 / 55.2 | Pass |
| **`changes.selectFile.first`** | 198 / 198 | 62.8 | 21 | 0.334× | 18/18 | 80 / 55.2 | Pass |
| `history.enter.ack` | 18 / 18 | 36.2 | 4.4 | 0.122× | 18/18 | 68.2 / 7.1 | Pass |
| `history.enter.done` | 18 / 18 | 178.3 | 33.7 | 0.189× | 18/18 | 278.2 / 156.3 | Pass |
| **`history.enter.first`** | 18 / 18 | 40.7 | 33.7 | 0.828× | 10/18 | 139.8 / 156.3 | **Miss** |
| `history.selectFile.ack` | 180 / 180 | 19.4 | 5 | 0.258× | 18/18 | 35.1 / 7.9 | Pass |
| `history.selectFile.done` | 180 / 180 | 19.4 | 15.8 | 0.814× | 16/18 | 35.4 / 23.3 | Pass |
| `history.selectFile.first` | 180 / 180 | 19.4 | 15.7 | 0.809× | 16/18 | 35.4 / 23.3 | Pass |
| `startup.diffDone` | 18 / 18 | 913.6 | 261.3 | 0.286× | 17/18 | 1,177 / 5,810 | Pass |
| **`startup.firstDiff`** | 18 / 18 | 913.6 | 261.3 | 0.286× | 17/18 | 1,177 / 5,810 | Pass |
| `startup.processCreated` | 18 / 18 | 3.4 | 4.1 | 1.206× | 5/18 | 19.7 / 5,530.8 | Pass |
| **`startup.usable`** | 18 / 18 | 917.4 | 165.3 | 0.180× | 17/18 | 1,180.8 / 5,715.6 | Pass |
| `startup.window` | 18 / 18 | 791.1 | 145.2 | 0.184× | 17/18 | 1,000.7 / 5,698.8 | Pass |

## Reproduce the comparison

Use a Windows machine with its display on. Close unrelated builds and other benchmarks. Start with fresh
output and fixture directories. The two targets are the extracted 0.34.3 ZIP and the installed RC1 MSI.
The [benchmark runner](../../tools/README.md) starts each process on a private desktop with throwaway settings.
The runner needs .NET 10. The packaged Rust app has no .NET dependency.

```powershell
dotnet build tools/Tools.slnx -c Release --artifacts-path artifacts/build/bench
$bench = "artifacts/build/bench/bin/SimpleGit.Bench/release/simplegit-bench.exe"
$A = "<0.34.3 folder>/SimpleGitDesktop.exe"
$B = "$env:LOCALAPPDATA/Programs/Simple Git Desktop/SimpleGitDesktop.exe"
$fx = "artifacts/fixtures"
$out = "artifacts/bench/rc1"
& $bench fixture --tier medium --out "$fx/medium"
& $bench fixture --tier large --out "$fx/large"
python -I tools/gpui/new_changes_fixture.py "$fx/changes"
$benchHome = [IO.Path]::GetFullPath("artifacts/bench/home")
New-Item -ItemType Directory -Path $benchHome | Out-Null
Copy-Item "$fx/changes/gitconfig" "$benchHome/.gitconfig"

foreach ($case in @(
    @("cold-medium", "cold-launch", "medium", 20),
    @("cold-large", "cold-launch", "large", 10),
    @("history-medium", "history", "medium", 20),
    @("select-changes", "select-file", "changes", 20),
    @("refresh-medium", "refresh", "medium", 20),
    @("largediff-large", "large-diff", "large", 10)
)) {
    $name, $scenario, $tier, $runs = $case
    $dir = "$out/$name"
    $logs = [IO.Path]::GetFullPath("$dir-logs")
    New-Item -ItemType Directory -Path $logs | Out-Null
    $options = @("run", "--target", $A, "--hook", "none", "--label", "avalonia-0.34.3",
        "--target-b", $B, "--hook-b", "none", "--label-b", "gpui", "--abba",
        "--scenario", $scenario, "--repo", "$fx/$tier/repo", "--timeout", 600,
        "--env", "HOME=$benchHome", "--env", "SIMPLE_GIT_DESKTOP_COMPOSITION=redirection",
        "--env", "SGD_LOG=$logs", "--max-load", 60, "--max-wait", 900)
    if ($scenario -eq "refresh") { $options += @("--set", "repeat=5") }
    & $bench @options --runs 1 --out "$dir-warmup"
    & $bench @options --runs $runs --out $dir
    & $bench analyze "$dir/A"
    & $bench analyze "$dir/B"
    & $bench compare "$dir/A/results.json" "$dir/B/results.json" --out "$dir/compare.md"
}
```

## Focused diff and staging measurements

These tests isolate two changes made during the Rust review. They compare Rust code paths within
development builds. They measure CPU work or Git operations separately from the frames above.

| Work | Earlier path | Indexed path |
| --- | ---: | ---: |
| 128 horizontal positions | 9,762.25 µs | 2.35 µs |
| 128 selection boundaries | 7,026.95 µs | 2.50 µs |
| Find a collapsed boundary across 60,000 context rows | 80.20 µs | Below timer resolution |

Run `cargo run --profile dev-opt -p sgd_workspace --example diff_timing`. The two algorithms run in
the same process in ten A–B–B–A blocks, with 20 samples of each. The long line contains 98,304 Unicode
scalars. The earlier path walks each prefix. The indexed path looks up a saved byte position for every
256 scalars, then walks the remainder. Document construction builds the indexes on a worker before timing.

| 4,096-line hunk in a disposable repository | Earlier Rust build | With worker preparation |
| --- | ---: | ---: |
| Pick a line, median | 19.5 µs | 15.0 µs |
| Dispatch the hunk, median | 198.5 µs | 59.0 µs |
| Git write and refresh, median | 258.14 ms | 251.73 ms |
| Git write and refresh, slowest | 306.24 ms | 330.67 ms |

The new build moves patch preparation off the UI thread. The dispatch time fell, while total times
varied and the slowest write took longer. The probe ran on `daf329d` and `77194c5` with the same timing
instrumentation. One warm-up block was discarded, then five A–B–B–A blocks yielded ten runs per build.
Run `cargo test -p sgd_workspace --profile dev-opt --test line_staging a_large_hunk_snapshots -- --nocapture`
to exercise the current path.

## Package size

On Windows x64 at `7186c43`, `cargo build -p sgd_app --profile dist --locked` produced a 195,346,944-byte
executable. Adding `--no-default-features` produced 192,099,328 bytes. Keeping the packaged self-checks
cost 3,247,616 bytes (3.10 MiB) before compression. They let the release tests exercise the downloaded app.

The executable SHA-256 values identify the builds used in every run.

| Version | SHA-256 |
| --- | --- |
| 0.34.3 | `088d9421cd2984babc5e7c2fe75fbe15503f132a3af832971866efb2d14abba3` |
| 1.0 RC1 | `bb07f02750173ae72a8ab5e85f8aeec7ca3f59c44af70b05fe5069252b70a088` |
