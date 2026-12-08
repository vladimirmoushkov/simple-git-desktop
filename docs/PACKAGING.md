# Packaging

Release packages of Simple Git Desktop for Windows x64, Linux x64 and macOS on Apple silicon, built from one
command. Everything here was produced and tested on 2026-12-06 from commit `308d441` (branch `packaging`) on a
Windows 11 host (build 26300) with the .NET SDK 10.0.404 and Docker Desktop (Linux containers). No Mac was available.

## Build

```powershell
pwsh packaging/build.ps1                          # all three into artifacts/packages/<version>/
pwsh packaging/build.ps1 -Runtime linux-x64       # win-x64 | linux-x64 | osx-arm64 | all
pwsh packaging/build.ps1 -Version 0.33.1          # default: <Version> in SimpleGit.Desktop.csproj (0.33.0)
```

Needs PowerShell 7.4+, the .NET SDK from `global.json`, Git, and Docker (Linux containers) for the macOS signing
step and the Linux archive check. The script builds the `simplegit-packager:1` image on first use
(`packaging/docker/packager.Dockerfile`: Debian 12, Info-ZIP, LLVM 14 `llvm-lipo`/`llvm-otool`, `file`, Python 3,
and `rcodesign` 0.29.0 from apple-platform-rs, downloaded with a pinned SHA-256). On Linux or macOS,
`-NoDocker` runs the same scripts natively when those tools are on PATH. Build the Windows package on Windows:
the SDK writes the icon and the version resources into the apphost only there (the script warns otherwise).

Per runtime the script:

1. runs `dotnet publish -c Release -r <rid> --self-contained` with the chosen configuration (below), into
   `artifacts/build/packaging/` (its own `--artifacts-path`, so it never mixes with a developer build);
2. deletes debug symbols (`*.pdb`, `*.dbg`, `*.dSYM`; `libSkiaSharp.pdb` alone is 80 MB) and, on Linux, the LTTng
   trace provider `libcoreclrtraceptprovider.so` (it links `liblttng-ust`, which desktops rarely have, so `ldd`
   reports it missing; the runtime only tries to load it);
3. renames the apphost to `SimpleGitDesktop` / `SimpleGitDesktop.exe`;
4. lays out the package, writes the archive and `<package>.manifest.json`, and adds the package to `SHA256SUMS`.

Archives are written in ordinal path order with every timestamp set to the commit time, so the file order is
deterministic. A second win-x64 build of the same commit, an hour later, gave byte-identical files for all 233 published
files (executable, composite image and assemblies included); only README.txt differed, because the tree then had
uncommitted changes and the README says so. A byte-identical archive from a clean tree is expected but was not shown.

**Paths.** Every `dotnet publish` (and every build on GitHub Actions) is a `ContinuousIntegrationBuild`
(`Directory.Build.props`), so the compiler records source and symbol paths as `/_/…` rather than the checkout's folder.
Avalonia's XAML compiler rewrites `SimpleGit.Desktop.dll` afterwards and wrote the symbol file's full path back into its
debug directory (0.33.0 has `C:\…\obj\SimpleGit.Desktop\release_win-x64\SimpleGit.Desktop.pdb` in it); a target in
`Directory.Build.targets` maps that path the same way. Framework and package binaries keep the paths their own builds
recorded (for example `D:\a\_work\1\s\…\obj\…` in the .NET runtime's native files).

**Name of the executable.** The assembly stays `SimpleGit.Desktop`: XAML and C# address resources as
`avares://SimpleGit.Desktop/...`, so renaming the assembly would change application code. Only the apphost is
renamed, after publishing; it finds `SimpleGit.Desktop.dll` by the name embedded in it. The bench scripts in
`src/SimpleGit.Desktop/Bench/` take the executable path as a parameter and the `.dll` keeps its name, so they
needed no change. On Linux the window's `WM_CLASS` is `"SimpleGitDesktop", "SimpleGit.Desktop"` (checked with
`xprop`); the `.desktop` file's `StartupWMClass` is `SimpleGit.Desktop`.

