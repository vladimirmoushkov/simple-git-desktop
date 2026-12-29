# tools/nogit: the no-Git process gate

Proof tooling for the no-Git migration of the Rust edition (spec `planning/git-cli-independence.md`, section 4 step 4).
It answers one question about a build of the app: **does the process tree ever create a Git process (or look for
one that matters), when a checkout is opened?** It never runs Git itself, except `new-fixture.ps1`, which uses
real Git as the oracle to prepare fixtures before a measured run.

| File | What it is |
| --- | --- |
| `run-gate.ps1` | The gate. One command, prints `PASS` or `FAIL` with counts, keeps logs. Windows. |
| `run-controls.ps1` | The positive, grandchild, failed-launch and negative controls, and the table of what each detector sees. Windows. |
| `new-fixture.ps1` | Prepares disposable fixture repositories (`marker`, `marker-untracked`, `plain`, `linked`, `unborn`) with an expectation file. |
| `scan-launch-plans.ps1`, `scan-allow.txt`, `scan-fixture/` | The source scan: fails when a launch plan or argument list in `crates/` names Git. Cross-platform (`pwsh`). `-SelfTest` scans the planted launches of `scan-fixture/` (the positive control). |
| `scrub-logs.ps1` | Replaces the account name in evidence files with `%USERPROFILE%`. |
| `run-perf-checkpoint.ps1`, `lib/perf-edit-after-usable.ps1` | The G2 performance checkpoint: the built-in engine build against BUILD004, interleaved, medians and p90 (see "The performance checkpoint"). Windows. |
| `build-probe-tools.ps1` | Builds the control programs in `probe-tools/` (its own Cargo workspace, no dependencies). |
| `probe-tools/` | `git.exe` (the tripwire), `spawn-chain.exe` (starts `cmd.exe`/git/failing launches), `noop.exe`. |
| `lib/JobGate.cs`, `lib/Gate.ps1` | The Job-object launcher (C#, compiled by `Add-Type`) and the helper functions. |
| `linux/gate-linux.sh` | The Linux side: `strace -f -e trace=execve,execveat`, which also sees failed launches. |

## Run it (Windows)

```powershell
# 1. Build the control programs once (through the build slot on the maintainer's machine).
pwsh -NoProfile -File tools/nogit/build-probe-tools.ps1 -OutDir C:\x\probe-tools -SlotScript <cargo-slot.ps1>
# 2. Prepare a fixture (real Git, private configuration; the marker file goes BESIDE the checkout).
pwsh -NoProfile -File tools/nogit/new-fixture.ps1 -Kind marker -Out C:\x\fixtures\marker
# 3. The gate.
pwsh -NoProfile -File tools/nogit/run-gate.ps1 -App C:\x\simple-git-desktop.exe -Fixture C:\x\fixtures\marker -Scenario startup -ProbeTools C:\x\probe-tools
# 4. The controls (the baseline binary is the positive control; it launches Git at start-up).
pwsh -NoProfile -File tools/nogit/run-controls.ps1 -App C:\x\baseline\simple-git-desktop.exe -Fixture C:\x\fixtures\plain -ProbeTools C:\x\probe-tools
```

Scenarios: `startup` (the cold-launch trace scenario), `refresh`, `history`, `select-file` (longer trace scenarios: they run
the cold launch first and then keep the app up, so idle work has time to run), `selfcheck:<area>` (the headless
`--selfcheck --area <area>` of the executable), `version`. `settings` prints `NOT RUN` and exits 2: the Rust bench driver has
no Settings scenario (`crates/sgd_app/src/bench.rs` ports cold-launch, history, select-file, refresh and large-diff). Use
`selfcheck:settings` once the candidate has a Git-free fixture harness.

Default paths are relative to the repository (`artifacts/nogit/proof/probe-tools` and `.../gate`, both ignored by Git);
pass `-ProbeTools` and `-OutDir` to use others. The scenario `idle` is described under "The idle scenario".

Exit code: 0 for `GATE PASS`, 1 for `GATE FAIL`, 2 for "not run", 3 for `GATE PARTIAL`. Logs:
`<OutDir>\<stamp>-<scenario>\<lane>\` (`job-events.json`, `tripwire.log`, `trace.jsonl`, `stdout.txt`, `stderr.txt`) plus
`gate.txt` and `gate.json`. The two summary files have the account name replaced by `%USERPROFILE%`; run
`scrub-logs.ps1 -Path <OutDir>` to do the same to the per-lane logs.

A run of one lane (`-Lane absent`, `tripwire` or `seeded`) can only print `GATE PARTIAL` (exit 3), never `GATE PASS`: the
default `-Lane all` runs all three. A fixture without its `<fixture>.sgd-fixture.json` fails the run: the trace cannot be
checked without an expectation.

## What a run does

Each run has three lanes and all must pass.

* **absent** (Git absent): `PATH` without any folder that holds `git.exe`, `git.cmd` or `git.bat`, and, where a Git
  exists there, `ProgramFiles`, `ProgramW6432`, `ProgramFiles(x86)`, `LOCALAPPDATA` and `USERPROFILE` pointed at an empty
  folder, so that the baseline's own search list (`process::existing_executables`) finds nothing either. In this lane a Git
  launch fails (no process is created); see "What the detectors see".
* **tripwire** (Git present): a fake Git for Windows under the run folder (`fakegit\cmd\git.exe`, `git.cmd`,
  `mingw64\bin\git.exe`, `etc\gitconfig`) is prepended to the `PATH` of the launched program. The tripwire logs the
  command line, parent PID and time to `tripwire.log` and exits 1.
* **seeded** (Git only through the seeds): `PATH` has no Git (as in `absent`), and the tripwire is reachable only the
  other ways the app finds a Git: a saved `GitPath` in the private `settings.json`, `SIMPLE_GIT_DESKTOP_GIT`, a
  `git-locations-v1.json` beside the settings (an entry keyed like `locations.rs` keys it, naming the fake system
  configuration with the marker) and a `ProgramData` override whose `Git\config` is **harmless**: `%ProgramData%\Git\config` is the legitimate Windows system scope (contract section 4), a correct candidate reads and applies it, so a marker there would fail the right behaviour. The marker sits only where a correct candidate must never read: the PATH git's `etc\gitconfig`, the saved `GitPath`, `git-locations-v1.json` and `SIMPLE_GIT_DESKTOP_GIT`. Control A6 records what the
  baseline does with them: its start-up finds Git through `PATH` only (`Git::find`), so with no Git on `PATH` it starts nothing and
  the seeds are inert there (the saved `GitPath` is read and kept; it serves credential and SSH tool lookups). The lane
  exists for the candidate: a build that starts to follow a seed reaches the tripwire here. (The registry stays untouched: a launch of the real
  Git it points to is caught by the job; `GIT_EXEC_PATH` does not matter to the app.)

The program runs inside a Job object with an I/O completion port. `JOB_OBJECT_MSG_NEW_PROCESS` and `EXIT_PROCESS`
messages are read on a thread; for every new process the gate reads the image path and the command line
(`NtQueryInformationProcess`) and the parent PID. A process whose image cannot be read is recorded by PID and **fails**
the lane (it might have been Git). The job's own accounting (`TotalProcesses`) is compared with the number of messages; a
mismatch fails the run, so a process cannot be missed silently. The launch is `CreateProcessW` with
`CREATE_SUSPENDED`, assigned to the job before it runs, so not even the first instruction escapes. The app runs on a private
desktop (`CreateDesktop`), so nothing is shown and nothing is captured. `SIMPLE_GIT_DESKTOP_BENCH_TRACE` is set, which
also turns window reuse off (`crates/sgd_app/src/app.rs`: a traced launch never hands its arguments to a running copy
of the app; the gate never starts a second copy that could do that, and it checks the trace for the `window` event).

A lane FAILS when: a process whose image or command line is Git was created; the tripwire logged a line; a child's
image is unreadable; any other child exists (list the images you accept with `-AllowChild`); the job's two counters
disagree; the app timed out, exited non-zero or its trace has no window/usable/end event; or the marker check fails.

Isolation: settings go to a private `settings.json` (`SIMPLE_GIT_DESKTOP_SETTINGS_PATH`, absolute, update check off);
`HOME` and `GIT_CONFIG_GLOBAL` point at private empty files; every `GIT_*`, `GCM_*`, `SIMPLE_GIT_DESKTOP_*` and `SGD_*`
variable of the caller is removed first. `PATH` and the other overrides apply to the launched program only. The gate never
changes the machine's PATH, registry or Git installation.

### The marker (system configuration use)

libgit2's Windows start-up code (`sysdir.c`, `git_win32__find_system_dirs`) looks for `git.exe`/`git.cmd` on `PATH`,
trims `\cmd` or `\bin`, reads the `Git_is1` `InstallLocation` registry keys, and so adds `<root>\etc` as the system
configuration folder. That is a file and registry probe, not a launch, and neither the Job object nor the tripwire can see it
(no ETW without administrator rights). What can be proven is whether the result is **used**: `etc\gitconfig` of the fake
Git sets `core.excludesFile` to a list that hides `sgd-marker.tmp`. The `marker` fixture is a commit with ONE tracked
modification (`README.md`) and that one untracked file: **two** changes unless the system configuration is applied, **one**
if it is. The gate compares the traced change count (the `changes` event, see "Trace contract the gate needs") with the
fixture's `expectChangeCount`, and a fixture that sets `countRequired` fails when the trace has no count: a marker that
cannot be checked is a failure, never a silent pass. The older `marker-untracked` fixture (clean commit plus the untracked
file) works with today's driver through the "no changes" note.
`run-controls.ps1` proves the detector: A4 hands the baseline the same fake file as `GIT_CONFIG_SYSTEM`; it applies it and the
trace reports a clean checkout. A5 is the negative control, the same run without the fake file: the trace reports the dirty
checkout and the marker rules raise nothing (a run that passes the marker check). A7 and A8 (`-ConfigProbe`, the example
`crates/sgd_core/examples/config_probe.rs`, libgit2 only) prove the route the gate cannot see as a launch: with the fake Git
first on `PATH`, libgit2's own guess of the Windows system folder reads the fake `etc\gitconfig` and returns the marker value;
with no Git on `PATH` it does not. T1 to T5 run the trace analysis on
synthetic traces (count right, count too low, no count, idle too short, idle long enough).
(An earlier design used a CRLF file and `core.autocrlf`; it cannot work, because Git decides "modified" from the file
size recorded in the index before it converts line endings.)
In the `absent` lane the fake layout does not exist. The machine's real Git for Windows is reachable through the registry
key, which cannot be removed for a launched process, and its own system configuration (usually without `core.excludesFile`)
is not distinguishable by this marker: the absent lane proves "no launch", the tripwire lane proves "system configuration
not used".

**Deviation recorded on purpose:** the gate leaves `GIT_CONFIG_NOSYSTEM` unset for the launched app (AGENTS.md says to set
it for runs). Setting it would hide exactly what the marker checks. libgit2 ignores that variable anyway; Git (the oracle
that prepares the fixture) always runs with it set.

## What the detectors see

| Case | Job object (completion port) | Tripwire log | Program / app |
| --- | --- | --- | --- |
| A launch that succeeds | the new process: image, command line, parent | one line (Git-present lane) | its own result |
| A launch through a grandchild (hook, wrapper, `cmd.exe /c git`) | the whole chain, with parent PIDs | one line with the intermediate parent PID | its own result |
| A launch that FAILS (no `git` found, spawn error) | **nothing**: no process was created | **nothing** | only the program's own report or trace |
| No launch | nothing | nothing | normal |

The job object is honest about one blind spot: **a launch that never happened leaves no process, so it cannot be seen.**
What catches such an attempt: the **tripwire log of the Git-present run** (the same call reaches the tripwire there), the
**in-app attempt counter** of lane A's candidate (not in the baseline), and on Linux `strace` itself (it logs a failed `execve`).
File and registry lookups (a search of `PATH` folders for `git.exe`, the Git for Windows registry key) are not launches
and cannot be seen by this gate at all. They are covered by a source-level test (no production call of `Git::find`
or `existing_executables`) and by the in-app counter. The gate's verdict is therefore "no Git launched", not "Git was never looked for".

`run-controls.ps1` runs the controls and prints the table. Its last result is kept in the lane's report
(`artifacts/nogit/proof/report-wave1.md`).

## Trace contract the gate needs (for lane A's driver)

The gate relies on two things the bench driver (`crates/sgd_app/src/bench.rs`) writes; a build without them FAILS the marker
and idle checks on purpose (they never pass unchecked):

* `{"ev":"changes","count":<n>,"unstaged":<u>,"staged":<s>}` after `usable` (in `cold_first_diff`): the number of changed
  paths the workspace shows. The `marker` fixture expects 2.
* The trace option `idleSeconds` (`SIMPLE_GIT_DESKTOP_BENCH_OPTIONS`, a JSON object of strings, read with
  `sgd_trace::option`): `Driver::run` waits that many seconds after the scenario, before `end`.

### The idle scenario

`-Scenario idle` runs launch 1 with `idleSeconds=12`; the trace must show at least 10 s between `usable` and `end`, past the
1.5 s helper warm-up (`WARM_UP_DELAY`) and the 2 s tool discovery. It then runs launch 2, a plain start-up on the same
repository with the settings, home and cache files launch 1 left (`git-locations-v1.json`, `settings.json`), which is the
"reopen"; the app closes after each launch. Both launches are gated like any other (job, tripwire, marker, trace).

## What the gate cannot see

A launch made by another program with its own `PATH` and its own job never enters this job: neither the job nor the tripwire
sees it. The README of the first version said such a child "would show as other children"; that was wrong for these:

* COM / `DelegateExecute` `ShellExecute` (the Shell starts the target, not the app);
* `wt.exe` handing a new tab to a Windows Terminal that is already running (the tab's shell is a child of that terminal,
  which is how the history command's `git show` runs);
* services, WMI and Task Scheduler;
* MSIX activation (the package runs under the Store's own host).

The mitigation is `scan-launch-plans.ps1`: no launch plan or argument list in `crates/` may name Git. The scan reads every production file, skipping only the item that follows `#[cfg(test)]` or `#[test]` (brace-matched, aware of
strings and comments), and finds names in one literal (`"cmd /c git status"`, `"git --no-pager show"`) and launches whose argument is a
variable named for git. `-SelfTest` proves it on planted launches. It is a tripwire
for the code review, not a proof (a command built from pieces escapes it); `scan-allow.txt` is the inventory of what still
names Git and must be empty when the migration is complete. Run the scan together with the gate.

