# QA report: Git Worktree Client 0.33.0, Windows package

Status: in progress (updated as checks complete).

## Package and environment

| Item | Value |
| --- | --- |
| Package | `GitWorktreeClient-0.33.0-win-x64.zip`, 70,409,731 bytes |
| SHA-256 tested | `f9c529a807c0024a01688338c3b5eed6f408234d6085405074d845a77c2a6174` (matches `SHA256SUMS` and the manifest; 234 extracted files match the manifest's sizes and hashes, no extra files) |
| Built from | commit `853de78` (manifest `commit`, `commitDirty: false`) |
| Windows | Windows 11 Pro 10.0.26300 (x64) |
| Session | the app and the QA driver run on a private desktop (`CreateDesktop`, never the input desktop) inside a job object; started from a non-interactive tool shell |
| Git | 2.46.2.windows.1, private `GIT_CONFIG_GLOBAL`, `GIT_CONFIG_NOSYSTEM=1` |
| Display scale | 144 DPI (150 %) on the private desktop: every real-window check below ran at 150 % |
| Composition | `GWC_COMPOSITION=redirection` always; `GWC_RENDER=software` for sessions that take screenshots (see Methods) |
| Settings | a session-local file via `GIT_WORKTREE_CLIENT_SETTINGS_PATH` |

## Methods

- **A. Real input on a real window.** `tools/qa/windows/Start-QaSession.ps1` creates a private desktop and starts the
  extracted `GitWorktreeClient.exe` and `QaDriver.ps1` on it, both in one job object. The driver walks the UI Automation
  tree of the app's windows, sends real window messages (mouse move/down/up posted to the window at the element's
  position; keys sent as `WM_KEYDOWN`/`WM_CHAR`/`WM_KEYUP` with Ctrl/Shift/Alt placed in the app thread's keyboard state
  through `AttachThreadInput` + `SetKeyboardState`), and captures windows with `PrintWindow`.
  `SendInput` is not possible here: from the private desktop it returns 0 with error 5 (the desktop is not the input
  desktop, `OpenInputDesktop` is denied), so no hardware-level input was used. With the default renderer
  (ANGLE/DirectX swap chain) `PrintWindow` and a window-DC `BitBlt` return a white image on the uncomposed private
  desktop; with `GWC_RENDER=software` both return the real frame. Screenshots therefore come from software-rendered
  sessions; behaviour was also exercised with the default renderer where noted.
- **B. In-app driver** (bench scenarios on a private desktop).
- **C. Headless from the package** (`--selfcheck`, `--shots`).
- **D. Git command line comparison** after each write.

Evidence lives under `artifacts/qa/windows/` (git-ignored); paths below are relative to it.

## Smoke test

`pwsh packaging/smoke-windows.ps1 <zip> -WorkDir <qa work>\smoke -Keep`, run as-is with the private Git environment:
**passed**, all 6 steps (package hash; 234 files; version resources and icon; `--selfcheck --area all` in 159 s with
shell, header, changes, settings and history passing; `--shots --area shell` 108 PNG; `cold-launch` bench on a
private desktop, usable 1,342 ms after process start). Log: `smoke-run1.log`.

## Matrix

Method letters as above. "Evidence" paths are under `artifacts/qa/windows/`. Every write was compared with Git (D)
in the same step unless the row says otherwise.

### Write workflows (real window, 150 %)