**Project file edits** (`src/SimpleGit.Desktop/SimpleGit.Desktop.csproj`, all additive):
`<Version>0.33.0</Version>`; `<AssemblyTitle>Simple Git Desktop</AssemblyTitle>` (the Windows file description);
`<PublishReadyToRunComposite>` defaulting to `true` next to the existing self-contained `PublishReadyToRun` default.
The icon (`ApplicationIcon`), the symbol removal target and `TieredPGO` were already there.

## Manifest

`SimpleGitDesktop-<version>-<rid>.manifest.json`, next to each package (schema `simplegit-package-manifest/1`):
product, version, runtime, commit (and whether the tree had uncommitted changes), commit and build time, build host,
SDK, .NET runtime and Avalonia versions, publish properties, executable path, package file/size/SHA-256, file count,
unpacked size, and one line per archived file `{"path","size","sha256","mode"}` (mode for the tar.gz and the macOS
zip). Windows packages also record the version resources read back from the executable; Linux the glibc floor;
macOS the bundle identifier and the signature type. One file per line lets the shell smoke test read it without a
JSON parser.

## Installers

After the portable packages, `build.ps1` builds an installer from each one (`-NoInstallers` skips them). Each
script reads the portable package's manifest, checks the package against it, builds, reads its own output back, and
writes a sidecar manifest. The installer holds exactly the portable package's application files, byte for byte.

| Installer | Script | Tool | Notes |
| --- | --- | --- | --- |
| `SimpleGitDesktop-<v>-win-x64.msi` | `packaging/installers/windows.ps1` | WiX Toolset 5.0.2 (repo-local .NET tool, `.config/dotnet-tools.json`) | [packaging/windows/INSTALLER.md](../packaging/windows/INSTALLER.md) |
| `SimpleGitDesktop-<v>-osx-arm64.dmg` | `packaging/installers/macos.ps1` | libdmg-hfsplus in the `simplegit-dmg:1` image | [packaging/macos/INSTALLER.md](../packaging/macos/INSTALLER.md) |
| `simple-git-desktop_<v>_amd64.deb`, `simple-git-desktop-<v>-1.x86_64.rpm`, `simple-git-desktop-<v>-1-x86_64.pkg.tar.zst` | `packaging/installers/linux.ps1` | nFPM 2.49.0 in the `simplegit-nfpm:1` image | [packaging/linux/INSTALLER.md](../packaging/linux/INSTALLER.md) |

- **Windows:** per-user, into `%LOCALAPPDATA%\Programs\Simple Git Desktop`, no elevation; Start menu entry;
  upgrades in place (fixed UpgradeCode), refuses downgrades. ICE validation runs on every build, and an
  administrative unpack (`msiexec /a`, which installs nothing) is compared file by file with the zip. Product code,
  package code and timestamps are derived from the inputs, so the same zip gives the same MSI bytes. WiX 5 is used
  because it is MS-RL with no other terms; WiX 6 and 7 add a maintenance fee for some users.
- **macOS:** a compressed (UDZO) HFS+ image with the signed app exactly as in the zip, an Applications link and a
  window layout, built without mounting anything; a second container reads it back with other tools (dmg2img,
  fsck.hfsplus, 7-Zip) and checks every entry and the app's signature.
- **Linux:** `/opt/simple-git-desktop` with `/usr/bin/simple-git-desktop`, the menu entry, icons, a man page and
  the licences; dependencies are declared per format (Git 2.36 or later). `packaging/test-linux-packages.ps1`
  installs, checks, starts, reinstalls and removes each package in clean containers of ten distributions.

SHA256SUMS lists every package and installer in the version folder.

## Published release (0.33.0)

The files on the GitHub release `v0.33.0`, built by `packaging/build.ps1` from commit `2b3718e` (the tag) on Windows 11
with Docker. All: .NET runtime 10.0.15 (self-contained), Avalonia 12.2.1, ReadyToRun composite. The Files column counts the files and links each package holds or installs.