## Limits

* Idle work that starts late (the 1.5 s helper warm-up, the 2 s tool discovery) is not covered by `startup`, which ends
  shortly after the first diff. Use `idle`, which requires at least 10 s after `usable`.
* No Settings scenario exists in the driver (see above).
* Hooks, filters and signing programs launched by Git itself are grandchildren of a Git process; once no Git process exists
  they cannot occur. The gate cannot tell whether a native write ignored a hook it should have run: the write lanes need parity tests.
* The child list includes `conhost.exe` for console programs. The controls pass `-AllowChild conhost.exe`; the app has no
  console.
* `explorer.exe`, a terminal or an editor started by a menu command would show as other children: the scenarios do not
  trigger them.

## Linux and macOS (CI side, not wired into workflows yet)

**Linux:** `tools/nogit/linux/gate-linux.sh --app <exe> --fixture <dir> --scenario startup` runs the app under
`strace -f -e trace=execve,execveat` (a failed `execve` is logged with its error, so a launch that failed is caught too),
in a `real` lane and a `tripwire` lane (a shell script `git` first on `PATH`, also named by a saved `GitPath` and
`SIMPLE_GIT_DESKTOP_GIT`), prints `GATE PASS`/`GATE FAIL` (`GATE PARTIAL`, exit 3, for one lane) and keeps the logs. A lane also fails
on any exec that is not Git (the "other child" rule of the Windows gate; accept names with `--allow-exec`) and on a trace whose
`end` event carries no exit value or a non-zero one. A GitHub runner has
`strace` (`apt-get install strace` if not); inside a container it needs `--cap-add=SYS_PTRACE`. The app needs a display
or a software renderer: `--wrapper "xvfb-run -a"` and `SIMPLE_GIT_DESKTOP_RENDER=software`. `--controls` runs the shell
controls without an application. Linux has no libgit2 probe for Git, so there is no marker check. The script was only
checked against synthetic `strace` logs on the machine that wrote it (no Linux there); the lead should run `--controls` on a runner first.