| Check | Result | Method | Evidence / comparison |
| --- | --- | --- | --- |
| Stage several files with the keyboard (click, Shift+Down, Space) | passed | A+D | `git status`: both became `A`; `s06/` |
| Stage one file with the row button | passed | A+D | `s06/03-after-stage.png` |
| Unstage one file from the context menu ("Unstage 1 file", exact count) | passed | A+D | `s06/04-context-menu-0.png` |
| Unstage several files with Enter (click + Ctrl+click in Staged) | passed | A+D | `git status` |
| Discard (one, several, keyboard, context menu) | **failed** (D3) | A | no discard command exists anywhere (context menu: Unstage/Stage, Reveal, Open, Copy path) |
| Commit with the configured identity (Ctrl+Enter in the message box) | passed | A+D | new commit tree = `git write-tree` of the index before, parent = old HEAD, author/committer `QA Tester <qa@example.invalid>`; box cleared |
| Amend | untested: not offered by the app (no amend command; R32 had none) | — | |
| Push (sync button "Push ↑1") | passed | A+D | remote `main`, local and `origin/main` all = new commit |
| Fetch (Ctrl+Shift+F) with a new remote commit | passed | A+D | `origin/main` = remote tip, HEAD unchanged, button "Pull", tooltip "0 ahead · 1 behind" |
| Pull (sync button) with unrelated local changes | passed | A+D | fast-forward to remote tip; local changes kept |
| Create branch (flyout footer, Enter) | passed | A+D | `symbolic-ref` = new branch at HEAD |
| Switch branch (flyout, type to filter, Enter) | passed | A+D | |
| Branch checked out elsewhere routes to that worktree | passed | A+D | footer "feature is already checked out in …"; main checkout unchanged |
| Delete branch (row action, confirm names the branch, red primary) | passed | A+D | ref gone |
| Merge into current (row action) | passed | A+D | fast-forward, same result as `git merge` |
| Switch worktree (Ctrl+Shift+T, filter typed in the flyout, Enter; arrows) | passed | A | title, status path and chips follow |
| Unlock / lock with a Unicode reason | passed | A+D | `git worktree list --porcelain` `locked "Relocked by QA \320\272…"` |
| New worktree with a new branch | passed with invalid folder → error; see D6 | A+D | error summary misleading; Git leaves the new branch behind exactly as `git worktree add -b` does on the CLI (not an app defect) |
| Delete worktree (row action, confirmation names path) | passed | A+D | folder removed, `git worktree list` |
| Move worktree (current one) | passed | A+D | `git worktree list` shows new path, app follows |

### Rules

| Rule | Result | Method | Evidence |
| --- | --- | --- | --- |
| Draft kept when switching Changes → History → Changes | passed | A | `s07` |
| Draft kept after a failed commit (`index.lock` present) | passed | A+D | error "fatal: Unable to create …index.lock", HEAD unchanged, draft intact; `s07/01-failed-commit.png` |
| Draft kept per worktree (main ↔ wt-feature, both ways) | passed | A | each worktree shows its own draft |
| Undo newest commit with other changes staged keeps that staging | passed | A+D | twin repo: `git add a.txt; git reset --soft HEAD~1` gives the identical index tree `931d546…` and status; footer "Commit undone · changes staged"; `s07/02-undo-dialog-0.png` |
| Squash 3 consecutive commits, a later commit and staged work present | passed | A+D | squashed commit tree = old 3rd commit tree; later commit kept with the identical tree; parent = old base; index tree unchanged; message = the three messages oldest first |
| Force-with-lease rewrite rejected when the remote moved after the last fetch | passed | A+D | app: "origin/main moved after your last fetch, so Git refused to replace it…"; local and remote unchanged; CLI twin `git push --force-with-lease=main:<old>` → "! [rejected] (stale info)" |
| Rewrite after a fresh fetch succeeds; name must match exactly (case) | passed | A+D | remote = local tip; "Main" does not enable the button |
| Write in progress when the window is asked to close | **failed** for the title-bar Close button (D1); passed for WM_CLOSE | A+D | see D1 |
| Cancelling a network operation leaves the repository consistent | passed | A+D | slow fetch (`remote.origin.uploadpack = sleep 15 && git-upload-pack`) cancelled: refs unchanged, no `*.lock`, `git fsck` clean, no Git process left; slow push cancelled: remote unchanged, button back to "Push" |

## Defects

(being filled in; D-numbers are stable)