| File | Size | Files | SHA-256 |
| --- | ---: | ---: | --- |
| `SimpleGitDesktop-0.33.0-win-x64.msi` | 54.5 MB | 238 | `0c32c1e9dfd4f10f752d634795e5747e67a08e6bef771a759c7f7e9cf126600a` |
| `SimpleGitDesktop-0.33.0-win-x64.zip` | 67.5 MB | 238 | `2e78831988c62d41a7bf039ae62cbe415ed2bcfef85ec2fed189d88d1a10bb50` |
| `SimpleGitDesktop-0.33.0-osx-arm64.dmg` | 59.9 MB | 455 | `ac4c604951ce940cd45743b18e9f3dae9830280d6ba242e71a4813a2332cffb4` |
| `SimpleGitDesktop-0.33.0-osx-arm64.zip` | 59.6 MB | 453 | `f96f8d7b194a15e265c9cb81c2e1ea6a141a81fa7dd241f13da32956cb55bc78` |
| `SimpleGitDesktop-0.33.0-linux-x64.tar.gz` | 65.7 MB | 248 | `84e6a9a32eee655cf35d8e684f0c2f11b1db0cabd0dd364620d8736c788d6030` |
| `simple-git-desktop_0.33.0_amd64.deb` | 57.5 MB | 249 | `e7e659da631d55820b56ba66549d4061028001e0653b56381b4d8dad28e59215` |
| `simple-git-desktop-0.33.0-1.x86_64.rpm` | 57.5 MB | 252 | `b6b1540cd89b1e1434a277dc09f747368f659f7d6dac4b18397bcdb747bb854a` |
| `simple-git-desktop-0.33.0-1-x86_64.pkg.tar.zst` | 50.9 MB | 252 | `544f44b8cd4c313a752605696e2e59d0c66cf1a27265b6d39bd9c3c03ebab55b` |

The release QA tested these exact files: [docs/qa/QA-0.33.0-release.md](qa/QA-0.33.0-release.md).

## Builds before publication (0.33.0)

Written before the project was renamed from Git Worktree Client to Simple Git Desktop; names are as they were then.
These builds were never published; the release above replaced them.

| Package | Size | Files | Unpacked | SHA-256 |
| --- | ---: | ---: | ---: | --- |
| `GitWorktreeClient-0.33.0-win-x64.zip` | 67.2 MB | 234 | 167.9 MB | `d8ba9c663562ef329f95523d464613a719ed61a2cb7f366e23e8577a2f7848fe` |
| `GitWorktreeClient-0.33.0-linux-x64.tar.gz` | 65.5 MB | 244 | 164.7 MB | `fc82f24cc8bf8a76c6c509ea56fee9bf6ac1b7c53233723565d3548663331256` |
| `GitWorktreeClient-0.33.0-osx-arm64.zip` | 59.4 MB | 449 entries | 176.9 MB | `bb61f3311b3cf4b4109fc115343e5a73ea783fb7350c98c366dd64638a4f6fde` |

Release candidate, built from commit `7935f9f`. All: .NET runtime 10.0.15 (self-contained), Avalonia 12.2.1, ReadyToRun composite.

Earlier builds of 0.33.0 that QA tested are kept beside them for comparison:

| Folder | Commit | Tested in |
| --- | --- | --- |
| `artifacts/packages/0.33.0-first-qa/` | `b6cb391` | QA first round (full matrix) |
| `artifacts/packages/0.33.0-recheck/` | `9ed8581` | QA re-check (every defect, full regression pass) |
| `artifacts/packages/0.33.0-confirmed/` | `3fabaf0` | QA confirmation run (short list) |
| `artifacts/packages/0.33.0-delta/` | `de37dc0` | QA delta check (short list) |
| `artifacts/packages/0.33.0-final-check/` | `c286209` | QA final check (short list) |
| `artifacts/packages/0.33.0/` | `7935f9f` | QA release check (short list); the last candidate before the rename |

