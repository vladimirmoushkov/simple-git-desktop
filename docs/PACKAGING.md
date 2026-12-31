# Packaging

Release packages of Simple Git Desktop for Windows x64, Linux x64 and macOS on Apple silicon. Each system builds its
own packages; `.github/workflows/rust-packages.yml` builds all three.

A statement or command marked *not tried* was read from the scripts and workflows and has not been run as written here.

## Build

```powershell
pwsh packaging/build.ps1                          # this system's packages, into artifacts/packages/<version>/
pwsh packaging/build.ps1 -NoInstallers            # only the portable package
pwsh packaging/build.ps1 -Runtime linux-x64 -Binary target/dist/simple-git-desktop -NoDocker   # pack a finished executable
```

*Not tried.* The version is `[workspace.package] version` in `Cargo.toml`; `-Version` overrides it. The app cannot be
cross-compiled, so `-Runtime` other than the system's own needs `-Binary`.

Needs:

- PowerShell 7.4+, Git, Python 3, and the Rust toolchain of `rust-toolchain.toml`.
- Windows: the Windows SDK (`rc.exe`), Perl for OpenSSL (`OPENSSL_SRC_PERL`, as in the workflow), `bash` on PATH, and
  the .NET SDK of `global.json` for the MSI and the MSIX tools.
- Linux: Docker for the archive check and the installers (`-NoDocker` runs the archive check natively; the installers
  still need Docker). The release executable is built in a `debian:12` container (`packaging/rust/linux-build.sh`), so
  that it needs glibc 2.36 at most.
- macOS: the Mac's own tools. No Docker.

For each system the script:

1. unless `-Binary` is given: checks that no test-only feature is built in (`tools/nogit/check-test-features-off.sh`),
   runs `cargo build --profile dist --locked -p sgd_app` with `SGD_COMMIT` and with the checkout's and Cargo's folders
   rewritten in Rust and C code, and overwrites the build folders that OpenSSL writes into libcrypto
   (`packaging/clear-build-paths.ps1`, which fails the build if one is left);
2. names the executable `SimpleGitDesktop(.exe)` and stages `licenses/` with `tools/gpui/licences.py`;
3. lays out the package, writes the archive in a fixed order with the commit time on every entry, writes
   `<package>.manifest.json`, builds the installers and writes `SHA256SUMS`.

## What ships

