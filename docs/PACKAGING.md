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
| `SimpleGitDesktop-<v>-win-x64.msix` | `packaging/windows/msix/build-msix.ps1` | makeappx and makepri from the `Microsoft.Windows.SDK.BuildTools` NuGet package | [Microsoft Store (MSIX)](#microsoft-store-msix) |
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
  the licences; dependencies are declared per format (the Rust packages depend on no Git; the OpenSSL 3 library, libssl3, is the one the network engine needs). `packaging/test-linux-packages.ps1`
  installs, checks, starts, reinstalls and removes each package in clean containers of ten distributions.

SHA256SUMS lists every package and installer in the version folder.

## Microsoft Store (MSIX)

`SimpleGitDesktop-<v>-win-x64.msix` is the Microsoft Store package: the win-x64 zip's files unchanged, plus a
package manifest, images and `resources.pri`. It is **unsigned**: Microsoft signs it after certification, so Store
installs show no SmartScreen prompt. The MSI, zip, DMG and Linux packages do not change.

**Build.** `build.ps1` builds it after the MSI, from the same zip (`-NoInstallers` skips both). On its own:

```powershell
pwsh packaging/windows/msix/build-msix.ps1 -Archive artifacts/packages/0.34.0/SimpleGitDesktop-0.34.0-win-x64.zip -OutputDirectory artifacts/packages/0.34.0
```

It writes the `.msix` and `<msix>.manifest.json` (identity, version, capabilities, aliases, source zip, every added
file with its SHA-256, image sizes) and needs Windows, PowerShell 7.4+ and the .NET SDK; about a minute. The tools
(makeappx, makepri, signtool) come from the `Microsoft.Windows.SDK.BuildTools` NuGet package 10.0.28000.3231, which
the script restores into the NuGet cache on first use (`MsixTools.psm1` pins the package's SHA-512 and each tool's
SHA-256, and checks Microsoft's signature); the Windows SDK is not needed. The script checks the zip against its
manifest, checks each image's pixel size against its name, indexes the images into `resources.pri`, packs with
`makeappx pack` (which validates the manifest against Windows' schemas), unpacks the package again and compares every
file with what it staged, and reads the identity back. The package is not byte-reproducible (makeappx stores the
build time in the zip entries); its files are.

| Item | Value |
| --- | --- |
| Identity name, publisher | `VladimirMoushkov.SimpleGitDesktop`, `CN=BFF2600A-C6FB-4F41-AD04-E5641B8CC5D9` (Partner Center; never change) |
| Publisher display name | Vladimir Moushkov |
| Package family name, Store ID | `VladimirMoushkov.SimpleGitDesktop_07c5drsawp5ha`, `9P031ZHR6D4R` |
| Version | `<major>.<minor>.<patch>.0` from the zip's version (the Store reserves the fourth part); a `-suffix` stays in the file name only |
| Application | Id `SimpleGitDesktop` (never change: pinned tiles use it), `SimpleGitDesktop.exe`, `Windows.FullTrustApplication` |
| Capabilities | `runFullTrust` only (restricted; Partner Center asks why: see below) |
| Alias | `SimpleGitDesktop.exe` (`%LOCALAPPDATA%\Microsoft\WindowsApps`), so `SimpleGitDesktop <checkout>` works in a terminal; a desktop alias of the app's own name, as many Store apps have |
| Devices | `Windows.Desktop`, MinVersion 10.0.17763.0 (1809), MaxVersionTested 10.0.26100.0; x64 |
| Images | `packaging/windows/msix/Assets/`, drawn by `dotnet run packaging/windows/msix/make-assets.cs`: the taskbar and Start sizes (`Square44x44Logo.targetsize-16…256`, plated and unplated) are the `.ico`'s frames byte for byte; tiles and the Store logo at scale 100–400 are rendered from `design/icon/` in their size band. No splash screen (full-trust apps show none). |

The Store needs no `.msixupload`: Partner Center takes the `.msix`, and an `.msixupload` would only add symbols, which
the packages do not ship.

**Running from the package.** What changes for the app, from reading the code (the install test below checks it):

- *Settings and caches.* The app writes `%LOCALAPPDATA%\SimpleGitDesktop\` (settings and drafts; the .NET edition also
  its Git-locations cache). In a package, Windows redirects files the app creates under `%LOCALAPPDATA%` to
  `%LOCALAPPDATA%\Packages\VladimirMoushkov.SimpleGitDesktop_07c5drsawp5ha\LocalCache\Local\…` and shows the app
  both locations merged; it deletes the redirected files when the app is uninstalled. A user moving from the MSI
  starts with the MSI's settings, because the packaged app reads them; settings saved afterwards (written as a new
  file and renamed over `settings.json`) may land in the package's copy, so later changes stay with the edition that
  made them, and uninstalling the Store edition drops its copy while the MSI's file stays. The one-time import of the
  pre-release and R32 settings still reads its files. Turning the redirection off needs another restricted
  capability (`unvirtualizedResources`), so the package does without it.
- *The install folder* (`C:\Program Files\WindowsApps\…`) is read-only. The app writes nothing next to its
  executable; only the headless self-check reads its fixture script there, and `SIMPLE_GIT_DESKTOP_FIXTURE_SCRIPT`
  names another copy.
- *Processes it starts* (hooks, the signing and SSH programs of the user, Explorer, terminals, editors; the .NET edition
  also Git): Windows' documentation says a packaged desktop app's child processes run outside the package's runtime
  environment unless the app asks otherwise, so they see the real `%LOCALAPPDATA%`. Windows Terminal starts through its own alias, in its own package.
- *The file watcher* only reads the opened checkouts and works as in the MSI. The Rust edition looks for no Git program;
  it reads the settings files of Git for Windows and, for hooks, looks for its `sh`. (The .NET edition looked for Git on
  PATH, in `Program Files\Git`, `%LOCALAPPDATA%\Programs\Git` and Scoop.)
- *Updates.* The Store updates this edition: `PackagedApp.IsPackaged` (`Workspace/Platform`) is true in it, so the
  app's own update check never runs there and Settings has no "Check for updates" (the settings self-check confirms
  both inside the package).

**Test locally** (changes machine state while it runs: only with the machine owner's OK). `Test-MsixInstall.ps1`
installs the package for the current user, runs `--selfcheck --area all` through the alias, reports which processes
had package identity and where the app's and its child processes' `%LOCALAPPDATA%` writes went, then removes the
package and checks that the package, its alias and its data folder are gone:

```powershell
pwsh packaging/windows/msix/Test-MsixInstall.ps1 -Package artifacts/packages/0.34.0/SimpleGitDesktop-0.34.0-win-x64.msix
```

The default `-Method Register` needs Developer Mode to be on already (the script never turns it on) and registers the
unpacked package: no certificate, no elevation. `-Method Signed` signs a copy with a throwaway self-signed certificate
whose subject is the publisher and trusts it in `Cert:\LocalMachine\TrustedPeople` (the documented store; two UAC
prompts, add and remove; `-CertificateStore CurrentUser` tries the undocumented per-user store) and installs the signed
copy into `WindowsApps`, the Store's own path. The script refuses to run when the package or its alias already exists,
so it never touches a real Store install.

**Submit** (Partner Center, product 9P031ZHR6D4R; the owner does this):

1. *Packages:* upload the `.msix`. Partner Center reads the identity and version from it; each submission needs a
   higher version than the last.
2. *Properties:* category Developer tools; privacy policy URL
   `https://github.com/vladimirmoushkov/simple-git-desktop/blob/main/docs/PRIVACY.md`; website and support URLs as in
   [docs/store/listing.md](store/listing.md); system requirements: keyboard and mouse.
3. *Age ratings:* the IARC questionnaire. The app has no user-generated content shared with others, no chat, no
   location, no purchases and no ads; the expected result is the lowest rating (3+ / Everyone).
4. *Store listing:* the texts, search terms and the six screenshots in [docs/store/](store/listing.md).
5. *Restricted capability `runFullTrust`:* the answer in [docs/store/listing.md](store/listing.md#submission-options): the
   app reads and writes the repositories the user opens, and starts their hooks and the user's own signing and SSH
   programs, File Explorer, an editor or a terminal.
6. *Notes for certification:* the text in [docs/store/listing.md](store/listing.md#notes-for-certification) (nothing else
   has to be installed).
7. *Pricing:* free.

The Store's Windows App Certification Kit is not available on the build machine. What the build and tests cover of
its checks: the manifest's schema and semantics (`makeappx pack`), package integrity (block map, unpack and compare),
image sizes and the resource index, ASCII file names, the identity against Partner Center (a Workspace test pins it),
no extra capabilities, the app's start-up and its function (the self-checks, from the package with the install
test), and nothing written to the install folder (code read). Not covered: the kit's binary analyses (for example
banned APIs and debug builds of DLLs: the packages are Release builds) and its launch-and-close timing on a clean
machine.

## The Rust edition

The GPUI app in `crates/` (docs/RUST.md) ships in the same packages as the .NET app: the same file names, identities,
icon and layout, so a user upgrades in place. This section says what is the same, what differs, how to build and
where CI does it. Until the .NET app is removed both editions build from one set of scripts.

### What the .NET release ships, and what the Rust edition keeps

| Package | Name | Identity that must not change |
| --- | --- | --- |
| Windows zip | `SimpleGitDesktop-<v>-win-x64.zip`: `SimpleGitDesktop-<v>-win-x64/` with `SimpleGitDesktop.exe`, `licenses/`, `README.txt` | executable name `SimpleGitDesktop.exe` |
| Windows MSI | `SimpleGitDesktop-<v>-win-x64.msi`, per user, `%LOCALAPPDATA%\Programs\Simple Git Desktop` | UpgradeCode `{581FE9CD-B57B-46A2-9B2E-85FF2C05DDF8}`; registry `HKCU\Software\SimpleGitDesktop`; Start menu entry "Simple Git Desktop" |
| Windows MSIX (Store) | `SimpleGitDesktop-<v>-win-x64.msix` | Identity `VladimirMoushkov.SimpleGitDesktop`, publisher `CN=BFF2600A-C6FB-4F41-AD04-E5641B8CC5D9`, application Id `SimpleGitDesktop`, alias `SimpleGitDesktop.exe`, product `9P031ZHR6D4R`, `runFullTrust` |
| macOS zip, DMG | `SimpleGitDesktop-<v>-osx-arm64.zip` (`SimpleGitDesktop-<v>-osx-arm64/Simple Git Desktop.app` and `README.txt`), `.dmg` | bundle id `io.github.vladimirmoushkov.simplegitdesktop`, `CFBundleExecutable` `SimpleGitDesktop`, `SimpleGitDesktop.icns`, volume "Simple Git Desktop" |
| Linux tar.gz | `SimpleGitDesktop-<v>-linux-x64.tar.gz`: `app/SimpleGitDesktop`, launcher `simple-git-desktop`, `share/applications/simple-git-desktop.desktop`, `share/icons/hicolor/<n>x<n>/apps/simple-git-desktop.png`, `install.sh`, `uninstall.sh`, `README.txt` | command, menu entry and icon name `simple-git-desktop` |
| Linux packages | `simple-git-desktop_<v>_amd64.deb`, `simple-git-desktop-<v>-1.x86_64.rpm`, `simple-git-desktop-<v>-1-x86_64.pkg.tar.zst` | package name `simple-git-desktop`; `/opt/simple-git-desktop`, `/usr/bin/simple-git-desktop` |

The icon is `packaging/windows/SimpleGitDesktop.ico` (the C# project's copy has the same bytes) and
`packaging/macos/SimpleGitDesktop.icns`; both editions build their Windows executable, MSI, MSIX and Linux icons from
them. Settings stay in `SimpleGitDesktop` (the Rust app reads the same file), so nothing moves on an upgrade.

What the .NET app keeps beside its executable and the Rust app does not need: the runtime (`SimpleGit.Desktop.dll`,
`*.so`, `*.dylib`, `*.json`; 238 files on Windows), `Shots/New-ChangesFixture.ps1` (test only, not packaged), the native
libraries of SkiaSharp, HarfBuzz and libgit2. The Rust executable embeds its fonts and icons (`assets.rs`) and links
libgit2 statically, so a Rust package holds **one executable plus `licenses/`**, staged by
`python tools/gpui/licences.py stage <folder>` (Python 3 and the repository, no Cargo): `LICENSE`, `NOTICE`,
`THIRD-PARTY-NOTICES.md`, `THIRD-PARTY-LICENSES.txt` (every crate with its licence text, about 1 MB), `Inter-OFL.txt`,
`JetBrainsMono-OFL.txt` and `Lucide-LICENSE.txt`. The Debian `copyright` file inlines the small texts and names
`THIRD-PARTY-LICENSES.txt` with its installed path instead of copying it.

### The executable as a product

- **Name.** Cargo's binary is `simple-git-desktop`; `build.ps1` renames it to `SimpleGitDesktop(.exe)` in the package
  (so `cargo run` and the bench scripts keep working).
- **Profile `dist`** (`Cargo.toml`): `release` (thin LTO, one code generation unit, so the speed is the one the benches
  measure) without debug information and without symbols. `release` keeps `debug = "limited"`, which on Linux and macOS
  would put DWARF into the executable.
- **Windows resources** (`crates/sgd_app/build.rs`, `rc.exe` from the Windows SDK, through the `embed-resource` crate
  that GPUI already uses): the icon as resource 1 (GPUI loads that one for the window class, so the title bar and the
  taskbar show it), and version information: product and description "Simple Git Desktop", file version
  `major.minor.patch.0`, product version `<version>+<commit>` (`SGD_COMMIT`, set by `build.ps1`), company, copyright,
  original file name. The application manifest (per-monitor DPI v2, Common Controls 6, Windows 10, segment heap) is
  GPUI's own: its build script links it into the binary, so a second one here would be a duplicate resource. It has
  no `longPathAware`; Rust's file functions add the `\\?\` prefix themselves, and Git has its own handling.
- **GUI subsystem and the console.** The release executable is a GUI-subsystem program (as the C# one), so it opens no
  console window. The C# app never attached to a console; the Rust app does, for the modes that print: `main.rs`
  calls `cli::attach_parent_console()` when the first argument starts with `-`. It attaches to the parent's console
  (`AttachConsole`) and points only the standard handles that were not redirected at it, so a redirection to a file or
  pipe (the smoke tests) is kept and a terminal shows the text. The future self-check calls it too.
- **`--version` / `-V`** prints `Simple Git Desktop <version> (<commit>)` and exits 0 before GPUI starts (instant, no
  display needed). `--help` prints the usage. Any other argument is the checkout to open, as before.
- **Linux app id.** `WindowOptions.app_id` is `simple-git-desktop`: the X11 class and the Wayland app id, so the menu
  entry (`StartupWMClass=simple-git-desktop`, file name `simple-git-desktop.desktop`) and the window match. (The C#
  app's class was `SimpleGit.Desktop`.)
- **macOS** needs only the bundle files: `Info.plist` and `.icns` from `packaging/macos/`, the executable (arm64 only;
  `LSMinimumSystemVersion` is its `minos`). **Linux** needs the `.desktop` file and icons and the runtime libraries
  below.

### The scripts

`packaging/build.ps1` has a parameter `-Edition csharp|rust` (default `csharp`: the .NET path is unchanged). One script
with a branch, rather than a second script, because everything after "publish" is shared: the layout of each package,
the deterministic zip and tar.gz, the manifest (`edition: rust`, `rustVersion`, `cargoProfile` instead of the .NET
facts), SHA256SUMS and the installers, which read the portable package and its manifest and so did not need to know
the edition (the Linux installer picks `packaging/rust/nfpm.yaml` for the dependency lists and a text without .NET).

```powershell
pwsh packaging/build.ps1 -Edition rust                    # the system's own package(s), into artifacts/packages/<version>/
pwsh packaging/build.ps1 -Edition rust -Runtime linux-x64 -Binary target/dist/simple-git-desktop -NoDocker
pwsh packaging/build.ps1 -Edition rust -NoInstallers      # only the portable package
```

The Rust app cannot be cross-compiled (GPUI links the system's graphics and windowing libraries), so `-Runtime all`
means the system the script runs on, and another `-Runtime` is refused unless `-Binary` names a finished executable.
The version is `[workspace.package] version` in `Cargo.toml`. The build is
`cargo build --profile dist --locked -p sgd_app` with `SGD_COMMIT` and path remapping
(`--remap-path-prefix` of the checkout and of `CARGO_HOME`, and the same for the C code through the target's own
`CFLAGS_<target triple>` variable, so no build machine's folder is in the executable). OpenSSL's configure writes its
build folder into libcrypto as text, which neither remapping reaches: `packaging/clear-build-paths.ps1` overwrites those
strings with underscores of the same length and fails the build if a folder is left.

| System | Built | Tools |
| --- | --- | --- |
| Windows | zip (`Write-DeterministicZip`), MSI (`installers/windows.ps1`: WiX 5.0.2 from `.config/dotnet-tools.json`, ICE validation, administrative unpack compared with the zip), MSIX (`windows/msix/build-msix.ps1`: makeappx and makepri from the NuGet package) | the same as for .NET; nothing is installed |
| Linux | tar.gz, then `.deb`, `.rpm` and Arch package with nFPM in Docker (`installers/linux.ps1`, `build-packages.sh`: each package unpacked with its own tool and compared file by file) | the executable is built in a `debian:12` container (`packaging/rust/linux-build.sh`) so it needs glibc 2.36 at most |
| macOS | `packaging/rust/macos-sign-and-zip.sh`: one arm64 Mach-O, ad-hoc `codesign`, verified, zipped, unzipped and started with `--version`; `packaging/rust/macos-dmg.sh`: `hdiutil` image with an Applications link and the volume icon, attached read-only, verified and started with `--version` | the Mac's own tools, no Docker, no rcodesign |

Differences from the .NET macOS path: no thinning, no `Contents/Resources/app` symlinks (those existed for the .NET
host, which resolves the main assembly's symlink), licences in `Contents/Resources/licenses`, signing with Apple's
`codesign` instead of `rcodesign` and `check-seal.py`, and a DMG without a window layout (`.DS_Store` needs Finder's
scripting): it opens as a plain list.

The Linux runtime libraries (`packaging/rust/runtime-packages.txt`, `nfpm.yaml`): glibc, libgcc, fontconfig, FreeType,
libxkbcommon (and its X11 part), libxcb, libX11-xcb, the Wayland client library and the Vulkan loader (`libvulkan1`;
Mesa's Vulkan drivers recommended). The first two groups are linked, the last two are loaded at run time. These are the
best list from reading GPUI's crates: `packaging/rust/linux-package-test.sh` installs each package in a clean container
of its distribution and fails when `ldd` finds a missing library or a run-time library is not installed, so the first CI
run corrects the list.

### CI

`.github/workflows/rust-packages.yml` (manual, version tags, and pull requests that touch `packaging/`) builds the
packages of each system on its runner and uploads them as artifacts (`rust-packages-<system>`, 14 days):

- **Windows**: `build.ps1 -Edition rust` (dist build, zip, MSI, MSIX), then `smoke-windows.ps1 -Edition rust` on the zip.
- **Linux**: the executable in Debian 12 (`linux-build.sh`), `build.ps1 -Edition rust -Binary ... -NoDocker` (tar.gz and
  the three packages), the install test of each package in `ubuntu:24.04`, `debian:12`, `fedora:45` and
  `archlinux:latest`, then `smoke-linux.sh --edition rust` on Xvfb with Mesa's software Vulkan driver.
- **macOS**: `build.ps1 -Edition rust` (which starts the unzipped bundle and the one inside the DMG with `--version`),
  then `smoke-macos.sh --edition rust` on the zip and the DMG (including one cold-launch start on the runner's desktop).

### Smoke tests

`smoke-windows.ps1`, `smoke-linux.sh` and `smoke-macos.sh` take Rust packages (the edition comes from the manifest, the
files, or `-Edition` / `--edition`). Steps 1 to 3 (package against manifest or SHA256SUMS, every file, resources or
bundle, `ldd`, signature) are shared. For the Rust edition the rest is: `--version` (exit 0, the package's version),
the licences present, nothing else beside the executable, and one start of the `cold-launch` bench scenario on a
disposable repository (private desktop on Windows, Xvfb on Linux, the desktop of a Mac) that must reach `usable` and
`end` in the trace. Before that start, the scripts run `--selfcheck --area all` from the packaged executable (the view
tests' own steps, on GPUI's test platform without a Git program: no window, temporary settings, a private Git configuration; see
docs/RUST.md, "Headless self-checks and renders") and, on Windows and macOS, `--shots --area shell` (PNG files of
windows that are never shown; a missing PNG fails the step). On Linux the render is skipped with a note: GPUI 0.3.0
cannot read a Linux window back as an image. `-WithSelfCheck` / `--with-selfcheck` are accepted and do nothing
(the self-check always runs; `--quick` on Linux skips it). The release workflow (`release-smoke.yml`) runs these
steps on a published Rust release (see "Publishing a release").

### Publishing a release

A Rust release is made by hand from the artifacts of the tag's `rust-packages.yml` run (nothing is published by a
workflow), as a **pre-release** first; `release-smoke.yml` then tests the published files.

**Names for 1.0.0-rc.1.** `packaging/build.ps1` and `installers/linux.ps1` keep a pre-release's suffix, and the Debian,
RPM and Arch versions spell it their own way (`~` sorts a pre-release before the release in Debian and RPM; pacman has no
`~`, so the suffix follows the digits). The release carries eight packages and a `SHA256SUMS`:

| Package | File on the release |
| --- | --- |
| Windows zip, MSI | `SimpleGitDesktop-1.0.0-rc.1-win-x64.zip`, `SimpleGitDesktop-1.0.0-rc.1-win-x64.msi` |
| Linux tar.gz | `SimpleGitDesktop-1.0.0-rc.1-linux-x64.tar.gz` |
| Debian, Ubuntu | `simple-git-desktop_1.0.0.rc.1_amd64.deb` (built as `…1.0.0~rc.1_amd64.deb`) |
| Fedora | `simple-git-desktop-1.0.0.rc.1-1.x86_64.rpm` (built as `…1.0.0~rc.1-1.x86_64.rpm`) |
| Arch | `simple-git-desktop-1.0.0rc.1-1-x86_64.pkg.tar.zst` |
| macOS zip, DMG | `SimpleGitDesktop-1.0.0-rc.1-osx-arm64.zip`, `SimpleGitDesktop-1.0.0-rc.1-osx-arm64.dmg` |
| Checksums | `SHA256SUMS`: one line per file above, `<sha256>  <name>`, LF |

GitHub changes characters it does not accept in an asset name (a `~` becomes `.`), which would leave the `SHA256SUMS` line
and the asset with different names. So `publish-release.ps1` names those two files with the `.` itself and writes the
`SHA256SUMS` over the names the release has; a package manager does not read the version from the file name. The
Microsoft Store's MSIX (`SimpleGitDesktop-1.0.0-rc.1-win-x64.msix`) is **not** on the release: it is unsigned until the
Store signs it. The script puts it in `<output>/store/` for Partner Center. The `.manifest.json` files are not on the
release either (the smoke tests take the `SHA256SUMS` instead).

**One command runs the steps** (the maintainer runs it; nothing runs it by itself):

```
pwsh packaging/release.ps1 -Version 1.0.0-rc.2                      # a dry run: what each stage would do
pwsh packaging/release.ps1 -Version 1.0.0-rc.2 -Run                 # up to the push, which it does not do
pwsh packaging/release.ps1 -Version 1.0.0-rc.2 -Run -ApprovePush    # and so on, one switch for each step others see
```

Without `-Run` nothing is changed or sent: the read-only checks run and every stage says what it would do. A stage
marked below with a switch runs only when that switch is given; without it the script stops there (exit code 2). A
failed stage says why and what to do next (exit code 1). What is done is recorded in
`artifacts/release/v<version>/state.json`, so the same command goes on where it stopped, and a finished stage does
nothing. No outward step is retried by itself.

| Stage | What it does | Switch |
| --- | --- | --- |
| `preflight` | On `main`; no uncommitted change to a tracked file (untracked files are listed: a push does not send them); `origin/main` is an ancestor; LF endings; the version is `Cargo.toml`'s; `CHANGELOG.md` has its section and nothing under Unreleased; the text of the release (`notes.md` when it is there, else the section) is not longer than GitHub takes, and neither has a place left to fill (`TO FILL`, `DATE`, `<tag>`, `[to be added`); the tag is free; the licences check; the suites and benchmarks records (below); `gh` signed in | |
| `notes` | The `CHANGELOG.md` section becomes `notes.md`; edit it there if you like | |
| `sweep-commits` | Searches what the push would send, and the notes, for private text (AGENTS.md, "Pushing to GitHub") | |
| `push` | `git push origin <commit>:refs/heads/main`, a fast-forward only | `-ApprovePush` |
| `ci` | Waits for the `CI` and `Rust` runs of the commit | |
| `tag` | Tags the commit and pushes the tag, which starts `rust-packages.yml` | `-ApproveTag` |
| `packages` | Waits for that run | |
| `assemble` | `publish-release.ps1` without `-Create`: downloads, checks, writes `SHA256SUMS`, puts the MSIX aside | |
| `sweep-packages` | Unpacks every package and searches it (the DMG is not unpacked: the Mac job checks that its app is the zip's) | |
| `prerelease` | `publish-release.ps1 -Create`: the pre-release | `-ApprovePrerelease` |
| `smoke` | Waits for the release smoke test | |
| `latest` | `gh release edit <tag> --prerelease=false --latest` | `-ApproveLatest` |
| `store` | Copies the MSIX to `-StoreDirectory` and prints its SHA-256; the owner submits it | |
| `install` | Installs the released MSI over this PC's copy. While the app runs it stops and asks: it never closes it | `-ApproveInstall` |
| `verify-installed` | The installed files are the released zip's; the version; no code that starts Git (`tools/nogit`), and the process gate for startup, refresh, History, a file selection and a self-check | |

**The records preflight wants**, in `artifacts/nogit/suites/records`:

- `<commit>.txt`: the full suites and self-checks passed for that commit (written by the night's suites script). Steps
  that passed only on their second try are printed, and need `-AcceptFlaky` with exactly their names.
- `bench-<commit>.txt`: made from the benchmark runner's logs with
  `pwsh packaging/release.ps1 -Version <v> -RecordBenchmarks <log folder>`. Every cell of
  `packaging/release-cells.txt` must be there, every ratio to Git at most 1.00, and that list marked final.

Both must be of the released commit. The one exception, printed when it applies: the commits since change only
`CHANGELOG.md` and files under `docs/`, and none of those is compiled into the app. A version change is a change like
any other, so make it before the night's runs.

**The privacy sweep** matches the local, ignored pattern file `artifacts/handoff/privacy-pattern.txt`, GitHub tokens,
user folders and addresses (not the reserved ones such as `example.com`), in the messages and added lines of the
outgoing commits, in the notes and in the unpacked packages. It reports places, never the matched text. Names that are
public on purpose (a copyright line) go, one regular expression a line, into `artifacts/handoff/privacy-accepted.txt`,
also local; the project's own GitHub page is accepted without it. Addresses and user folders are not looked for in
`third_party` and `licenses`.

The sign-in is the one of `GH_CONFIG_DIR` (by default `%USERPROFILE%\.local-secrets\gh-simple-git-desktop`, with
`gh.exe` in its `bin` folder); the token is never read or printed. `pwsh packaging/test-release.ps1` tests every stage,
a failure at each, and resuming, with a fake `gh` and a local repository as the remote.

**By hand**, what the script does not do: submit the MSIX in the store folder to Partner Center, with a version above
the last submission; and, if a package turns out broken, delete that asset, put a note at the top of the release notes
and fix it in a patch release. Never move or reuse a tag (AGENTS.md, "Releases"). To run the smoke test again:
`gh workflow run release-smoke.yml -f tag=v1.0.0-rc.1` (a tag is required: the latest-release default ignores
pre-releases). GitHub keeps the packages workflow's artifacts 14 days.

**What the release smoke test does for a Rust release.** The `release` job tells the editions apart: 1.0.0 and later, pre-releases included, is
Rust, and the tag's sources must agree (a `Cargo.toml` at the root; a disagreement stops the run, and `-f edition=rust` or
`csharp` chooses by hand). For Rust there is no fixture script download, the smoke scripts run with `-Edition rust` /
`--edition rust`, and:

- **Windows:** `smoke-windows.ps1 -Edition rust` on the zip; then the MSI installed per user (`msiexec /i /qn`), the
  installed `SimpleGitDesktop.exe` with `--version` and `--selfcheck --area all` (no `Shots` folder), and `msiexec /x`, after
  which the install folder, `HKCU\Software\SimpleGitDesktop`, the Start menu entry and the Apps list entry must be gone.
- **Linux:** `smoke-linux.sh --edition rust --display xvfb` on the tar.gz (after installing Xvfb and the Ubuntu 24.04
  library list of `packaging/rust/runtime-packages.txt`), and `rust/linux-package-test.sh` for the deb (Ubuntu 24.04,
  Debian 12), rpm (Fedora 45) and Arch package, each in a clean container.
- **macOS:** `smoke-macos.sh --edition rust` on the zip and on the DMG (no PowerShell needed).

The .NET editions (0.34.x and earlier) keep their steps, for a run on an older tag. Known limits: the Windows zip's
cold-launch step uses the bench runner from the checkout's `src/SimpleGit.Desktop/Bench`, so the C# sources must stay in
the tree until `smoke-windows.ps1` has its own; and the first run is the first time the MSI is installed and started
by a script.

### Not done yet

- **Signing.** None of the Rust packages is signed, as for .NET: SignPath declined for now and there is no Apple
  notarisation (AGENTS.md, "Releases"). Only the Store's MSIX is signed, by Microsoft.
- **Store.** A Store submission needs a version above the last submitted one (each needs a higher version); the
  MSIX of a Rust build is made the same way and has not been installed (the install test needs the owner's OK).

### Built and checked on Windows (2026-12-11)

From commit `0d9f270` (after the licence staging) on Windows 11 (build 26300), rustc 1.100.0,
`pwsh packaging/build.ps1 -Edition rust -Runtime win-x64` (the dist build took about 20 minutes with two jobs on a busy
machine):

| File | Size | Files | SHA-256 |
| --- | ---: | ---: | --- |
| `SimpleGitDesktop-0.34.3-win-x64.zip` | 13.7 MB | 9 | `d94d267a3b2bd30d48e8ad89d2f71cd0aac5be6f26a278f457efac5bd288e14f` |
| `SimpleGitDesktop-0.34.3-win-x64.msi` | 11.8 MB | 9 | `03217c1dfe17f7542feb62d4e54b02ad19e845570c66eec515ad87f7aa8161af` |
| `SimpleGitDesktop-0.34.3-win-x64.msix` | 14.5 MB | 49 (9 and 40 Store files) | `1ef4f858d031082b6191cbf920338242f6cc7d326061fa28032bff0b252f84b0` |

(The .NET 0.34.1 files: zip 68.4 MB, MSI 55.2 MB, MSIX 70.9 MB, 238 files each.) The zip holds `SimpleGitDesktop.exe`,
`README.txt` and the seven files of `licenses/`. The checks that passed:

- the MSI's ICE validation (the same two accepted warnings as before) and its administrative unpack (`msiexec /a`,
  nothing installed) holding exactly the zip's files, byte for byte; the MSIX's `makeappx pack` validation, unpack and
  comparison, and its identity (`VladimirMoushkov.SimpleGitDesktop`, version `0.34.3.0`);
- `smoke-windows.ps1 -Edition rust` on the zip: manifest, resources (product "Simple Git Desktop", version
  `0.34.3+0d9f270b12`, icon), `--version`, licences, one executable, and a `cold-launch` start on a private desktop
  that reached `usable` and exited 0 (the self-check and the render steps were added after this run, see "Smoke tests");
- the executable holds no build-machine path: no user folder, checkout or `.cargo` string, in ASCII or UTF-16. (The
  first build had `C:\Users\...\.cargo\...` in the C code of libgit2 and tree-sitter, `__FILE__` in assertions;
  `/d1trimfile` through `CFLAGS` removed them, `-ffile-prefix-map` does the same on Linux and macOS.)

Not run on this machine: the Linux and macOS packages (they need Linux and a Mac; CI builds them), an MSI or MSIX
install (needs the owner's OK), the console attach of `--version` in a real terminal (the smoke test redirects the
output, which the code keeps).

## Published release (0.34.1)

The files on the GitHub release `v0.34.1` (the latest release), built by `packaging/build.ps1` from commit `9436f2f`
(the tag) on Windows 11 with Docker. All: .NET runtime 10.0.15 (self-contained), Avalonia 12.2.1, ReadyToRun
composite. The Files column counts the files and links each package holds or installs; the macOS bundle has 19 more
links than in 0.34.0 (the native libraries, linked into `Contents/Resources/app`).

| File | Size | Files | SHA-256 |
| --- | ---: | ---: | --- |
| `SimpleGitDesktop-0.34.1-win-x64.msi` | 55.2 MB | 238 | `cca192fa53fcbe0377a7e2277795fa6c750b072f541770c7db7480f1b9f2b82a` |
| `SimpleGitDesktop-0.34.1-win-x64.zip` | 68.4 MB | 238 | `0211e60e63f06434138155350194fba40b535b3693610a27d79e24d105702d30` |
| `SimpleGitDesktop-0.34.1-osx-arm64.dmg` | 60.8 MB | 474 | `1ba6c7fda79b2bb56ec588f85b9f95fa7ecd0afefe5f8922f162b8644e03f090` |
| `SimpleGitDesktop-0.34.1-osx-arm64.zip` | 60.5 MB | 472 | `5d496385885c90de83620cafbc2d2a7879a33fa771bc25a7313413b69a3ca518` |
| `SimpleGitDesktop-0.34.1-linux-x64.tar.gz` | 66.6 MB | 248 | `4587b982d87c1f3b8cbbbb00d6077f75b061248964752c848ff3f7a39a26266a` |
| `simple-git-desktop_0.34.1_amd64.deb` | 58.2 MB | 249 | `124371aa8d05c4e35eb1e7ad12fadb944615d9ec46d9f949991c8caa245b7922` |
| `simple-git-desktop-0.34.1-1.x86_64.rpm` | 58.3 MB | 252 | `ae2bad6505a0d45fc5ddecca9631e76dcc5cba639f21de0a7b75f3da3c2c544c` |
| `simple-git-desktop-0.34.1-1-x86_64.pkg.tar.zst` | 51.6 MB | 252 | `0238c7e831f558d28f13ac50e21d315050529f60c1dd9cb6b3be494b1274b19d` |

The Microsoft Store package `SimpleGitDesktop-0.34.1-win-x64.msix` (70.9 MB; SHA-256
`c20f4f9bd5ef9cc2866baaad8193828c32eb33139b1a112aef5e335d57beb889`) was built in the same run for Partner Center and is not on the
GitHub release.

0.34.1 was published as a pre-release first, so the release smoke test could start the packaged app on a Mac before it
became the latest release. Its runs (48268353110, and 48271646870 with the corrected `packaging/smoke-macos.sh` from
`80f69e5`): Windows and all four Linux packages passed. On macOS the zip and the DMG start, are usable after about 1.9 s,
and the DMG passed all six self-check areas. What still failed was the test tooling, fixed on `main` after the tag
(`80f69e5`): the smoke script put the self-check's fixture where the app does not look, the cold-launch run created an
input injector macOS does not have (exit 1 after the window was usable), and two dialogs of the header check came at
153 and 188 ms on the macOS runner against the 150 ms then required. CI passed on all three systems on `9436f2f`.

## Published release (0.34.0)

The files on the GitHub release `v0.34.0`, built by `packaging/build.ps1` from commit `0dd4d7b` (the tag) on Windows 11
with Docker. All: .NET runtime 10.0.15 (self-contained), Avalonia 12.2.1, ReadyToRun composite. The Files column counts the files and links each package holds or installs.

| File | Size | Files | SHA-256 |
| --- | ---: | ---: | --- |
| `SimpleGitDesktop-0.34.0-win-x64.msi` | 55.2 MB | 238 | `b8197dc996a46b7a86d69090287f46924caa5dcc59e9948b418dc78bf8677500` |
| `SimpleGitDesktop-0.34.0-win-x64.zip` | 68.4 MB | 238 | `e219fef05eb84e3c747ff9699770ea2d8701e28015b5271620552eac52e662f0` |
| `SimpleGitDesktop-0.34.0-osx-arm64.dmg` | 60.8 MB | 455 | `85b1bfca0c79e88b28d71dd060133f62ac28b44911f372fd4fe041f9d362a11b` |
| `SimpleGitDesktop-0.34.0-osx-arm64.zip` | 60.5 MB | 453 | `933a954208ac4e15df37688e6a062deb7703a68260264f1249e075741daefd28` |
| `SimpleGitDesktop-0.34.0-linux-x64.tar.gz` | 66.6 MB | 248 | `b4542a60de90bd18a307ca470f77645b86025f7d295b5019f3c9eb2e54bfeffd` |
| `simple-git-desktop_0.34.0_amd64.deb` | 58.2 MB | 249 | `6a79bdd230173c56f9f9e3279be08587a3b07d05e0e12410911a40b074ef67e7` |
| `simple-git-desktop-0.34.0-1.x86_64.rpm` | 58.3 MB | 252 | `06b03ef45d8b1879ed5ec7b1ab0ace614719a00062c0bab1fb62e1e2236347d9` |
| `simple-git-desktop-0.34.0-1-x86_64.pkg.tar.zst` | 51.6 MB | 252 | `15c379197fa5c241be3185e148eab087144565922521f6124f618d50430916bd` |

The Microsoft Store package `SimpleGitDesktop-0.34.0-win-x64.msix` (70.9 MB: the zip's 238 files and 40 Store
files; SHA-256 `2148e3552259c2319726c266dd85c86b22da2fc306854f9bde8bdf16f1a5ce2a`) was built in the same run for
Partner Center. It is not on the GitHub release: it is unsigned until the Store signs it, so it would not install from
there.

Before the release, CI passed on Windows x64, Linux x64 and macOS on Apple silicon (macOS 15) with Git 2.56.1 (run
48249620122 on `0dd4d7b`): the build, both test suites and `--selfcheck --area all`. It was the first run of the app on
a Mac.

The release smoke test then started the packaged app on a Mac for the first time: the macOS zip and DMG stopped at
once ("You must install .NET to run this application"), as those of 0.33.0 had. Both were removed from the release
and from `v0.33.0`; 0.34.1 fixes the bundle (`packaging/macos/sign-and-zip.sh`). Windows and all four Linux packages
passed the smoke test.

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
