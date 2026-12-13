# Windows performance of Simple Git Desktop 1.0 RC1

The Rust review measured the effect of indexing long lines and preparing patches in the background.
The table for staged hunks includes the time spent waiting for Git. The six-series comparison between
the installed RC1 and 0.34.3 is **pending**. It needs an awake display because GPUI presents frames
much less frequently when the display sleeps.

Tests ran on Windows x64 build 26300 with an Intel Core i7-12700, 20 logical processors,
127.7 GB of RAM and Git 2.46.2.windows.1.

## Focused diff and staging measurements

These tests isolate two changes made during the Rust review. They compare Rust code paths within
development builds. They measure CPU work or Git operations separately from the full desktop workload.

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

## Earlier desktop measurements

The following data comes from the **December 10 prototype**, before the line-staging and UI changes.
The runner marked 170 out of 180 processes as disturbed by other work. Each number is the median
of the recorded samples on the same PC. The prototype series omitted the large-diff scenario.

| Scenario | Action | Pairs | 0.34.3 | Rust prototype |
| --- | --- | ---: | ---: | ---: |
| Cold launch, medium | Usable | 20 | 1,492.9 ms | 429.2 ms |
| Cold launch, medium | First diff | 20 | 1,489.8 ms | 447 ms |
| Cold launch, medium | Private memory at usable | 20 | 173 MB | 90.7 MB |
| Cold launch, large | Usable | 10 | 1,276 ms | 435.7 ms |
| Cold launch, large | First diff | 10 | 1,435.7 ms | 558.2 ms |
| History, medium | First row | 20 | 61.6 ms | 15 ms |
| Select files, changes | First diff rows | 20 | 53.6 ms | 18.8 ms |
| Refresh, medium | Refresh complete | 20 | 104 ms | 76 ms |

## Protocol for the installed builds

Each round pairs two fresh processes. The order alternates A–B then B–A, following a discarded warm-up pair.
The medium fixture has 20,000 commits and 5,000 tracked paths. The large fixture has one million commits
and 100,000 paths, including a 30,000-line rewrite. The changes fixture has about 3,000 files, 500 commits,
staged and unstaged modifications and one untracked file.

Use the presented times in the plain milestones. Exclude `@commit`. Compare each series separately.
For repeated actions, use all samples for the median and each round's median for paired wins.
The runner flags a process as disturbed when other activity consumes more than 25% of CPU capacity.

| Measurement | Target |
| --- | --- |
| `startup.usable`, `startup.firstDiff`, `history.enter.first`, `changes.selectFile.first`, `largeDiff.select.first`, `refresh.done` | Median ≤ 0.75× the baseline and faster in at least 75% of paired rounds |
| Private memory when usable and at the end of each series | Median ≤ 0.60× the baseline |
| Other shared timings | Median ≤ 1.10× the baseline or absolute difference under 2 ms |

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

The executable SHA-256 values identify the builds for this comparison.

| Version | SHA-256 |
| --- | --- |
| 0.34.3 | `088d9421cd2984babc5e7c2fe75fbe15503f132a3af832971866efb2d14abba3` |
| 1.0 RC1 | `bb07f02750173ae72a8ab5e85f8aeec7ca3f59c44af70b05fe5069252b70a088` |