**macOS:** a GitHub macOS runner has no `strace`, `dtruss` needs SIP off, and `eslogger exec` needs root plus Full Disk
Access that a hosted runner does not grant by default (unverified). What is possible without those:

1. The **tripwire**: a `git` shell script first on `PATH`, logging command line and parent PID, in a private folder. It
   catches every launch that resolves `git` through `PATH` (Git run from `/usr/bin/git`, the Xcode shim, comes first
   in the baseline's own search list, so the `tripwire` PATH alone does not catch an absolute-path launch). Add a second check:
   `sudo fs_usage -w -f exec` for the duration of the run (works as root on the hosted runner; output parsed for `git`),
   which also sees failed `exec` calls; treat its availability as something to prove on the real runner.
2. The in-app attempt counter of lane A's candidate (a counter that every call into the process-launch layer increments).
3. `/usr/bin/git` on macOS is the Xcode command-line-tools shim; do not rely on hiding it.

The gate script for macOS should be added by lane D in wave 4, with the workflow, once `fs_usage` and `eslogger` have been
tried on the real runner.

## Timing the comparison reads

`new-diff-fixture.ps1 -Out <folder>` makes a disposable checkout with 120 small files (about 80 lines), three commits and
every kind of change: 20 unstaged, 40 staged, 20 files that are both, 10 untracked. Two measures use it, both read-only
on the fixture:

- the backend: `cargo run --profile dev-opt -p sgd_core --example patch_timing -- <checkout> <kind> <path> --samples 30`
  (kinds `staged`, `unstaged`, `untracked`, `conflict`, `commit`; `--commit` and `--parent` for a commit) reads the same
  request cold and warm and prints the sample count, median, p95 and minimum; `--limit-kib N` sets the largest side the
  engine reads (the default is the app's, 4 MiB). Run it with `GIT_CONFIG_GLOBAL`, `GIT_CONFIG_NOSYSTEM=1` and `HOME` away from a real profile;
- the window: `simplegit-bench run --target <candidate> --target-b <BUILD004> --abba --scenario select-file --repo
  <checkout> --runs 10` (the bench's private desktop; see `tools/README.md`), the `changes.selectFile.first` milestone.

`SIMPLE_GIT_DESKTOP_COMPARISON_TIMINGS=<file>` adds one JSON line per comparison event (`docs/RUST.md`, "Comparison
reads without a Git program").

## The performance checkpoint

`run-perf-checkpoint.ps1` runs the candidate (the built-in engine build) and BUILD004 interleaved (A B B A A B B A, one
discarded warm-up round, at least 5 measured rounds) through the bench runner (`simplegit-bench`, `tools/README.md`) on its
private desktop, and prints and writes `perf-checkpoint.md` and `.json` with the median and p90 of each metric, the ratio
candidate / BUILD004 and the 50 ms target of the small diffs. Nothing is shown on the screen; HOME, the global Git
configuration and the settings are private; it never runs Git (BUILD004 runs its own).

```powershell
# the numbers that count: both builds from --release, a quiet machine (the runner waits until other load is below -MaxLoad)
pwsh -NoProfile -File tools/nogit/run-perf-checkpoint.ps1 -Candidate C:\x\release\simple-git-desktop.exe -Rounds 7
# the dry run (one round, no waiting): proves the script and the fixtures; the numbers do not count
pwsh -NoProfile -File tools/nogit/run-perf-checkpoint.ps1 -Candidate C:\x\simple-git-desktop.exe -DryRun [-Only status-5k,diff-staged]
```

BUILD004 is `artifacts\nogit\proof\baseline-bin\simple-git-desktop.exe` (lane B's `dev-opt` build of 5d1b7ff, version
`1.0.0-rc.1.build.4`; pass `-Baseline` for another). The fixtures are the generated ones of `artifacts\fixtures` (`changes`:
about 3,000 files, 12 unstaged and 2 staged changes; `medium`: 5,000 paths, 20,000 commits; `large`: 100,000 paths,
1,000,000 commits, 1.6 GB), made by `simplegit-bench fixture` and `tools/gpui/new_changes_fixture.py`; the script checks that they
exist and that 10 GB are free, and creates nothing outside `-Out` (default `artifacts\nogit\perf\<stamp>`).

| Series | Measures | Milestone |
| --- | --- | --- |
| `open-3k` | the app on a 3,000-file checkout to usable | `startup.usable` |
| `status-5k`, `status-100k` | the first status (applied and input accepted) | `startup.usable` |
| `refresh-edit-5k`, `refresh-edit-100k` | F5 after ONE edited file, and F5 with nothing changed | first and later `refresh` actions of the traces |
| `diff-unstaged` | a small diff (30-200 changed lines) from the unstaged list, target < 50 ms | `changes.selectFile.first` |
| `diff-staged` | the same from the staged list, target < 50 ms (candidate only) | `changes.selectStaged.first` |
| `history-20k`, `history-1m` | History's first commit row | `history.enter.first` |

The refresh series start a hidden helper (`lib/perf-edit-after-usable.ps1`, stopped by its PID and a stop file) that appends
one line to the first file of the fixture's `docs` folder after each run's `usable` and puts the file back, bytes and time,
after the run; the script compares the file's SHA-256 before and after, and reports a first F5 that did not see the edit (the
`done` event's `listsKept` is still true) as invalid. That is the only write to a fixture. `select-staged`
(`crates/sgd_app/src/bench.rs`, `staged_select`) clicks the staged list's files in turn (`--set stagedClicks=N`, default 6);
BUILD004's driver does not have it, so that series runs the candidate alone.

## Random writes and stopped writes (`random/`)

Two test tools for the writes of the engine (Linux; Git and, for the second, strace on `PATH`). Both drive the example
`one_write` of `sgd_core`, which does a write by the engine; `by_git.py` has the plain Git commands for the same write. They
work only in new repositories below the folder they are given:

```bash
cargo build -p sgd_core --profile dev-opt --locked --example one_write
# random small repositories, each written by the engine and by Git: 500 seeds from 1 on, in one of eight areas
python3 tools/nogit/random/compare_random.py <one_write> <scratch folder> near 500 1
# one write, stopped at each of its steps by an error and by a kill; with --locks, while another program holds a lock
python3 tools/nogit/random/stop_each_step.py <one_write> <scratch folder> --only merge,commit
```

A finding of the first is a line with `**`; the seeds that found something once always run again. `random/known.txt` lists the
scenes that differ from Git, how and why: a scene that is not in the list is a finding, and so is one of the list that
differs in another way or no longer. The second prints what it finds, to be judged by a person: a message that is not true
(`CLAIM`, `QUIET`), something lost (`LOST`), a repository that Git does not read (`BROKEN`), a file left behind (`LEFT`), a
result that is not Git's (`UNLIKE`), a step where the fault never came (`NOT HIT`).
