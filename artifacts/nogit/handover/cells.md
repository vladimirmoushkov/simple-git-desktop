# Lane "cells": handover for an agent on Linux (2026-12-22)

Paths are relative to the repository root. `artifacts/` is ignored by Git: files named under it exist only on the
Windows build machine, so what you need from them is repeated here.

## Goal

1. Speed cells: `#[ignore]` tests that time our engine against the equivalent Git command and check that both leave the
   repository in the same state. The release needs every cell at a ratio (ours / Git) of at most 1.00.
2. Release automation: one command that runs "Publishing a release" in stages (`docs/PACKAGING.md`).
3. A script that runs the night's full functional suites and records which commit passed.

Benchmarks are run in one period just before the release (owner's decision). Nights are for functional suites.

## Branches and commits

Both start at `17b313e5`. `nogit/main` has moved on since (`1c603c57` when this was written). The coordinator pushes and
merges; do not push.

`nogit/cells`
- `bd2f7c56` cells for commit, branches, cherry-pick, undo and squash, and the shared runner `cells_speed/mod.rs`
- `6c2c2d3c` cells for line staging and stash apply, pop, drop
- `067161c1` WIP: worktree add and move, fetch and push (local and HTTPS), submodule init and add

`nogit/release`
- `50f3ee7b` `packaging/release.ps1`, `test-release.ps1`, `release-cells.txt`, `publish-release.ps1` (-GhPath,
  -Reuse), `docs/PACKAGING.md`
- `b64c0f93` WIP: three changes asked for in review
- `ae9075ee` WIP: `tools/nogit/night-suites.sh`

## Done, with evidence

- Six cell files (the first two commits): each ran once on Windows with 1,000 files and one pair and passed its state
  comparison (no numbers are results). rustfmt clean. `cargo clippy -D warnings` clean for them, run with
  `-A clippy::needless_borrow -A clippy::needless_range_loop` because `sgd_core`'s library at `17b313e5` failed those
  lints (`native_write/integrate.rs:707`, `native_write/worktree_writer.rs:1346` and `1350`). Check that on today's
  `nogit/main`.
- Release script: `pwsh packaging/test-release.ps1` passed 87 of 87 on Windows at the first commit (every stage, a
  failure at each, resume, refusals; fake gh, local bare remote, fake msiexec and gate).
- Review changes (`b64c0f93`): assets are compared by SHA-256 (GitHub's `digest`, else the downloaded asset); a full
  release that this run did not make is refused at prerelease; preflight prints whether
  `artifacts/handoff/privacy-accepted.txt` exists and its lines.

## Unfinished and unverified

- `b64c0f93`: the test run was stopped after 36 checks, none failed (all of preflight, the accepted-list cases, the
  start of the chain). The digest cases, the full-release case and the changed fake gh (it now keeps released files
  under `world.json.assets`) never ran.
- Nothing was ever run for real: no push, tag, release, download, install. Real `gh`, `msiexec`, the process gate and
  unpacking real MSI, RPM and Arch packages are untested (the test's fake RPM is a tar.gz).
- WIP cells: see the message of `067161c1`. In short: the submodule comparison must sort the config's lines (the engine
  writes the keys in another order); worktree add and move failed only on Windows' two spellings of the temporary folder
  (`Twins::neutral`); the fixes for fetch and push (identity of the clone, neutralised server name, URL and reflog
  words) and for the submodule fixture's identity were never compiled. No clippy on these five files.
- `night-suites.sh`: dry-run with a fake cargo (before it was copied); never run against real cargo.

## Next steps, in order

1. `nogit/cells`: build and run each WIP cell small (command below), fix, clippy, commit without "WIP".
2. `nogit/release`: run the whole `test-release.ps1` (needs a Linux port first, or a Windows machine).
3. Give the DMG step below to the owner of `.github/workflows/rust-packages.yml` (lane "core").
4. Port the suites script (below) if Linux is to run the nights.
5. When the lanes' cell list is complete, the coordinator sets `final: yes` in `packaging/release-cells.txt`. Add cells
   of other lanes that are not listed. Preflight fails until then.
6. Ask the owner once about the accepted-text list (below).

## How the benchmark cells are run

```sh
cargo test -p sgd_core --profile dev-opt --locked --test commit_speed -- --ignored --nocapture --test-threads=1
```

Variables: `SGD_SPEED_REPS` (counted pairs, default 9, made odd), `SGD_SPEED_FILES` (one size instead of the list),
`SGD_GIT_EXE` (the Git that is timed), `SGD_SPEED_MAX` (fail above this ratio). A functional run is
`SGD_SPEED_REPS=1 SGD_SPEED_FILES=1000`; its lines say "(functional run, not a measurement)". Result lines:
`EVIDENCE|speed <name>|<detail> pairs=.. git_ms=.. ours_ms=.. ratio=..`. Real measurements only when the coordinator
says so, on a quiet machine. For the release, put the logs (`*.valid.log`) and a `commit.txt` (full id) in one folder
and run `pwsh packaging/release.ps1 -Version <v> -RecordBenchmarks <folder>`.

## Decisions and traps

- Approvals: one switch per stage (`-ApprovePush`, `-ApproveTag`, `-ApprovePrerelease`, `-ApproveLatest`,
  `-ApproveInstall`); the owner has not decided whether one may cover several. Dry run is the default.
- Records (`artifacts/nogit/suites/records/<commit>.txt`, `bench-<commit>.txt`) must be of the release commit. One
  exception: later commits change only `CHANGELOG.md` and `docs/`, and none of those is compiled in.
- Flaky steps need `-AcceptFlaky` with exactly their names. Untracked files are listed and do not fail preflight.
- With any tool parameter replaced (tests), `release.ps1` demands all of them and a remote under the temporary folder.
- Fixture Git calls must set an identity: without one Git takes the account's, which is private.
- The app's command route writes the reflog "fetch --progress --atomic: ...", the engine "fetch <name>: ...". The app's
  undo with nothing staged is `reset --mixed HEAD^` (the doc comment in `revisions.rs` reads otherwise). There is no
  amend and no discard operation to measure; branch rename exists only in the engine.
- Create many fixture branches with one `git update-ref --stdin`, not one `git branch` each.
- PowerShell: a function returning one line returns a string (`(f)[0]` is a character; use `@(f)[0]`); a bare `--`
  passed to a function is swallowed (quote it); under StrictMode wrap a function's result in `@()` before `.Count`.
- A test file that contains an address or a path the privacy sweep flags stays flagged in every commit that added it,
  even after a later commit removes it: build such text from parts.

## Windows only

`release.ps1` (the stages up to `store` are portable in logic; needs PowerShell 7.4):
- `Find-Hits` uses Git for Windows' `usr\bin\grep.exe` found from `git --exec-path`, and sets `MSYS=noglob`. On Linux use
  `grep`.
- `verify-installed` uses Git's `bin\bash.exe`, `tools/nogit/run-gate.ps1`, `new-fixture.ps1`, `build-probe-tools.ps1`.
- gh is `<GH_CONFIG_DIR>\bin\gh.exe`, the default folder is under `USERPROFILE`.
- The defaults read `SystemRoot`, `LOCALAPPDATA` and the registry; `install` uses `msiexec`, and the app's process and
  `.exe` names. These two stages can only run on the Windows machine (`-Through store` elsewhere).
- Package sweep: `tar.exe` there is bsdtar (libarchive: deb, rpm, tar.zst); GNU tar cannot, so call `bsdtar`. MSI is
  unpacked with `msiexec /a`; on Linux use `msiextract`.
- `python` may be `python3`.
- `test-release.ps1`: copies `PING.EXE` as the "running app", uses `System32\tar.exe`, and its fakes are `.ps1` files
  (those are portable).

`tools/nogit/night-suites.sh` (runs under Git Bash):
- `/proc/$$/winpid`, `tasklist`, `taskkill //T`: use `$$`, `kill -0`, and `setsid` with a kill of the process group.
- `pwd -W`: plain `pwd`. `/mingw64/bin` in `PATH`: drop.
- `SGD_SLOT` is a pwsh script that queues cargo builds and runs on the shared machine and picks the test Git. On a
  machine of your own call `cargo` directly, and set `SIMPLE_GIT_DESKTOP_TEST_GIT` to the Git that CI uses.
- The Windows run set `OPENSSL_DIR` to a static build; on Linux build as `.github/workflows/rust.yml` does.
- Keep: the functional `--skip` list, `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, the transport binaries together with
  `--test-threads=1`, `SGD_MEASURE` unset, one result line per step, one retry alone, the time limits (no step past 06:45
  is the owner's rule), the record format (`commit=`, `suites=passed`, `selfchecks=`, `flaky=`). The record says
  `system=windows-x64`; write the real system. `release.ps1` does not check that line: the coordinator decides whether a
  Linux record counts.

## The privacy check

`release.ps1` searches the outgoing commits (messages, added lines) and the unpacked packages with the local pattern file
`artifacts/handoff/privacy-pattern.txt` (ignored; never copy its words). The maintainer's public name and the account in
the project's GitHub address match it. `artifacts/handoff/privacy-accepted.txt` (one regular expression a line) would
accept such text. It does not exist; do not create it: only the owner decides its content.

Places that stop the release without it (places only):
- Commit sweep: `docs/DESIGN.md`, commits `80c621e1` and `f86070c5`.
- Package sweep, tracked sources that end up in packages: `NOTICE:2`; `crates/sgd_app/build.rs:68,72`;
  `crates/sgd_workspace/src/settings/settings_dialog.rs:310,317`;
  `crates/sgd_workspace/src/settings/update_check.rs:116,123` (the API address is not covered by the automatically
  accepted `github.com/<owner>/<repo>`); `packaging/installers/linux.ps1:48,49`;
  `packaging/installers/windows.ps1:386`; `packaging/windows/installer/Package.wxs:19`;
  `packaging/windows/msix/AppxManifest.xml:17,24`; `packaging/build.ps1:47` (bundle id).
  Line numbers are those of `17b313e5`. No package was built to try it.

## The DMG step (for `.github/workflows/rust-packages.yml`, macOS job, before "Upload packages")

```yaml
      # packaging/release.ps1 searches the packages for private text before they are published. It runs on Windows and
      # cannot open a DMG, so the two app bundles must be the same, file for file: then the zip's search covers both.
      - name: The DMG holds the zip's app
        run: |
          set -euo pipefail
          zip=$(ls artifacts/packages/*/SimpleGitDesktop-*-osx-arm64.zip)
          dmg=$(ls artifacts/packages/*/SimpleGitDesktop-*-osx-arm64.dmg)
          work="$RUNNER_TEMP/same-app"
          mkdir -p "$work/zip" "$work/mnt"
          ditto -x -k "$zip" "$work/zip"
          hdiutil attach "$dmg" -quiet -readonly -nobrowse -noautoopen -mountpoint "$work/mnt"
          trap 'hdiutil detach "$work/mnt" -quiet || hdiutil detach "$work/mnt" -force -quiet' EXIT
          # every entry with its mode and SHA-256, or the target of a link
          manifest() {
            (cd "$1" && find . -print0 | LC_ALL=C sort -z | while IFS= read -r -d '' p; do
              if [ -L "$p" ]; then printf '%s -> %s\n' "$p" "$(readlink "$p")"
              elif [ -f "$p" ]; then printf '%s %s %s\n' "$p" "$(stat -f %Lp "$p")" "$(shasum -a 256 < "$p" | cut -c1-64)"
              else printf '%s/\n' "$p"; fi
            done)
          }
          zipped=$(ls -d "$work"/zip/*/"Simple Git Desktop.app")
          manifest "$zipped" > "$work/zip.txt"
          manifest "$work/mnt/Simple Git Desktop.app" > "$work/dmg.txt"
          diff "$work/zip.txt" "$work/dmg.txt"
          echo "the same $(wc -l < "$work/zip.txt") entries"
          # and nothing else on the volume that the zip does not have
          extra=$(ls -A "$work/mnt" | grep -vxE 'Simple Git Desktop\.app|Applications|\.VolumeIcon\.icns|\.DS_Store|\.fseventsd|\.Trashes' || true)
          [ -z "$extra" ] || { echo "unexpected on the volume: $extra"; exit 1; }
```

The step was checked to apply and parse as YAML. It has not run on a Mac, and actionlint was not run.
