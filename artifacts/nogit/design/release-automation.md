# Release automation: design (approved), as built

2026-12-22, agent "cells". Built on branch `nogit/release` (worktree `D:\dev\sgd-wt\nogit-release`, from `nogit/main`
17b313e5). The changes made after the approval are in sections 3, 5 and 9.

## 1. The command

```
pwsh packaging/release.ps1 -Version 1.0.0-rc.2                      # dry run (the default): changes nothing
pwsh packaging/release.ps1 -Version 1.0.0-rc.2 -Run                 # local and waiting stages; stops at the first unapproved one
pwsh packaging/release.ps1 -Version 1.0.0-rc.2 -Run -ApprovePush    # ... and may push main
```

Approval switches: `-ApprovePush`, `-ApproveTag`, `-ApprovePrerelease`, `-ApproveLatest`, `-ApproveInstall`. Each covers
one stage only; there is no "approve all". `-Through <stage>` stops after a stage. The dry run prints, per stage: done or
not (from the state file and from what it can read), what it would do, the exact outward command, and the switch it needs.
It writes nothing and runs no build.

Exit code: 0 everything asked for is done; 2 stopped before a stage that needs a switch; 1 a stage failed. Every stop
prints the reason and the next step.

Run it in a checkout whose branch is `main`. `v<Version>` is the tag, `artifacts/release/v<Version>/` the folder
(ignored by Git).

## 2. Stages

| # | Stage | Kind | Done when | What it does |
| --- | --- | --- | --- | --- |
| 1 | preflight | local | all checks pass | section 3 |
| 2 | notes | local | `notes.md` exists | the CHANGELOG section `## <version> — <date>`. A file that is there is never overwritten (hand edits stay) |
| 3 | sweep-commits | local | no hit | section 5: `origin/main..HEAD` (diffs, messages, authors) and `notes.md` |
| 4 | push | OUTWARD `-ApprovePush` | remote `main` is the commit | `git push origin <commit>:refs/heads/main`, never `--force`; refused unless it is a fast-forward |
| 5 | ci | wait | every expected run for the commit succeeded | `CI` and `Rust` (`gh run list --commit`). A missing run is not a success |
| 6 | tag | OUTWARD `-ApproveTag` | remote tag is at the commit | `git tag -a`, `git push origin refs/tags/v<Version>`. A tag that exists elsewhere, local or remote: stop. Never moved, deleted or reused |
| 7 | packages | wait | the tag's `rust-packages.yml` run succeeded on the commit | polls; on failure prints the run's address |
| 8 | assemble | local | `files/` matches its `SHA256SUMS` | `publish-release.ps1` without `-Create` (downloads, checks, writes SHA256SUMS, puts the MSIX in `store/`) |
| 9 | sweep-packages | local | no hit | section 5: every file of `files/` and `store/`, unpacked, and `notes.md` again |
| 10 | prerelease | OUTWARD `-ApprovePrerelease` | a pre-release of the tag has exactly the nine files | `publish-release.ps1 -Create`. A release that exists with other assets: stop. Never deleted or edited |
| 11 | smoke | wait | the release smoke test of the tag succeeded | the `release-smoke.yml` run started by `published`; it is not re-dispatched |
| 12 | latest | OUTWARD `-ApproveLatest` | the release is the latest | `gh release edit --prerelease=false --latest` |
| 13 | store | local | the MSIX is in the put-aside folder | copy to `-StoreDirectory` (default `artifacts/release/v<Version>/store`), print its path and SHA-256. The owner submits it |
| 14 | install | THIS PC `-ApproveInstall` | the installed files equal the released ones | section 4 |
| 15 | verify-installed | local | the installed app starts no Git | section 4 |

A waiting stage polls every 60 s with a limit (CI and packages 90 min, smoke 60 min). At the limit it stops (exit 1);
running the command again goes on waiting.

## 3. Preflight

All checks run and all failures are listed, not only the first.