The application changed between these builds only by the fixes each QA round asked for; the full matrix ran on the
first two, and each later round re-ran the smoke test, the self-check and the checks its fixes touch.

The QA reports say which result came from which build: [Windows](qa/QA-0.33.0-windows.md), [Linux and macOS](qa/QA-0.33.0-linux.md).

**Commit IDs.** Before publication the history was rewritten to replace the author address and the names of other
projects in test data and notes. The commit IDs quoted in these documents were mapped to the published history. The
builds above were made before that, so their `README.txt` and manifests show the earlier IDs. The published release
was built again from the published history (see the release notes).

**Windows** (`SimpleGitDesktop-0.33.0-win-x64/`): the publish folder with `SimpleGitDesktop.exe` (app icon; product
"Simple Git Desktop", file description "Simple Git Desktop", file version 0.33.0.0, product version
`0.33.0+<commit>`), `licenses/` and `README.txt` (requirements: Windows 10/11 x64 and Git for Windows; how to run; the
SmartScreen prompt for the unsigned executable; settings in `%LOCALAPPDATA%\SimpleGitDesktop\settings.json` with a
one-time read-only import of the pre-release builds' or R32's settings; R32 can stay installed and run at the same time).

**Linux** (`SimpleGitDesktop-0.33.0-linux-x64/`): `app/` (publish folder, `app/SimpleGitDesktop`),
`simple-git-desktop` (launcher, works through symlinks), `share/applications/simple-git-desktop.desktop`,
`share/icons/hicolor/{16,24,32,48,64,96,128,256}x…/apps/simple-git-desktop.png` (the PNG images inside
`SimpleGitDesktop.ico`, not rescaled; see `design/icon/`), `install.sh`/`uninstall.sh` and `README.txt`. Modes are set in the archive:
owner 0:0, directories, the launcher, the scripts and every ELF file 0755, everything else 0644 (checked with GNU tar
by `packaging/linux/check-archive.sh` on every build). glibc floor 2.27 (highest `GLIBC_` symbol version of any ELF
file). Runtime packages (`packaging/linux/runtime-packages.txt`, also printed into the README):

| Distribution | Packages |
| --- | --- |
| Ubuntu 24.04 | `git libicu74 libssl3t64 libfontconfig1 libx11-6 libice6 libsm6 libxext6 libxi6 libxrandr2 libxcursor1` |
| Debian 12 | `git libicu72 libssl3 libfontconfig1 libx11-6 libice6 libsm6 libxext6 libxi6 libxrandr2 libxcursor1` |
| Fedora 42 | `git-core libicu openssl-libs fontconfig libX11 libICE libSM libXext libXi libXrandr libXcursor` |

`install.sh` installs for the current user only: the app into `~/.local/share/simple-git-desktop` (or
`$XDG_DATA_HOME`), the menu entry with an absolute `Exec`, the icons, and a `~/.local/bin/simple-git-desktop` symlink;
it records what it wrote in `.install-manifest`, refuses to overwrite anything it did not create, and upgrades in
place. `uninstall.sh` removes exactly the recorded paths and keeps the settings (`~/.config/SimpleGitDesktop`).

**macOS** (`SimpleGitDesktop-0.33.0-osx-arm64/`): `Simple Git Desktop.app` and `README.txt` (requirements, the
exact first-run steps for an un-notarized download, settings location, and that this build was never started on a
Mac). The bundle:

- `Contents/Info.plist`: `CFBundleIdentifier` `io.github.vladimirmoushkov.simplegitdesktop` (reverse DNS of
  the owner's GitHub Pages domain; `-BundleId` changes it), `CFBundleShortVersionString`/`CFBundleVersion` 0.33.0,
  `CFBundleExecutable` `SimpleGitDesktop`, `CFBundleIconFile`, `NSHighResolutionCapable` true,
  `LSMinimumSystemVersion` 14.0, `LSArchitecturePriority` arm64, no document or URL types; plus `Contents/PkgInfo`.
- `Contents/Resources/SimpleGitDesktop.icns`, the approved icon from `packaging/macos/`, copied as it is (icp4, ic11,
  icp5, ic12, icp6, ic07, ic13, ic08: 16–256 px and their @2x forms, the `.ico`'s images; no 512/1024 px image).
- `Contents/MacOS/`: the 20 Mach-O files (apphost, `createdump`, runtime and native libraries). Three NuGet dylibs were
  universal (x86_64 + arm64): `libAvaloniaNative`, `libHarfBuzzSharp`, `libSkiaSharp`; they are thinned to arm64. Every
  Mach-O is checked arm64-only with `llvm-lipo -archs` and `file`.
- `Contents/Resources/app/`: the 212 non-code files (.NET assemblies, the composite image, `.json`, licenses), each
  reached through a relative symlink in `Contents/MacOS/`. `MacOS/` is a nested-code location in Apple's sealing rules;
  rcodesign refuses to seal data files there ("we do not know how to handle this scenario"), and Apple's codesign
  would sign them through extended attributes that a zip drops. With the symlinks the runtime still finds everything
  next to the executable.
- `LSMinimumSystemVersion` is the highest `minos` of all Mach-O files (`libgit2` 14.0; the .NET runtime 12.0, Skia 11.0).

Signing: `rcodesign sign` ad-hoc (no certificate, no hardened runtime on the main executable, no entitlements), which
signs every Mach-O and then the bundle (`_CodeSignature/CodeResources`, the main executable's code directory). Not
notarized. `rcodesign verify` cannot check ad-hoc signatures (it fails on the empty CMS blob and warns that it is
unreliable), so `packaging/macos/check-seal.py` verifies what macOS checks statically: every code-page hash of every
Mach-O's SHA-256 code directory, the ad-hoc flag, the main executable's digests of `Info.plist` and `CodeResources`,
every resource hash, every symlink, and the cdhash of every nested Mach-O recorded in `CodeResources`; `rcodesign
print-signature-info` must also parse the main executable. The zip is made with Info-ZIP (`zip -X -y`, Unix modes and
symlinks kept), then unzipped into a fresh folder and verified again. The report is written next to the package
(`*.verify.txt`).

## Publish configuration

**Chosen: self-contained ReadyToRun composite** (framework and app compiled into one composite image), tiered
compilation and TieredPGO left on. It starts about 340–390 ms faster than plain ReadyToRun on Windows and costs
30 MB unpacked (166.9 MB vs 136.6 MB for win-x64).

Method: published win-x64 candidates; each had to pass `--selfcheck --area all` from its published folder before it
was measured. Paired, interleaved A-B-B-A runs with `simplegit-bench run --abba` on the private-desktop runner
(`SIMPLE_GIT_DESKTOP_COMPOSITION=redirection`, `--hook none`), 16 rounds (32 processes) per pair, on a medium fixture generated for
this work (`simplegit-bench fixture --tier medium`, 20,000 commits, 5,000 paths) outside the shared fixtures.
"B−A" is the median over rounds of the per-round difference; "best" is best of 16. Other-process CPU load was 35–87 %
of all logical CPUs during every run, so medians and best-of-n are what to read, not p95.

| Candidate B vs A | selfcheck | unpacked | `startup.usable` median A / B (ms) | **B−A** | rounds B faster | best A / B (ms) |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| ReadyToRun **composite** vs ReadyToRun | pass | 166.9 MB | 1,303 / 941 | **−393** | 12/16 | 1,100 / 734 |
| the same, `history` scenario run | | | 1,293 / 954 | **−343** | 15/16 | 1,087 / 730 |
| ReadyToRun + `TieredPGO=false` vs ReadyToRun | pass | 136.6 MB | 1,196 / 1,154 | −91 | 10/16 | 991 / 882 |
| ReadyToRun + `TieredCompilation=false` vs ReadyToRun | pass | 136.6 MB | 1,105 / 1,396 | **+227** | 3/16 | 967 / 1,144 |
| composite + `TieredPGO=false` vs composite | pass | 166.9 MB | 828 / 818 | −22 | 8/16 | 654 / 632 |
| the same, `history` scenario run | | | 1,045 / 1,082 | +31 | 5/16 | 782 / 711 |
| trimmed (`PublishTrimmed`, ReadyToRun) | **fail** | 78.7 MB | not measured | | | |

- `startup.window` and `startup.firstDiff` move with `startup.usable` (composite: window −308 ms, first diff −344 ms).
- Interactions do not get slower with composite (`history` scenario, B−A medians): History enter ack −4.1 ms
  (12/16 faster), first row −7.1, diff −4.4, back to Changes −1.0, re-enter −0.9.
- TieredPGO off gains ~90 ms over plain ReadyToRun but nothing consistent on top of composite (8/16 and 5/16 rounds),
  and it gives up profile-guided steady-state code, so it stays on.
- Trimming is not eligible: the trimmer reports 10 IL2026 sites (reflection-based `System.Text.Json` in
  `AppSettings`, `DraftStore` and `GitLocations`; reflection bindings in `Input/CommandBinder`; `AvaloniaXamlLoader`
  in `Shots/ShotRunner`), and every self-check area crashes at start with "Reflection-based serialization has been
  disabled for this application" (trimmed apps turn it off). It would need source-generated JSON contexts and
  compiled bindings in application code. The prototype's zero-warning 56 MB trimmed build predates that code.
- Native AOT was not tried (the prototype could not link it here: no C++ linker).

Raw results: `artifacts/bench/{startup,cold-launch,history}/<A>-vs-<B>/` with `compare-paired.md` (made by
`src/SimpleGit.Desktop/Bench/Compare-Paired.ps1`).

The same configuration is used for Linux and macOS. On Linux it was exercised in the tests below; on macOS the
composite image was never loaded (no Mac). If it misbehaves there, `-p:PublishReadyToRunComposite=false` in
`$PublishProperties` of `build.ps1` falls back to plain ReadyToRun.

## Tests

### Smoke tests (reusable on the exact packages)

```powershell
pwsh packaging/smoke-windows.ps1 artifacts/packages/0.33.0/SimpleGitDesktop-0.33.0-win-x64.zip
sh   packaging/smoke-linux.sh    SimpleGitDesktop-0.33.0-linux-x64.tar.gz [--display xvfb|weston|existing] [--render software] [--quick]
sh   packaging/smoke-macos.sh    SimpleGitDesktop-0.33.0-osx-arm64.zip    # or the .dmg; on a Mac with Apple silicon
pwsh packaging/test-linux.ps1    artifacts/packages/0.33.0/SimpleGitDesktop-0.33.0-linux-x64.tar.gz [-Distros ...] [-Wayland ...]
```

The Windows and Linux smoke tests: package SHA-256 and size against the manifest; unpack into a fresh folder; every
file's size and SHA-256 (and mode on Linux) against the manifest, no extra files; `--selfcheck --area all` from the unpacked files; a
`--shots --area shell` render on a disposable fixture repository; one bench scenario (`cold-launch`) whose trace must
reach `usable` and `end` with exit code 0. Windows also checks the version resources and the icon, and runs the
bench on a private desktop (`Bench/Run-PrivateDesktop.ps1`, `SIMPLE_GIT_DESKTOP_COMPOSITION=redirection`). Linux also runs `ldd` on
every ELF file (fails on "not found"), starts the display server itself and starts the app through the launcher, and
records which OpenGL libraries the app maps. Exit code non-zero on any failure; the working folder is kept on failure.
The self-checks make their fixture with `Shots/New-ChangesFixture.ps1`, which is not part of the package (the
project does not publish it): the smoke tests copy it next to the executable after the manifest check and remove it
afterwards, and they need `pwsh` and `git` on PATH. `test-linux.ps1` runs the Linux smoke test in clean containers
with only the README's runtime packages plus test tools, then `install.sh`/`uninstall.sh` as an unprivileged user.

`smoke-macos.sh` (zip or DMG): the package's SHA-256; for the DMG `hdiutil imageinfo` and `verify`, a read-only
attach hidden from Finder, the `Applications` link, `.VolumeIcon.icns` (equal to the app's icon) and the root folder's
custom-icon flag, then the app copied out; the bundle's version and architecture, `codesign --verify --deep --strict`,
the signature, and Gatekeeper's verdict (`spctl --assess`, reported but not judged: the app is not notarized);
`--selfcheck --area all` from the copied bundle; one `cold-launch` start on the desktop.

A published release has no `.manifest.json` files, so for downloaded files the smoke tests take the release's
`SHA256SUMS` instead (`-Sha256Sums` / `--sha256sums`): they check the package's SHA-256 against it and skip the per-file
checks. `package-test.sh` takes `-` for the manifest and uses the package database's file list. The
**Release smoke test** workflow (`.github/workflows/release-smoke.yml`) runs all of them on GitHub's runners for each
published release, or by hand for any tag (CONTRIBUTING.md, "Continuous integration").

### Record

Written before the project was renamed from Git Worktree Client to Simple Git Desktop; names are as they were then.

The release packages (commit `7935f9f`) were tested by the QA runs, not by this record: the smoke tests, self-check
loops and every workflow result for them are in the QA reports linked above. The record below is the packaging
work's own test of an earlier build with the same packaging and publish configuration.

Packages from commit `308d441` unless noted (the test scripts got better failure output afterwards; the packages did not change). "Pre-commit build" is the same application code and configuration built
an hour earlier from the uncommitted packaging tree (different archive hashes, `.desktop` `Version=1.5`).

**Windows 11 Pro build 26300 (x64), Git 2.46.2.windows.1**, `smoke-windows.ps1` on the final zip:

| Step | Run 1 | Run 2 |
| --- | --- | --- |
| package and 234 file hashes against the manifest, no extra files | pass | pass |
| version resources (`Git Worktree Client`, 0.33.0.0, `0.33.0+308d441…`) and icon | pass | pass |
| `--selfcheck --area all` | **fail**: shell "shortcuts are suspended behind a dialog" (header, changes, settings pass) | pass (72 s) |
| `--shots --area shell` | pass, 108 PNG | pass, 108 PNG |
| `cold-launch` on a private desktop, `GWC_COMPOSITION=redirection` | pass | pass |

The run 1 failure did not repeat: the shell area passed 4 of 4 reruns from the same unpacked folder, and the pre-commit
build passed every step. Before packaging, every eligible publish candidate also passed `--selfcheck --area all` once.

**Linux** in Docker Desktop (WSL 2 kernel 6.18, x86_64, no GPU), `test-linux.ps1`: only the runtime packages above plus
test tools (Xvfb, weston/Xwayland, procps, file, libXtst for the bench input injector, desktop-file-utils, glxinfo,
PowerShell 7.7.0 for the fixture script). libGL came in with Xvfb on every distribution.

| | Ubuntu 24.04.5 LTS | Debian 12 (bookworm) | Fedora 42 |
| --- | --- | --- | --- |
| glibc / Git | 2.39 / 2.43.0 | 2.36 / 2.39.5 | 2.41 / 2.54.0 |
| X servers exercised | Xvfb 21.1.12; weston 13.0.0 headless + Xwayland 23.2.6 | Xvfb 21.1.7 | Xvfb 21.1.22; weston 14.0.1 headless + Xwayland 24.1.11 |
| Rendering, default | GLX on Mesa llvmpipe (LLVM 20.1.2): CPU | GLX on Mesa llvmpipe (LLVM 15.0.6, `swrast_dri`): CPU | GLX on Mesa llvmpipe (LLVM 20.1.8): CPU |
| Rendering, `GWC_RENDER=software` | Skia software, no GL library mapped | same | same |
| hashes, modes, no extra files; `ldd` on 19 ELF files | pass in every run | pass in every run | pass in every run |
| `--selfcheck --area all` (3 rounds) | pass; fail (changes, crash); fail (changes, context menu) | pass; fail (area not recorded: the round 2 script did not print it); fail (changes, crash) | pass ×3 |
| `--shots --area shell` | pass, 108 PNG | pass | pass |
| `cold-launch` through the launcher | pass on Xvfb, Xvfb software, weston/Xwayland | pass on Xvfb, Xvfb software | pass on Xvfb, Xvfb software, weston/Xwayland |
| `install.sh`, `desktop-file-validate`, installed command, upgrade, `uninstall.sh` | pass | pass (after `Version=1.4`; Debian 12 rejects 1.5) | pass |

Round 1 was the pre-commit build (Ubuntu also ran weston/Xwayland then); rounds 2 and 3 the final package.

**The self-check failures are in the application, not in the packaging.** The changes area fails intermittently in two
ways: "the context menu opens with the exact count", and a crash (exit 134): `DiffView.RenderCore` calls
`ComparisonPane.UpdatePosition()`, which sets a `TextBlock` property during the render pass, and Avalonia throws
`InvalidOperationException: Visual was invalidated during the render pass`. That code runs in normal use too, so users
can hit the crash. To rule out the composite image, the changes self-check ran alternately from the package and from a
plain ReadyToRun publish in Ubuntu containers: composite 1 of 12 failed vs plain 0 of 12 one at a time, then
10 of 30 vs 9 of 30 in two containers at once (crashes 4 vs 2). Both configurations fail at the same rate under load. The
smoke tests stay strict: a crash is a real failure, so the QA runs should expect these intermittent failures until the
application is fixed.

**Since that record.** The crash is fixed: the comparison no longer changes a visual from inside a render pass, and no
QA self-check run on any later build crashed. One intermittent self-check failure remains on Linux under load: "the
context menu opens with the exact count" in the changes area failed 5 of 47 self-check runs over the last four builds
(Ubuntu and Debian containers, 1 of 8 on the release build); the diagnostic line shows the menu did not open within
10 s. Right-clicks with real input
opened the menu in every QA pass. The smoke test can therefore still fail on that check; rerun it and compare the
failing line.

**macOS:** static verification only, on Linux in the packager image, during every build (`*.verify.txt`): 20 Mach-O
files, arm64-only (3 thinned from universal), minos 11.0–14.0; Info.plist values above; every code-page hash recomputed;
the seal covers 213 resource files, 19 nested Mach-O files (cdhash) and 212 symlinks with 0 problems; the zip keeps
`-rwxr-xr-x` on the executable and all 212 symlinks; the unzipped copy verifies the same.

## Untested

- **macOS: nothing was run.** The bundle was built and statically verified on Linux only. Untested: that it starts;
  Gatekeeper's reaction to the ad-hoc signature and to the symlinked layout (both first-run paths in the README);
  Apple's `codesign --verify --deep --strict` and `spctl`; the composite ReadyToRun image on macOS; the 14.0 minimum
  (derived from `minos`, never tried on 14); rendering, input, the window chrome (traffic lights) and Git discovery.
- **Windows:** only Windows 11 (build 26300) on this machine; Windows 10 untested. The app's default presentation
  (DirectComposition) on a real, composed desktop was not exercised: every run here used a private desktop with
  `SIMPLE_GIT_DESKTOP_COMPOSITION=redirection`, as the brief requires. SmartScreen behaviour for the unsigned download and the
  R32-to-0.33 settings import on a real profile were not exercised by these tests.
- **Linux:** GPU rendering (containers have no GPU: only Mesa llvmpipe or Skia's software renderer ran); real desktop
  sessions (GNOME, KDE: menu entry and icon display, `StartupWMClass` matching); a native Wayland client (the app has
  only an X11 backend; Wayland was exercised through Xwayland under weston's headless backend); distributions other than
  the three tested; the glibc 2.27 floor on an actually old distribution.
- Byte-for-byte reproducibility of the Linux and macOS packages (only win-x64 was rebuilt and compared).
- The one bench run inside the smoke tests is a functional check, not a measurement.
