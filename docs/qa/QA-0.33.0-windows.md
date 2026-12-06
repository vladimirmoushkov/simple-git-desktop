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

(being filled in)

## Defects

(being filled in)