- Branch `main`, no uncommitted change to a tracked file (untracked files are listed and do not fail: the push names a
  commit), `origin/main` is an ancestor of HEAD.
- LF: `git ls-files --eol` shows no `i/crlf` or `i/mixed` file. (The packages are built by CI from the tag, so the
  working copy's line endings do not reach them.)
- `Cargo.toml` `[workspace.package] version` equals `-Version`; `CHANGELOG.md` has `## <version> — <date>` and no text
  under `## Unreleased`.
- The tag `v<version>` does not exist, or is at HEAD (resume).
- Licences: `python tools/gpui/licences.py check`.
- **Suites and self-checks** for exactly HEAD: `artifacts/nogit/suites/records/<commit>.txt` with `commit=<HEAD>`,
  `suites=passed`, `selfchecks=passed`. `night-suites.sh` writes it only when every step passed on one unchanged commit
  (flaky steps are named in it; preflight prints them and needs `-AcceptFlaky` with exactly those names). So `main` must
  be fast-forwarded to the tested commit; a new merge commit needs a new night.
- **Exception** (both records): a record of an earlier commit counts when everything since changes only `CHANGELOG.md`
  and files under `docs/`, and no `include!`, `include_str!`, `include_bytes!` or build script of the tree compiles one
  of those in. It is printed with the files. A version change is not covered.
- **Final benchmarks** for exactly HEAD: `artifacts/nogit/suites/records/bench-<commit>.txt` (`commit=`, then one
  `cell<TAB>ratio` line each). Every cell listed in `packaging/release-cells.txt` must be there, every ratio at most
  1.00. No override switch.
- The record is made from the runner's logs: `release.ps1 -Version <v> -RecordBenchmarks <log folder>`. It reads the
  `EVIDENCE|...ratio=` lines and refuses a line marked "functional run", a run of fewer than 9 pairs, or a cell that
  appears twice with different builds. The runner must state the commit it built from in the folder (`commit.txt`).
- Tools present: gh (`<GH_CONFIG_DIR>\bin\gh.exe`, `gh auth status` succeeds), PowerShell 7.4, the privacy pattern
  file, and the probe tools of `tools/nogit` (built through the build slot if missing; only with `-Run`).

Consequence for the calendar: the version and changelog commit comes first, then the night of suites and benchmarks on
that commit, then the release.

## 4. Install and the no-Git check (this PC)

- The MSI is the released one (`files/`, its SHA-256 checked against `SHA256SUMS` and the release's asset).
- A running `SimpleGitDesktop` process (any): stop, name the PID, ask the owner to close it. Checked again right before
  `msiexec`. The script never closes it.
- `msiexec /i <msi> /qn /norestart MSIRESTARTMANAGERCONTROL=Disable /l*v <log>`. Without the last property a quiet
  install may let Windows Installer's Restart Manager close a running app. Exit 3010: report that a restart is pending.
- Installed check: every file of the released zip is in `%LOCALAPPDATA%\Programs\Simple Git Desktop` byte for byte, and
  `--version` prints the version.
- No Git, static: `tools/nogit/check-binary-has-no-git-runner.sh` on the installed executable.
- No Git, running: `tools/nogit/run-gate.ps1 -App <installed exe>` for `startup`, `refresh`, `history`, `select-file` and
  `selfcheck:shell`, on disposable fixtures (`new-fixture.ps1`), private desktop, private settings. Every one must say
  `GATE PASS` (`PARTIAL` or `NOT RUN` fail).

## 5. Privacy sweep

- Patterns: the local `artifacts/handoff/privacy-pattern.txt` (Git for Windows' `grep`, the pattern passed in a file),
  GitHub tokens, a user folder (`C:\Users\<name>`, `/Users/<name>`, `/home/<name>`), an e-mail address. Reserved names
  are no hit (`example.com`, `.invalid`, `.example`, `.test`), nor SSH algorithm names, CI's folders and the made-up
  users of the tests. A missing pattern file fails the stage. Places are reported, never the matched text.
- Commits: the messages and the **added** lines only (`log -p --diff-merges=remerge`); what a commit removes or shows as
  context is public already or was added by an earlier commit of the range. The author and committer are not searched
  (the repository's identity): their addresses must be no-reply or reserved ones. Addresses and user folders are not
  looked for in `third_party` and `licenses`.
- **New: accepted public text.** The owner's name is in the private pattern and also public (copyright line, GitHub
  address). `artifacts/handoff/privacy-accepted.txt` (local, ignored; one regular expression a line) removes such text
  before the private search; the project's own `github.com/<owner>/<repo>`, taken from the remote, is accepted without
  it. Without the file, the sweep stops on such a line. This is new since the approval: please confirm it.
- Packages: zip, tar.gz, deb, rpm and Arch package unpacked with `tar.exe`, the MSIX with .NET's zip, the MSI with
  `msiexec /a`. Each unpacked file is searched as it is and with NUL bytes removed. Of the packages themselves only the
  first and last 64 KiB are searched (headers and names; a short word turns up by chance in compressed bytes).
- The DMG is not unpacked: the Mac job is to check that its app is the zip's (`release-dmg-step.patch`, for core's
  workflow file).

## 6. State and resume

`artifacts/release/v<version>/state.json`: version, commit, and per stage: when it finished, what proves it (run ids,
addresses, SHA-256 sums), and whether an approval switch was given.

- A stage in the state file is checked against the world (cheaply) and skipped. If the world disagrees (tag moved,
  release gone), stop.
- A crash between an action and the write of the state: before acting, each outward stage looks at the world and adopts
  a result that is exactly right (tag at the commit, release with the right files), and stops at anything else.
- The commit is fixed at preflight. A HEAD that moved stops the run. `-Restart` sets the old state aside, only while
  nothing outward has happened; afterwards a new version is needed.
- No outward action is retried by the script. Waiting is repeated; push, tag, create and edit are not.
- The token is never read: gh gets `GH_CONFIG_DIR` (default: a folder of the owner's,
  overridable), the push uses `-c credential.helper= -c "credential.helper=!<gh> auth git-credential"`. No
  `gh auth token`, `logout` or `login`.

## 7. Changes to publish-release.ps1 and the docs

- `-Reuse`: a release folder that is complete and matches its `SHA256SUMS` is used, instead of "is not empty".
- `-GhPath` (default: `gh` on the path), so the fake can stand in.
- `docs/PACKAGING.md`, "Publishing a release": the command, the stages, what the owner still does by hand (Partner
  Center; closing the app).

## 8. Tests (`packaging/test-release.ps1`)

Plain PowerShell 7, no new module. Everything in one disposable folder under `%TEMP%`: a generated repository with a
`Cargo.toml` and `CHANGELOG.md`, a local bare repository as `origin`, a private Git configuration, a fake gh
(`-GhPath`; it keeps runs and releases in a JSON file and logs each call), a fake msiexec and gate, fake records.

- Every stage: dry run, success, failure (stops with the reason, state not advanced), resume from there, and a second
  run that makes no further outward call.
- Refusals: tag elsewhere, release with other assets, non-fast-forward, dirty tree, missing or above-1.00 benchmark
  cell, record of another commit, running app, privacy hit (planted in a commit and inside a package), no switch.
- The fake fails the test if `auth token`, `release delete`, `--force` or a tag deletion is ever asked for.
- Guard: when any tool is overridden, `release.ps1` refuses a remote that is not a local folder under `%TEMP%`. So a
  test cannot reach GitHub.

## 9. Decisions (coordinator, 2026-12-22)

1. `latest` is the same stage for every version, opt-in by `-ApproveLatest`.
2. Records must be of the release commit, with the docs and changelog exception of section 3.
3. `test-release.ps1` and `release-cells.txt` are mine too.
4. The DMG is checked on the Mac runner against the zip (the patch above).
5. `release-cells.txt` is written with the cells planned so far and marked not final; preflight fails until it is.