| Package | Name | Identity that must not change |
| --- | --- | --- |
| Windows zip | `SimpleGitDesktop-<v>-win-x64.zip`: `SimpleGitDesktop.exe`, `licenses/`, `README.txt` | executable name `SimpleGitDesktop.exe` |
| Windows MSI | `SimpleGitDesktop-<v>-win-x64.msi`, per user, `%LOCALAPPDATA%\Programs\Simple Git Desktop` | UpgradeCode `{581FE9CD-B57B-46A2-9B2E-85FF2C05DDF8}`; registry `HKCU\Software\SimpleGitDesktop`; Start menu entry "Simple Git Desktop" |
| Windows MSIX (Store) | `SimpleGitDesktop-<v>-win-x64.msix` | see [Microsoft Store (MSIX)](#microsoft-store-msix) |
| macOS zip, DMG | `SimpleGitDesktop-<v>-osx-arm64.zip` (`Simple Git Desktop.app` and `README.txt`), `.dmg` | bundle id: `$BundleId` in `packaging/build.ps1`; `CFBundleExecutable` `SimpleGitDesktop`, volume "Simple Git Desktop" |
| Linux tar.gz | `SimpleGitDesktop-<v>-linux-x64.tar.gz`: `app/`, `simple-git-desktop`, `share/`, `install.sh`, `uninstall.sh`, `README.txt` | command, menu entry and icon name `simple-git-desktop` |
| Linux packages | `.deb`, `.rpm`, Arch `.pkg.tar.zst` | package name `simple-git-desktop`; `/opt/simple-git-desktop`, `/usr/bin/simple-git-desktop` |

A package holds one executable and `licenses/` (`LICENSE`, `NOTICE`, `THIRD-PARTY-NOTICES.md`,
`THIRD-PARTY-LICENSES.txt`, `Inter-OFL.txt`, `JetBrainsMono-OFL.txt`, `Lucide-LICENSE.txt`): the fonts and icons are
embedded and libgit2 is linked statically. The icons are `packaging/windows/SimpleGitDesktop.ico` and
`packaging/macos/SimpleGitDesktop.icns`. Settings are in the `SimpleGitDesktop` folder of each system, the same as in
earlier releases.

## The executable

- Cargo's binary is `simple-git-desktop`; packages hold it as `SimpleGitDesktop(.exe)`.
- The `dist` profile (`Cargo.toml`) is `release` without debug information and symbols.
- Windows resources (`crates/sgd_app/build.rs`): the icon, and version information with the product version
  `<version>+<commit>`. The application manifest is GPUI's own.
- The Windows executable is a GUI program. It attaches to the parent's console when the first argument starts with `-`.
- `--version` prints `Simple Git Desktop <version> (<commit>)`; `--help` prints the usage.
- Linux window class and Wayland app id: `simple-git-desktop`, as in the menu entry's `StartupWMClass`.
- macOS: one arm64 Mach-O; `LSMinimumSystemVersion` is set to its `minos`.

## Manifest

`<package>.manifest.json` (schema `simplegit-package-manifest/1`): product, version, runtime, commit (and whether the
tree had uncommitted changes), commit and build time, build host, Rust version, Cargo profile, executable path, package
file, size and SHA-256, file count, unpacked size, and one line per archived file `{"path","size","sha256","mode"}`.
Windows adds the version resources read back, Linux the glibc floor, macOS the bundle identifier and the signature type.
The DMG, MSI, MSIX and Linux packages have their own manifests with their source package.

## Installers

| Installer | Script | Tool | Notes |
| --- | --- | --- | --- |
| `.msi` | `packaging/installers/windows.ps1` | WiX 5.0.2 (`.config/dotnet-tools.json`) | [packaging/windows/INSTALLER.md](../packaging/windows/INSTALLER.md) |
| `.msix` | `packaging/windows/msix/build-msix.ps1` | makeappx and makepri (NuGet) | [Microsoft Store (MSIX)](#microsoft-store-msix) |
| `.dmg` | `packaging/rust/macos-dmg.sh` | `hdiutil` | [packaging/macos/INSTALLER.md](../packaging/macos/INSTALLER.md) |
| `.deb`, `.rpm`, Arch | `packaging/installers/linux.ps1` | nFPM in the `simplegit-nfpm:1` image | [packaging/linux/INSTALLER.md](../packaging/linux/INSTALLER.md) |

Every installer holds the portable package's application files unchanged.

## Microsoft Store (MSIX)

The Store package is the win-x64 zip's files with a manifest, images and `resources.pri`. It is unsigned; the Store
signs it. `build.ps1` builds it after the MSI. On its own (*not tried*):

```powershell
pwsh packaging/windows/msix/build-msix.ps1 -Archive artifacts/packages/<v>/SimpleGitDesktop-<v>-win-x64.zip -OutputDirectory artifacts/packages/<v>
```

It needs Windows, PowerShell 7.4+ and the .NET SDK. The tools come from the `Microsoft.Windows.SDK.BuildTools` NuGet
package, whose version and hashes `MsixTools.psm1` pins. The script checks the zip against its manifest and each image
against its name, packs, unpacks again and compares every file. The package is not byte-reproducible; its files are.

| Item | Value |
| --- | --- |
| Identity name, publisher | `VladimirMoushkov.SimpleGitDesktop`, `CN=BFF2600A-C6FB-4F41-AD04-E5641B8CC5D9` (Partner Center; never change) |
| Publisher display name | Vladimir Moushkov |
| Package family name, Store ID | `VladimirMoushkov.SimpleGitDesktop_07c5drsawp5ha`, `9P031ZHR6D4R` |
| Version | `<major>.<minor>.<patch>.0`; a `-suffix` stays in the file name only |
| Application | Id `SimpleGitDesktop` (never change), `SimpleGitDesktop.exe`, `Windows.FullTrustApplication` |
| Capabilities | `runFullTrust` only |
| Alias | `SimpleGitDesktop.exe` |
| Devices | `Windows.Desktop`, MinVersion 10.0.17763.0, x64 |
| Images | `packaging/windows/msix/Assets/`, drawn by `dotnet run packaging/windows/msix/make-assets.cs` |

**Running from the package** (from reading the code and Windows' documentation, *not tried*):

- Files the app creates under `%LOCALAPPDATA%` (settings, drafts) may be kept in the package's own folder and are
  removed with the app.
- The install folder is read-only; the app writes nothing beside its executable.
- Hooks and the user's signing and SSH programs that the app starts run outside the package and see the real
  `%LOCALAPPDATA%`.
- The Store updates this edition, so the app offers no update check in it.

**Test locally** (installs for the current user while it runs: only with the machine owner's OK; *not tried*):

```powershell
pwsh packaging/windows/msix/Test-MsixInstall.ps1 -Package artifacts/packages/<v>/SimpleGitDesktop-<v>-win-x64.msix
```

It installs the package, runs `--selfcheck --area all` through the alias, has the person make one commit to see where a
child process writes under `%LOCALAPPDATA%` (`-SkipChildWrite` leaves that step out, and the result then says
`not run`), and removes everything it added. `-Method Register` (default) needs
Developer Mode on already; `-Method Signed` trusts a throwaway certificate. It refuses to run when the package or the
alias exists.

**Submit** (Partner Center; the owner does this):

1. Upload the `.msix`. Each submission needs a higher version than the last.
2. Category Developer tools; privacy policy `https://github.com/vladimirmoushkov/simple-git-desktop/blob/main/docs/PRIVACY.md`.
3. Age rating questionnaire: no shared content, chat, location, purchases or ads.
4. Store listing: [docs/store/listing.md](store/listing.md).
5. Reason for `runFullTrust`: the answer in [docs/store/listing.md](store/listing.md#submission-options). The app reads
   and writes the repositories the user opens, and starts their hooks and the user's own signing and SSH programs, File
   Explorer, an editor or a terminal.
6. Notes for certification: the text in [docs/store/listing.md](store/listing.md#notes-for-certification).

## Linux runtime libraries

`packaging/rust/runtime-packages.txt` and `packaging/rust/nfpm.yaml`: glibc, libgcc, fontconfig, FreeType,
libxkbcommon (and its X11 part), libxcb, libX11-xcb, the Wayland client library, OpenSSL 3 and the Vulkan loader. The Arch package asks
for OpenSSL 3 by its libraries (`libssl.so=3-64`, `libcrypto.so=3-64`), because Arch's `openssl` is version 4. The `.rpm`
asks by library name too, which on Fedora 45 (its `openssl-libs` is version 4) brings `openssl3-libs`. The tar.gz can't
ask: its README names both packages. A Vulkan driver is recommended. `packaging/rust/linux-package-test.sh` installs each
package in a clean container and fails when `ldd` finds a missing library.

## CI

`rust-packages.yml` (manual, version tags, and pull requests that touch `packaging/`) builds each system's packages,
runs the smoke test (and on Linux the install tests) and uploads `rust-packages-<system>` artifacts, kept 14 days.

## Smoke tests

```powershell
pwsh packaging/smoke-windows.ps1 artifacts/packages/<v>/SimpleGitDesktop-<v>-win-x64.zip
sh packaging/smoke-linux.sh SimpleGitDesktop-<v>-linux-x64.tar.gz --display xvfb
sh packaging/smoke-macos.sh SimpleGitDesktop-<v>-osx-arm64.zip     # or the .dmg
```

*Not tried.* All check the package against its manifest (a downloaded release: against `SHA256SUMS`, with
`-Sha256Sums` / `--sha256sums`), `--version`, the licences, `--selfcheck --area all` from the packaged executable, and
one start of the app on a disposable repository whose trace must reach `usable` and `end`. Windows also checks the
version resources and renders with `--shots`, and starts on a private desktop. Linux checks `ldd` and file modes and
needs a display (Xvfb or weston) and a Vulkan driver; it renders nothing (GPUI cannot read a Linux window back). macOS
checks the bundle, its signature and the DMG's layout.

## Publishing a release

A release is made from the artifacts of the tag's `rust-packages.yml` run, as a pre-release first;
`release-smoke.yml` then tests the published files.

The release carries eight packages and a `SHA256SUMS`: the Windows zip and MSI, the Linux tar.gz, the `.deb`, `.rpm`
and Arch package, and the macOS zip and DMG. The Debian and RPM versions of a pre-release use `~` (`1.0.0~rc.1`);
GitHub does not keep that character in an asset name, so `publish-release.ps1` names those two files with a `.`. The
MSIX is not on the release; the script puts it into `<output>/store/`.

```powershell
pwsh packaging/release.ps1 -Version <v>                      # a dry run: what each stage would do
pwsh packaging/release.ps1 -Version <v> -Run                 # up to the push, which it does not do
pwsh packaging/release.ps1 -Version <v> -Run -ApprovePush    # and so on, one switch for each step others see
```

*Not tried.* Without its switch a marked stage stops the script (exit 2); a failed stage exits 1. Progress is kept in
`artifacts/release/v<version>/state.json`; running again goes on from there.

| Stage | What it does | Switch |
| --- | --- | --- |
| `preflight` | On `main`, clean tracked files, `origin/main` an ancestor, LF, version, `CHANGELOG.md`, a release text that GitHub takes and that has no place left to fill (`TO FILL`, `DATE`, `<tag>`, `[to be added`), free tag, licences, the suites and benchmarks records, `gh` signed in | |
| `notes` | The `CHANGELOG.md` section becomes `notes.md` | |
| `sweep-commits` | Searches what the push would send, and the notes, for private text | |
| `push` | Fast-forward of `main` | `-ApprovePush` |
| `ci` | Waits for the runs of the commit | |
| `tag` | Tags and pushes the tag, which starts `rust-packages.yml` | `-ApproveTag` |
| `packages` | Waits for that run | |
| `assemble` | `publish-release.ps1` without `-Create` | |
| `sweep-packages` | Unpacks the packages (not the DMG) and searches them | |
| `prerelease` | `publish-release.ps1 -Create` | `-ApprovePrerelease` |
| `smoke` | Waits for the release smoke test | |
| `latest` | `gh release edit <tag> --prerelease=false --latest` | `-ApproveLatest` |
| `store` | Copies the MSIX to `-StoreDirectory` | |
| `install` | Installs the released MSI on this PC; never closes a running app | `-ApproveInstall` |
| `verify-installed` | The installed files are the released ones; no code that starts Git; the process gate | |

**Records preflight wants**, in `artifacts/nogit/suites/records`, both of the released commit (commits since may change
only `CHANGELOG.md`, files under `docs/` and `packaging/release-cells.txt`). In `release-cells.txt` only the lines
`accepted` and `final:`, comments and empty lines may differ: the cells that are asked for have to be the same, line by line.

- `<commit>.txt`: the full suites and self-checks passed. Steps that passed only on a second try need `-AcceptFlaky`
  with their names.
- `bench-<commit>.txt`: made with `pwsh packaging/release.ps1 -Version <v> -RecordBenchmarks <log folder>`. Every cell
  of `packaging/release-cells.txt` must be there with a ratio to Git of at most 1.00. On Windows that Git has
  `core.fscache=true`, as its installer sets it. A cell that the owner lets be slower has a line
  `accepted <highest ratio> <cell> | <reason>` in that file; preflight prints it with its ratio, and fails when the line is
  not needed any more.

**The privacy sweep** matches `artifacts/handoff/privacy-pattern.txt` (local, ignored), GitHub tokens, user folders and
addresses; public names go into `artifacts/handoff/privacy-accepted.txt`.

`gh` signs in from `GH_CONFIG_DIR`. `pwsh packaging/test-release.ps1` tests the stages with a fake `gh` and a local
remote.

**By hand:** submit the MSIX in Partner Center. If a package turns out broken, delete that asset, say so at the top of
the release notes and fix it in a patch release. Never move or reuse a tag. To run the smoke test again:
`gh workflow run release-smoke.yml -f tag=<tag>`.

**The release smoke test** (releases from 1.0.0-rc.1 on): on Windows the zip smoke test, then the MSI installed per
user, `--version` and `--selfcheck --area all` from the installed folder, and removal with nothing left behind; on Linux
the tar.gz smoke test and the install test of the `.deb` (Ubuntu 24.04, Debian 12), `.rpm` (Fedora 45) and Arch
package; on macOS the smoke test of the zip and the DMG.

## Not done

- **Signing.** No package is signed (the Store signs the MSIX); macOS packages are ad-hoc signed and not notarized.
- **Windows:** the MSIX has not been installed with the install test.
- **Linux:** GPU rendering and real desktop sessions are not covered by CI.
