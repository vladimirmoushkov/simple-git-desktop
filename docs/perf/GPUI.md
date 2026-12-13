# Windows performance of Simple Git Desktop 1.0 RC1

The [homepage](../../README.md#performance) uses the **hosted comparison**. Each row compares
released applications on the same VM. A [six-series check](#six-series-release-comparison) repeats the comparison between RC1 and 0.34.3 on one VM.
The [local PC test](#local-comparison) covers the installed app under heavier background load.

## Hosted comparison

[Windows run, 13 December 2026](https://github.com/vladimirmoushkov/simple-git-desktop/actions/runs/49129710140)
· [Individual samples](desktop-rc1.csv) · [Driver and instructions](../../tools/desktop-comparison/README.md)

The clients were [1.0 RC1](https://github.com/vladimirmoushkov/simple-git-desktop/releases/tag/v1.0.0-rc.1),
[0.34.3](https://github.com/vladimirmoushkov/simple-git-desktop/releases/tag/v0.34.3)
and [GitHub Desktop 3.7.1](https://github.com/desktop/desktop/releases/tag/release-3.7.1).
The workflow verified each Windows x64 download against its SHA-256 digest before extraction.
The Simple Git Desktop builds ran from their portable ZIPs. GitHub Desktop ran from its full release package.

### Medians and tail latency

Each cell gives **median / p95** in milliseconds, except memory in MiB. Lower is better.
Sample counts are per application. The last column counts rounds in which RC1 took less time or
used less memory than 0.34.3 and GitHub Desktop, respectively. All comparisons have twelve rounds.

| Fixture | Measurement | Samples | RC1 | 0.34.3 | GitHub Desktop | RC1 wins |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 20,000 commits | Launch to first diff | 12 | 150.1 / 161.3 | 651.7 / 682.8 | 1,539.3 / 1,564.1 | 12 / 12 |
| 20,000 commits | First History row | 12 | 14.7 / 20.1 | 41.4 / 49.6 | 57.2 / 60.8 | 12 / 12 |
| 20,000 commits | Private memory | 12 | 53.7 / 54.6 | 134.1 / 135.2 | 382.9 / 386.4 | 12 / 12 |
| Changed files | Launch to first diff | 12 | 215.6 / 285.3 | 660.1 / 793.9 | 1,624.3 / 1,916.7 | 12 / 12 |
| Changed files | Select file | 132 | 14.0 / 38.8 | 43.4 / 57.9 | 146.7 / 167.7 | 12 / 12 |
| Changed files | Private memory | 12 | 52.6 / 53.3 | 116.9 / 117.9 | 403.0 / 405.0 | 12 / 12 |
| 1 million commits | Launch to first diff | 12 | 293.2 / 368.0 | 680.4 / 767.3 | 2,363.4 / 2,552.9 | 12 / 12 |
| 1 million commits | First History row | 12 | 17.4 / 24.1 | 41.3 / 51.0 | 56.8 / 94.0 | 12 / 12 |
| 1 million commits | First rows of rewrite | 12 | 114.5 / 138.0 | 155.7 / 184.3 | 601.1 / 704.6 | 12 / 12 |
| 1 million commits | Private memory | 12 | 67.8 / 68.8 | 164.9 / 166.7 | 382.2 / 388.9 | 12 / 12 |
| Refresh | Refresh complete | 60 | 33.6 / 47.7 | 35.3 / 43.1 | — | 8 / — |

The largest delay in opening the first diff came on the million-commit repository. Launching RC1
there took 293.2 ms to show the README edit. Opening the separate rewrite once History was open
took 114.5 ms. Those are different actions.

**Refresh missed the target.** The median fell from 35.3 ms to 33.6 ms, a 5% improvement. RC1 was
quicker in eight of twelve rounds, below the target of 25% less time and at least nine wins.
Its p95 was higher. We did not time a GitHub Desktop equivalent of F5. The other reported key
timings met both criteria against 0.34.3. See the local comparison for memory at usable and end.

### How to interpret the numbers

- Each fixture ran on its own four-logical-processor Windows Server 2025 virtual machine. The medium
  and changed-file jobs used AMD EPYC 9V74 processors. The large job used an AMD EPYC 9V45.
  The runner had Git 2.56.1.windows.2. GitHub Desktop used its bundled Git.
- For each fixture the driver discarded one warm-up per application and measured twelve rounds.
  The three apps rotated through every order twice. The separate two-app refresh test alternated
  which one ran first. All 132 measured processes or process groups completed normally.
- All applications ran in split view on private desktops at each app's initial window size, with
  generated repositories, signed-out profiles and warm filesystem caches. No actual user repositories,
  credentials, remote fetches or service response times enter the measurements.
- The timer starts before launching each process. GitHub Desktop reopens the fixture saved in its
  test profile. The Simple Git Desktop clients receive the fixture path on launch. Both launch tests
  on the scale fixtures show a small README edit. The changed-file test selects the same eleven
  tracked files in each round. The rewrite selects the same History commit in all three clients.
- Simple Git Desktop's own events mark the frame containing the first diff rows or first commit.
  GitHub Desktop's observer watches the rendered document for new content and records a task
  queued from the next animation frame. A mouse press starts the interaction timer. The observer
  attached before the initial rows appeared in every measured trial. No large-file prompt intervened.
  The observer and its local connection add overhead. These signals estimate first visible content,
  with no direct measurement of physical display latency or time to finish every background task.
- Memory is private committed memory for the app, sampled 500–552 ms after initial rows. It includes
  four GitHub Desktop processes and one process for each Simple Git Desktop build. It excludes Git
  child processes. This sample differs from the local test's usable and end measurements.
- Median and nearest-rank p95 use all samples. For twelve samples p95 equals the maximum.
  The driver took eleven file selections and five refreshes per round. Each repeated action
  contributes to the table. Wins compare the per-round medians. Percentages use unrounded values.

### Reproduce the hosted comparison

Run [Desktop benchmarks](https://github.com/vladimirmoushkov/simple-git-desktop/actions/workflows/desktop-bench.yml)
with the default **all** input. The [measured revision](https://github.com/vladimirmoushkov/simple-git-desktop/tree/73b46f40e52290b15805b4ff6656f8bea55173e5/tools/desktop-comparison)
contains the package hashes, private-desktop launcher and measurement code. The workflow retains
the timing artifacts for 14 days. The [CSV](desktop-rc1.csv) preserves the measurements, launch
order, background CPU estimates and intermediate GitHub Desktop timestamps.

## Six-series release comparison

A [separate Windows run](https://github.com/vladimirmoushkov/simple-git-desktop/actions/runs/49138774987)
compared the same RC1 and 0.34.3 binaries on one Windows Server 2025 VM with four logical processors
(Intel Xeon Platinum 8573C), 16 GB of RAM and Git 2.56.1.windows.2. The executable hashes match the local
builds listed below. All 100 pairs completed. Every RC1 run recorded an idle frame interval median
between 15.78 and 31.54 ms. Run [Desktop benchmarks](https://github.com/vladimirmoushkov/simple-git-desktop/actions/workflows/desktop-bench.yml)
with **release** to repeat the six scenarios in order. The [driver](../../tools/desktop-comparison/release.py)
uses one warm-up pair per series and alternates launch order. This run measures the original RC1,
before the first maintenance build.

**The results varied by machine.** Launch and private memory improved in both hosted tests.
On this VM RC1 took longer to refresh and show the large rewrite than 0.34.3. The 5,000-file
commit also took longer to open. Keep these observations separate from the three-client table above.
The app versions stayed fixed, but the runner hardware, load and run order differed.

The local criteria below apply here too. RC1 passed 15 of 18 key timings, all 12 memory comparisons
and 55 of 57 other timings. The table shows all key timings and every other miss. Times are medians
in milliseconds. Wins count paired rounds with a lower median for RC1.

| Series | Event | 0.34.3 | RC1 | Wins | Result |
| --- | --- | ---: | ---: | ---: | --- |
| Medium launch | `startup.firstDiff` | 730.1 | 173.95 | 20/20 | Pass |
| Medium launch | `startup.usable` | 735.6 | 160.5 | 20/20 | Pass |
| Large launch | `startup.firstDiff` | 837.75 | 376.35 | 10/10 | Pass |
| Large launch | `startup.usable` | 791.7 | 281.25 | 10/10 | Pass |
| History | `history.enter.first` | 48.2 | 17.9 | 18/20 | Pass |
| History | `startup.firstDiff` | 714.5 | 169.9 | 20/20 | Pass |
| History | `startup.usable` | 722.25 | 158.55 | 20/20 | Pass |
| File selection | `changes.selectFile.first` | 41.25 | 16.8 | 20/20 | Pass |
| File selection | `history.enter.first` | 35.35 | 31.55 | 9/20 | **Miss** |
| File selection | `startup.firstDiff` | 739.95 | 245.85 | 20/20 | Pass |
| File selection | `startup.usable` | 746.5 | 131.55 | 20/20 | Pass |
| Refresh | `refresh.done` | 41.8 | 47.8 | 0/20 | **Miss** |
| Refresh | `startup.firstDiff` | 725.85 | 171.4 | 20/20 | Pass |
| Refresh | `startup.usable` | 731.35 | 159.6 | 20/20 | Pass |
| Large diff | `history.enter.first` | 50.55 | 18.65 | 10/10 | Pass |
| Large diff | `largeDiff.select.first` | 145.45 | 185.1 | 1/10 | **Miss** |
| Large diff | `startup.firstDiff` | 850.95 | 378.15 | 10/10 | Pass |
| Large diff | `startup.usable` | 804.05 | 282.9 | 10/10 | Pass |
| Large diff | `wideCommit.select.done` | 395.65 | 454.95 | 1/10 | **Miss** |
| Large diff | `wideCommit.select.first` | 395.65 | 454.95 | 1/10 | **Miss** |

Median private memory in MiB at usable and end, followed by median background CPU use during each build's runs.

| Series | 0.34.3 usable / end | RC1 usable / end | CPU, 0.34.3 / RC1 |
| --- | ---: | ---: | ---: |
| Medium launch | 119.9 / 145.8 | 51 / 50.3 | 5.1% / 5.7% |
| Large launch | 124 / 181.5 | 57 / 64.6 | 3.6% / 5.5% |
| History | 120.4 / 160.7 | 51.2 / 52.7 | 3.8% / 4.8% |
| File selection | 110.9 / 192.4 | 47.8 / 51.1 | 3.3% / 4.3% |
| Refresh | 121.7 / 155.4 | 51.2 / 48.2 | 3.0% / 4.3% |
| Large diff | 124.5 / 319.7 | 57.8 / 131 | 3.2% / 6.5% |

## Local comparison

The comparison uses the [0.34.3 ZIP](https://github.com/vladimirmoushkov/simple-git-desktop/releases/tag/v0.34.3)
and the installed [1.0 RC1 MSI](https://github.com/vladimirmoushkov/simple-git-desktop/releases/tag/v1.0.0-rc.1)
on one Windows PC. On 2026-12-13, 68 pairs of fresh processes ran on the generated repositories below.
These are measurements under background load. Results will vary with the hardware and checkout.

The display went to sleep during file selection. The median idle frame interval jumped from about
31 ms to 257 ms. We retained the first 18 complete file-selection pairs and excluded pairs 19–20,
the refresh series and the interrupted large-diff series. The hosted comparison above covers the
rewrite and refresh separately. The two tables use different machines and sample sizes.

### Local results at a glance

| Test | Passed | Missed | Criterion |
| --- | ---: | ---: | --- |
| Key timings | 10 | 1 | Median ≤ 0.75× and faster in ≥ 75% of paired rounds |
| Private memory | 8 | 0 | Median ≤ 0.60× at usable and end in every series |
| Other timings | 29 | 0 | Median ≤ 1.10× or absolute difference under 2 ms |

**Key timings outside the target**

- After switching files, `history.enter.first` went from 40.7 to 33.7 ms (0.828×, faster in 10/18 paired rounds).

In the file-selection scenario, launch was unusually slow in one RC1 run. Process creation alone took 5,530.8 ms and the window became usable at 5,715.6 ms. That run remains in the sample. With 18 pairs the p95 is the slowest launch.

### Local method and load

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

### Local private memory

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

### Local timings

All durations are in milliseconds. Bold names use the key timing criterion. Sample counts and p95
are given for 0.34.3 and RC1, in that order. Wins count paired rounds, including rows with repeated actions.

#### Cold launch, medium

| Milestone | Samples | 0.34.3 | RC1 | Ratio | Wins | p95 | Result |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| `startup.diffDone` | 20 / 20 | 736.6 | 164.5 | 0.223× | 20/20 | 849.2 / 191.3 | Pass |
| **`startup.firstDiff`** | 20 / 20 | 736.6 | 164.5 | 0.223× | 20/20 | 849.2 / 191.3 | Pass |
| `startup.processCreated` | 20 / 20 | 2.7 | 3 | 1.111× | 4/20 | 3 / 9.1 | Pass |
| **`startup.usable`** | 20 / 20 | 755.4 | 155.6 | 0.206× | 20/20 | 855.1 / 183 | Pass |
| `startup.window` | 20 / 20 | 689.8 | 141.1 | 0.205× | 20/20 | 796 / 154.6 | Pass |

#### Cold launch, large

| Milestone | Samples | 0.34.3 | RC1 | Ratio | Wins | p95 | Result |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| `startup.diffDone` | 10 / 10 | 1,025 | 451 | 0.440× | 10/10 | 1,472.6 / 504.6 | Pass |
| **`startup.firstDiff`** | 10 / 10 | 1,025 | 451 | 0.440× | 10/10 | 1,472.6 / 504.6 | Pass |
| `startup.processCreated` | 10 / 10 | 3.2 | 3.2 | 1.000× | 5/10 | 13.6 / 3.8 | Pass |
| **`startup.usable`** | 10 / 10 | 919.8 | 355 | 0.386× | 10/10 | 1,375.4 / 390 | Pass |
| `startup.window` | 10 / 10 | 881.2 | 172.1 | 0.195× | 10/10 | 1,343.1 / 197.1 | Pass |

#### History, medium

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

#### Select files, changes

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

## Reproduce the local comparison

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
