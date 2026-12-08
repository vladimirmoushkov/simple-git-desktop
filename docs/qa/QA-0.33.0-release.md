# Release QA: Simple Git Desktop 0.33.0

The published files, tested as released: built from commit `2b3718e` (tag `v0.33.0`) on 2026-12-07 and checked against
`SHA256SUMS` before every test. Tests always ran on copies; the release folder was only read. Windows 11 Pro build 26300
with Git for Windows 2.46.2, Docker Desktop for the Linux and macOS checks. The machine ran other work at the same time.

QA ran in two rounds. The first round tested a build of `5781b7a` and found one defect: the commits card failed on Git
2.39 (see E). The fix (`434df3a`) and two test-script corrections went into `2b3718e`, and the second round repeated the
checks below on the rebuilt files.

| Area | Result |
| --- | --- |
| A. Integrity | PASS |
| B. Privacy scan of the packages' contents | PASS, one minor note |
| C. Windows zip: smoke test and full self-check | PASS |
| D. Windows MSI: real per-user install, upgrade and uninstall | PASS (91 checks) |
| E. Linux packages and portable archive | PASS on 10 distributions |
| F. macOS: static checks (no Mac available) | PASS |
| G. Documentation links and names | PASS |

## A. Integrity

- `SHA256SUMS`: all 8 files OK.
- Every package matches its manifest; the zip, tar.gz and macOS zip match file by file (238, 248 and 453 files).
- Every manifest records commit `2b3718e399608b6b619c146255f03bc9df7903e4` with no uncommitted changes, version 0.33.0.
- The MSI is reproducible: in the first round, rebuilding it from the released zip gave the released MSI byte for byte.

## B. Privacy

First round: all 8 packages were unpacked (the MSI with an administrative unpack, the DMG with 7-Zip, the Linux packages
in a container) and every file, text and binary, searched for the author's personal email, private project names, user
profile paths and local working-folder names. Second round: the same search over every file of the three portable
packages, which hold the same application files as the installers.

- No personal email, no user-profile path, no private project name.
- Matches that are not leaks: the project's own URLs, noreply address and bundle identifier; "Appraisals" in a
  TextMate grammar; "constellation" in the Brotli dictionary; two compiler symbols.
- Minor: `SimpleGit.Desktop.dll` records its build folder (`C:\dev\…\artifacts\build\packaging\…`) in its debug
  header. It names no user or private project.

## C. Windows zip

`packaging/smoke-windows.ps1` on the released zip: 238 files match the manifest; `SimpleGitDesktop.exe` is
"Simple Git Desktop" 0.33.0+2b3718e with its icon; `--selfcheck --area all` passed every area (shell, header, changes,
settings, history) in 205 s; `--shots` wrote 292 screenshots; a cold launch on a private desktop was usable after 1.3 s.

## D. Windows MSI

The real install test of [packaging/windows/INSTALLER.md](../../packaging/windows/INSTALLER.md) on the released MSI
(`0c32c1e9…`), run as the user, not elevated, every `msiexec` quiet with a verbose log: install; the same MSI again; a
deleted file restored by repair; a same-version build replacing it; an upgrade to a 0.33.1 test build; the downgrade
refused with exit 1603 and its message; uninstall; and a custom install folder kept across an upgrade and removed on
uninstall. All 91 checks passed.

- Installed files identical to the zip after every step (238 files, none extra); Start menu "Simple Git Desktop" →
  `SimpleGitDesktop.exe`; `HKCU\Software\SimpleGitDesktop`; one product in Add/Remove Programs with publisher, version
  and links to this repository; the product icon at `%APPDATA%\Microsoft\Installer\{product code}\AppIcon.ico`.
- A headless self-check (shell area, 29 checks) from the installed folder passed. The test script's own self-check step started the app with PowerShell's `&`, which does not wait for this GUI-subsystem executable, so that step was rerun separately with `Start-Process -Wait`: exit 0 after 29 s.
- After uninstalling: no product, folder, shortcut, registry key or cached icon; `%LOCALAPPDATA%\Programs` as before;
  the settings folders byte-identical to before the test.
- The first round's test script expected no `HKLM\…\Uninstall` key and a `DisplayIcon` value; Windows Installer writes
  that key for a per-user product too and keeps the icon as the product's `ProductIcon`. INSTALLER.md is corrected.

## E. Linux

`packaging/test-linux-packages.ps1` in clean containers: install with the distribution's own dependencies, file and
library checks, a start under Xvfb, the settings and shell self-checks as a normal user, the menu entry and man page,
reinstall, and removal leaving nothing.

| Distribution | Package | Result |
| --- | --- | --- |
| Ubuntu 24.04, Ubuntu 26.04, Debian 12, Debian 13 | `.deb` | PASS |
| Fedora 42, Fedora 45, AlmaLinux 9, openSUSE Tumbleweed | `.rpm` | PASS |
| Arch Linux | `.pkg.tar.zst` | PASS |
| Ubuntu 22.04 | `.deb` | install refused as intended (Git 2.34 < 2.36) |

`packaging/test-linux.ps1` on the portable `.tar.gz`: files, libraries, `--selfcheck --area all`, screenshots, a cold
launch, and `install.sh` / `uninstall.sh` as a normal user: PASS on Ubuntu 24.04, Debian 12 and Fedora 42, plus a
start under Wayland (Weston, headless, with Xwayland) on Ubuntu 24.04.

Found and fixed in the first round:

- **Commits card on Git 2.39** (Debian 12; also the Git of Apple's Command Line Tools on macOS 14 and 15). For a branch
  without an upstream, `git rev-parse --verify --quiet @{upstream}` exits 128 with a message on Git 2.39 instead of a
  quiet exit 1. Linux and macOS read the sync tips through Git, so the card showed an error for every branch that was
  not published yet. Fixed in `434df3a`; the second round's full self-check on Debian 12 (Git 2.39.5) passed.
- On the `.deb` distributions the test's own apt setting file matched the after-removal check once the project was
  renamed; the test names it neutrally now (`05d1e09`). The packages were not affected.
- A New branch dialog timing check (194 ms against 150) failed once on Fedora 42 under load and passed on the rerun.

## F. macOS

No Mac was available. During the build and again in a fresh container: the disk image read back by three readers that
did not write it, 0 problems, every entry identical to the zip, the app's signature seal intact. Every Mach-O file
(20) is arm64; the ad-hoc signature carries `io.github.vladimirmoushkov.simplegitdesktop`; Info.plist names
"Simple Git Desktop", the executable `SimpleGitDesktop` and its icon `SimpleGitDesktop.icns`.

## G. Documentation

53 relative links in README, the install guide, the changelog and the three installer notes resolve; package names
and install commands match the released files; the README images exist.

## Open issues

1. The macOS build has not been started on a Mac.
2. Minor: the main assembly's debug header records its build folder (see B).
3. Minor: the app keeps a small cache of Git locations in its settings folder (`%LOCALAPPDATA%\SimpleGitDesktop`)
   even when `SIMPLE_GIT_DESKTOP_SETTINGS_PATH` points the settings file elsewhere.
