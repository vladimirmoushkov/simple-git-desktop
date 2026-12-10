# Linux installer packages

`.deb` (Debian, Ubuntu), `.rpm` (Fedora, RHEL family, openSUSE) and an Arch Linux package, built from the portable
package `SimpleGitDesktop-<version>-linux-x64.tar.gz` with [nFPM](https://nfpm.goreleaser.com) in Docker. They
install exactly that archive's application; nothing is rebuilt.

| Format | File (0.33.0) |
| --- | --- |
| Debian/Ubuntu | `simple-git-desktop_0.33.0_amd64.deb` |
| Fedora/RHEL/openSUSE | `simple-git-desktop-0.33.0-1.x86_64.rpm` |
| Arch Linux | `simple-git-desktop-0.33.0-1-x86_64.pkg.tar.zst` |

Next to each: `<file without extension>.manifest.json` (schema `simplegit-package-manifest/1`, as for the portable
packages): format, package version, commit and commit time, the source archive's name/size/SHA-256, nFPM version,
licence, the dependencies as read back from the package, the package's size and SHA-256, and one line per installed
file and symlink (`path` is the install path, `size`, `sha256`, `mode`; symlinks `kind` and `target`).

## Build

```powershell
pwsh packaging/installers/linux.ps1 -Archive artifacts/packages/0.33.0/SimpleGitDesktop-0.33.0-linux-x64.tar.gz `
                                    -OutputDirectory artifacts/packages/0.33.0
#   [-Formats deb,rpm,archlinux] [-License <SPDX>] [-LicenseFile <path>] [-MinimumGitVersion 2.36] [-KeepStage]
```

Needs PowerShell 7.4+ and Docker (Linux containers). The script

1. reads version, commit, commit time and glibc floor from the archive's `.manifest.json` and checks the archive's
   size and SHA-256 against it;
2. fills in `packaging/linux/nfpm.yaml` once per format (version, description, dependencies, and the `app/` files,
   icons and licence files taken from the archive's file list), the man page `simple-git-desktop.1`, the Debian
   `copyright` file (the licence texts of `app/licenses/` in full) and the changelogs, into
   `<output>/.stage/linux-installers/` (removed afterwards unless `-KeepStage`);
3. runs `packaging/linux/build-packages.sh` in the `simplegit-nfpm:1` image without network (`--network none`). The image
   is built on first use from `packaging/docker/nfpm.Dockerfile`: Debian 12 with nFPM **2.49.0**
   (`nfpm_2.49.0_Linux_x86_64.tar.gz`, SHA-256 `2afaa5ffb5e3493402e31e7c67a5a1fb42133e3f66fc315ca0051934125561c7`
   from the release's `checksums.txt`) plus dpkg-deb, rpm/rpm2cpio/cpio and zstd to read the packages back. Per
   format the container unpacks the archive, builds the package (the Arch package is then repacked, see below),
   reads name, version and architecture back, unpacks the package with the format's own tool, checks the package's
   own digests (`md5sums`, `rpm -K`, `.MTREE`) and that each of the 241 installed files of the archive is in it with
   the same SHA-256 and mode (the `.deb`: shared libraries 0644, see below), that nothing else is in it but the
   command symlink, the man page and the licence/changelog files, and only then copies it to the output folder;
4. writes the manifests and `build-linux-installers.log`.

Exit code non-zero on any failure; a format that failed leaves no package (old files of the same name are deleted
first). About 15 minutes on the (heavily loaded) development machine, nearly all of it single-threaded xz (deb,
rpm) and zstd -19 (Arch) compression.

Every file and directory, the RPM build time and the Arch build date get the commit time, and the RPM build host is
fixed (`simplegit-nfpm`), so the same archive gives the same packages: separate builds from the same archive and
configuration gave byte-identical packages (`.deb` three builds, `.rpm` and Arch two each).

**Why nFPM**: one configuration for all three formats, a single static binary in a small image, no build system to
emulate (no `debian/` tree, spec file or PKGBUILD for an application that is only repackaged), and its output reads
back cleanly with each format's own tools. Its limits, worked around: it adds no automatic dependencies (they are
written out), its `tree` type writes directory modes into the Arch `.MTREE` that `pacman -Qkk` reports as wrong (the
`app/` files are listed one by one instead), it names a Debian changelog `changelog.Debian.gz` (written by
`linux.ps1` instead), it drops a pre-release from the Arch `pkgver` (exact versions passed per format), and in Arch
packages it writes `.PKGINFO`/`.MTREE` last, file entries without owner names (namcap: "owned by 0:0") and symlinks
with mode 0. `build-packages.sh` therefore repacks the Arch package's own entries the way makepkg lays them out
(`.PKGINFO` and `.MTREE` first, `root/root`, the build date as every mtime, `zstd -19`); the `.MTREE` is unchanged
and checked against the files afterwards. RPM symlinks keep mode 0 (rpmlint `zero-perms`; Linux ignores symlink
modes).

## Layout

| Path | What |
| --- | --- |
| `/opt/simple-git-desktop/app/` | the archive's `app/`: the self-contained application (.NET runtime included) |
| `/opt/simple-git-desktop/simple-git-desktop` | the archive's launcher |
| `/usr/bin/simple-git-desktop` | symlink to the launcher (absolute: it crosses top-level directories; the launcher resolves symlinks) |
| `/usr/share/applications/simple-git-desktop.desktop` | the archive's menu entry (`Exec=simple-git-desktop %f`, found on PATH) |
| `/usr/share/icons/hicolor/<16…256>/apps/simple-git-desktop.png` | the archive's icons |
| `/usr/share/man/man1/simple-git-desktop.1.gz` | man page (new; RPM: marked as documentation) |
| `/usr/share/doc/simple-git-desktop/copyright`, `changelog.gz` | `.deb` only: project licence section and every `app/licenses/` text |
| `/usr/share/licenses/simple-git-desktop/` | `.rpm` (as `%license`) and Arch: the `app/licenses/` files |

Not installed: the archive's `install.sh`, `uninstall.sh` (the per-user installer) and `README.txt` (describes the
tarball). The application writes nothing under `/opt`; settings stay in `~/.config/SimpleGitDesktop/` and are kept
when the package is removed.

**Shared libraries in the `.deb` are 0644** (Debian policy 8.1; lintian reports 0755 libraries as errors); in the
archive, the `.rpm` and the Arch package they stay 0755 as distribution packages there have them. Same bytes.

**Licence.** GPL-3.0-or-later (`-License` changes the SPDX expression in the metadata). The app's build puts the project's
`LICENSE` and `NOTICE` into `app/licenses/` next to the third-party texts. The Debian copyright file starts with the
notice and the licence, then lists the third-party texts; the RPM and Arch packages install every file of
`app/licenses/` into `/usr/share/licenses/simple-git-desktop/`. `-LicenseFile` is only for an archive without
`app/licenses/LICENSE`. The copyright line is `<commit year> Vladimir Moushkov` (`-Copyright` changes the holder).

## Dependencies

The application links glibc, libstdc++, libgcc_s and fontconfig, and loads ICU, OpenSSL and the X11 libraries at
run time with `dlopen`, so no tool can derive them; they are written in `packaging/linux/nfpm.yaml` (nFPM adds no
automatic dependencies, and no automatic RPM `Provides` for the private libraries under `/opt`). Source: the
per-distribution lists in `packaging/linux/runtime-packages.txt`, which the install test checks were all pulled in.

| | Depends / Requires | Weak |
| --- | --- | --- |
| `.deb` | `libc6 (>= 2.27)`, `libgcc-s1`, `libstdc++6`, `git (>= 1:2.36)`, `libicu78 \| libicu77 \| libicu76 \| libicu75 \| libicu74 \| libicu73 \| libicu72 \| libicu71 \| libicu70`, `libssl3t64 \| libssl3`, `libfontconfig1`, `libx11-6`, `libice6`, `libsm6`, `libxext6`, `libxi6`, `libxrandr2`, `libxcursor1` | Recommends `libgl1`; Suggests `fonts-noto-cjk`, `fonts-noto-color-emoji` |
| `.rpm` | `libc.so.6(GLIBC_2.27)(64bit)`, `libgcc_s.so.1()(64bit)`, `libstdc++.so.6()(64bit)`, `git-core >= 2.36`, `libicu`, `(libssl.so.3()(64bit) or libssl.so.4()(64bit))`, `libfontconfig.so.1()(64bit)`, `libX11.so.6()(64bit)`, `libICE.so.6()(64bit)`, `libSM.so.6()(64bit)`, `libXext.so.6()(64bit)`, `libXi.so.6()(64bit)`, `libXrandr.so.2()(64bit)`, `libXcursor.so.1()(64bit)`, `hicolor-icon-theme >= 0.17`, `/bin/sh` | Recommends `libGL.so.1()(64bit)`; Suggests `google-noto-sans-cjk-fonts`, `google-noto-color-emoji-fonts` |
| Arch | `glibc>=2.27`, `libgcc`, `libstdc++`, `bash`, `git>=2.36`, `icu`, `openssl`, `fontconfig`, `libx11`, `libice`, `libsm`, `libxext`, `libxi`, `libxrandr`, `libxcursor`, `hicolor-icon-theme` | optdepends `libglvnd`, `noto-fonts-cjk`, `noto-fonts-emoji` |

- **Git 2.36 or later** (`linux.ps1 -MinimumGitVersion`): the app lists worktrees with
  `git worktree list --porcelain -z`, which Git 2.36 introduced. On Ubuntu 22.04 (Git 2.34.1) the package without
  this bound installed and started, but the shell self-check failed "worktree rows load" twice; with it, apt refuses
  the install with a clear message instead (the test expects exactly that). The Debian bound carries Git's epoch
  (`1:`); without it every packaged Git would satisfy it. The oldest Git that passed the whole test is 2.39.5
  (Debian 12); 2.36–2.38 are untested.
- **Debian/Ubuntu** put the ICU and OpenSSL versions into the package names, so one `.deb` lists alternatives, newest
  first (ICU 70 is Ubuntu 22.04, 72 Debian 12, 74 Ubuntu 24.04, 76 Debian 13, 78 Ubuntu 26.04; .NET loads whichever
  `libicuuc.so.N` it finds). `libssl3t64` is the post-2024 name (Ubuntu 24.04+, Debian 13), `libssl3` the older one.
  2.27 is the archive's glibc floor (highest `GLIBC_` symbol version), read from its manifest.
- **RPM** requires library sonames rather than package names wherever the soname is stable, which RPM-based
  distributions provide automatically: the same `.rpm` then resolves on Fedora, RHEL and its rebuilds, and openSUSE,
  which names the packages differently (`libX11` vs `libX11-6`, `openssl-libs` vs `libopenssl3`). ICU's soname
  carries its version, so it is the capability `libicu`, which Fedora's `libicu` and openSUSE's `libicuNN` both
  provide. `git-core` exists on all three. `hicolor-icon-theme` owns the icon directories (Fedora guideline; versioned
  because openSUSE's rpmlint treats it as a branding package).
- **OpenSSL 3 or 4.** The .NET 10.0.15 crypto shim in the archive loads `libssl.so.3` or `libssl.so.4` (and 1.1);
  Fedora 45 and Arch already ship OpenSSL 4 only, so the RPM requires either (a rich dependency: RPM 4.13+, dnf,
  zypper; RHEL 8+), and Arch's `openssl` is 4.x. The app itself calls no .NET cryptography and runs network Git
  through the `git` command; the bundled libgit2 (used for local reads only) would load only OpenSSL 1.x/3 for TLS.
- **Arch** package names; `glibc`, `libgcc` and `libstdc++` (split out of `gcc-libs`) are always installed but
  listed as namcap expects; `bash` for the launcher script; `hicolor-icon-theme` as namcap asks.

**No maintainer scripts.** Menu and icon caches are refreshed by the distributions' own triggers, seen in the test:
dpkg prints "Processing triggers for hicolor-icon-theme" and "… for desktop-file-utils" on the reinstall (Debian,
Ubuntu); the RPM file triggers `transfiletriggerin`/`transfiletriggerpostun` of `desktop-file-utils`
(`/usr/share/applications`) and `hicolor-icon-theme` (`/usr/share/icons/hicolor`) on Fedora, `filetriggerin` of
`desktop-file-utils` and `gtk3-tools` (`/usr/share/icons`) on openSUSE; the pacman hooks "Updating icon theme
caches" and "Updating the desktop file MIME type cache" on Arch.

**Versions.** `.deb` `0.33.0` (no Debian revision, as the project builds it), `.rpm` `0.33.0-1`, Arch `0.33.0-1`.
A pre-release `1.2.0-rc.1` becomes `1.2.0~rc.1` (deb, rpm) and `1.2.0rc.1` (Arch), which sort before `1.2.0`
(nFPM's own mapping drops the pre-release from the Arch `.PKGINFO`, so `linux.ps1` passes exact versions). The RPM
changelog entry is `0.33.0-1`; for a pre-release it carries the semver form (`1.2.0-rc.1-1`), which rpmlint will
report as incoherent.

**Not signed.** The packages carry no GPG signature (no key exists); `apt install ./…deb`, `dnf install ./…rpm`,
`zypper install --allow-unsigned-rpm ./…rpm` and `pacman -U …pkg.tar.zst` accept local unsigned packages. Users
check them against SHA256SUMS / the manifests. A repository (apt/dnf/pacman) with a signing key is a later step.

## Install (for users)

```sh
sudo apt install ./simple-git-desktop_0.33.0_amd64.deb             # Debian 12+, Ubuntu 24.04+
sudo dnf install ./simple-git-desktop-0.33.0-1.x86_64.rpm          # Fedora 42+, RHEL 9 family (AlmaLinux 9 tested)
sudo zypper install --allow-unsigned-rpm ./simple-git-desktop-0.33.0-1.x86_64.rpm   # openSUSE Tumbleweed
sudo pacman -U simple-git-desktop-0.33.0-1-x86_64.pkg.tar.zst      # Arch (after pacman -Syu)
```

Remove with `apt remove simple-git-desktop`, `dnf remove …`, `zypper remove …`, `pacman -R …`.

## Test

```powershell
pwsh packaging/test-linux-packages.ps1 artifacts/packages/0.33.0 [-Distros debian-12,fedora-42] [-Lint none] [-NoDisplay]
```

One clean container per distribution (`packaging/linux/package-test.sh`, up to three at a time; logs and
`results.json` in `<folder>/tests-installers/`). Distributions: Ubuntu 24.04, 26.04, Debian 12, 13, Fedora 42, 45,
AlmaLinux 9, openSUSE Tumbleweed, Arch, and Ubuntu 22.04, where the install must be refused (Git 2.34.1). Steps:

1. **refresh / install**: the package lists are refreshed (Arch: `pacman -Syu`), then `apt-get install ./…deb`,
   `dnf install ./…rpm`, `zypper install --allow-unsigned-rpm ./…rpm` or `pacman -U …`; the package manager must
   resolve every dependency from the distribution's own repositories. The packages it pulled in are listed.
   Container images leave documentation out (Ubuntu's `dpkg.cfg.d/excludes`, Fedora's `tsflags=nodocs`, openSUSE's
   `excludedocs`, Arch's `NoExtract`); the test restores the default first, as on a desktop install.
2. **files** (before any test tool is installed): the package manager's own check (`dpkg --verify`, `rpm -V`,
   `pacman -Qkk`); every manifest entry on disk with its size, SHA-256, mode, owner root (symlink target); the
   package database lists exactly the manifest's files; `/opt/simple-git-desktop` belongs to the package;
   `/usr/bin/simple-git-desktop` → the launcher, and what PATH finds resolves to it (Fedora 42+ and Arch find it
   as `/usr/sbin/…`, merged into `/usr/bin`).
3. **libraries**: `ldd` on every ELF file (no "not found"); the libraries loaded with `dlopen` resolve
   (`libicuuc.so.N`, OpenSSL 3 or 4, `libfontconfig.so.1`, libX11, libICE, libSM, libXext, libXi, libXrandr,
   libXcursor); every package `runtime-packages.txt` lists for the distribution was installed. Test-only tools
   (Xvfb, desktop-file-utils, groff, …) are installed after this step.
4. **start**: one start on Xvfb through `/usr/bin/simple-git-desktop` as an unprivileged user
   (`SIMPLE_GIT_DESKTOP_BENCH=cold-launch` on the fixture below; the trace must reach `usable` and `end`, exit code 0), with only
   the fonts the system has.
5. **self-checks** as that user through `/usr/bin/simple-git-desktop` (headless, no display):
   `--selfcheck --area settings`, and `--selfcheck --area shell --repo <fixture>` on a disposable repository with a
   linked worktree, made with `git` and a private global configuration (one retry, reported). Where the system has
   no font at all (the Arch and openSUSE images), one is installed first: the headless checks abort without one
   ("Default font family name can't be null or empty"), while the app itself started on Xvfb in step 4 (it
   defaults to its bundled Inter).
6. **menu**: `desktop-file-validate` on the installed entry; the man page renders with `groff -man -ww` without
   warnings.
7. **reinstall** of the same version in place (`apt-get install --reinstall`, `dnf reinstall`, `zypper install -f`,
   `pacman -U` again), with the trigger/hook lines it printed, then the file check again.
8. **linter** (`lintian --pedantic --display-info --display-experimental` as a normal user, `rpmlint`,
   `namcap -i`): findings printed as `LINT` lines; judged by hand below.
9. **remove** (`apt-get purge`, `dnf remove`, `zypper remove`, `pacman -R`): the package database no longer lists it,
   none of its files and none of `/opt/simple-git-desktop`, its doc and licence folders remain, and nothing named
   `*simple-git-desktop*` or `*SimpleGit*` is left under `/opt`, `/usr`, `/etc`, `/var/lib`.

## Results

Written before the project was renamed from Git Worktree Client to Simple Git Desktop; names are as they were then.

2026-12-07, Windows 11 host (build 26300) with Docker Desktop (WSL 2, x86_64, no GPU), heavily loaded. Packages built
by `linux.ps1` at commit `ddb5044` (branch `pkg/linux-installers`) from `GitWorktreeClient-0.33.0-linux-x64.tar.gz`
(SHA-256 `fc82f24c…1256`, app commit `7935f9f`), nFPM 2.49.0, tested with the scripts at `2662ed2`:

| Package | Size | Files | SHA-256 |
| --- | ---: | ---: | --- |
| `git-worktree-client_0.33.0_amd64.deb` | 59,928,164 | 245 | `9734ac38f21417d98c5042df184a9435857e0a360904bb06a9c89f20e6a5dad8` |
| `git-worktree-client-0.33.0-1.x86_64.rpm` | 59,960,648 | 244 | `4492b92fd8c170a71849b08923106dd3735c0b4c5664cc1df682756c110b84d0` |
| `git-worktree-client-0.33.0-1-x86_64.pkg.tar.zst` | 53,153,231 | 244 | `3bf85c801980a3edc4be44bca06335e06e788f90032cccbc875aa56f566364fc` |

(Files: the 241 installed files of the archive, the man page, the command symlink, and the copyright + changelog
(`.deb`) or the licence file (`.rpm`, Arch).)

`test-linux-packages.ps1` on those packages, every distribution in one run (images as pulled on the day):

| Distribution | Image (digest) | Git | ICU, OpenSSL found | Pulled in | install, files, libraries, start, self-checks, menu, reinstall, remove | Linter (E / W / I, X) |
| --- | --- | --- | --- | ---: | --- | --- |
| Ubuntu 24.04.5 LTS | `ubuntu:24.04` (`sha256:168a88cc61bd…`) | 2.43.0 | 74, OpenSSL 3 | 91 | all pass | lintian 2.117.0ubuntu1.6: E 243, I 47, X 3 |
| Debian 12 | `debian:12` (`sha256:1d04200c2ece…`) | 2.39.5 | 72, OpenSSL 3 | 90 | all pass | lintian 2.116.3: E 243, I 47, X 3 |
| Ubuntu 22.04.5 LTS | `ubuntu:22.04` (`sha256:b000e69a50ff…`) | 2.34.1 | — | — | install refused as expected (Git < 2.36) | not run |
| Ubuntu 26.04.1 LTS | `ubuntu:26.04` (`sha256:a8417def3fc3…`) | 2.53.0 | 78, OpenSSL 3 | 100 | all pass | lintian 2.129.0ubuntu2.2: E 243, I 21, X 29 |
| Debian 13 | `debian:13` (`sha256:3cda3ca472ce…`) | 2.47.3 | 76, OpenSSL 3 | 102 | all pass | lintian 2.122.0: E 243, I 38, X 12 |
| Fedora 42 | `fedora:42` (`sha256:99e203b80b1c…`) | 2.54.0 | 76, OpenSSL 3 | 53 | all pass | rpmlint 2.8.0: E 240, W 5 |
| Fedora 45 | `fedora:45` (`sha256:a7d72ba2745b…`) | 2.56.1 | 78, **OpenSSL 4** | 56 | all pass | rpmlint 2.8.0: E 240, W 5 |
| AlmaLinux 9.9 | `almalinux:9` (`sha256:02df05719ef2…`) | 2.52.1 | 67, OpenSSL 3 | 45 | all pass | not run (rpmlint in EPEL) |
| openSUSE Tumbleweed | `opensuse/tumbleweed:latest` (`sha256:52e654de4f7a…`) | 2.56.1 | 78, OpenSSL 3 | 27 | all pass | rpmlint 2.10.0: E 6, W 240 |
| Arch Linux | `archlinux:latest` (`sha256:2c5ac1ad1892…`) | 2.56.1 | 78, **OpenSSL 4** | 26 | all pass | namcap 3.6.0: E 1, W 51, I 42 |

Full digests are in `tests-installers/results.json`; per-step output in `tests-installers/<distribution>.log`. Run time
per distribution 1.5–10 minutes (18 minutes for all ten, three at a time). The E counts are almost all
`dir-or-file-in-opt` (235); the table below sorts every finding.

Every passing distribution: the package manager resolved all dependencies from its own repositories; `dpkg --verify` /
`rpm -V` / `pacman -Qkk` clean before and after the reinstall; all manifest entries on disk with the right hash, mode
and owner, and the package database listing exactly them; `ldd` clean on the 19 ELF files; both self-checks
(settings 47 checks, shell 29 checks, first attempt) and the Xvfb start through `/usr/bin/git-worktree-client`;
`desktop-file-validate` without messages; the man page without groff warnings; removal left nothing.

**Ubuntu 22.04** (Git 2.34.1): apt refuses the install, "Depends: git (>= 1:2.36) but it is not going to be
installed", as intended. An earlier build without the Git bound installed there and passed every step except the
shell self-check ("worktree rows load", twice); that is what the bound prevents.

**Fonts.** The Arch and openSUSE images have no font at all; the app started on Xvfb without one (it falls back to
its bundled Inter), and a DejaVu package was added only for the headless self-checks, which abort without a system
font ("Default font family name can't be null or empty" in `SettingsFixture.Setup`; an app-side harness issue, not a
packaging one). Debian and Ubuntu get `fonts-dejavu-core` with `libfontconfig1`'s configuration package; Fedora and
AlmaLinux get fonts with `fontconfig`.

### Linter findings left

Counted on the final packages; none is a packaging defect that can be fixed without changing the application
payload or the `/opt` layout the brief asks for.

| Finding | Tool | Why it stays |
| --- | --- | --- |
| `dir-or-file-in-opt` (235 entries), rpmlint `dir-or-file-in-opt` / openSUSE `filelist-forbidden-opt`, `dir-or-file-outside-snapshot`; namcap "ELF files outside of a valid path" | all | `/opt/simple-git-desktop` is the chosen layout (FHS: add-on software); these rules are for packages of the distributions themselves |
| `embedded-library` freetype, libjpeg, libpng (libSkiaSharp.so), zlib (libSystem.IO.Compression.Native.so, libgit2) | lintian | prebuilt native libraries of SkiaSharp, .NET and LibGit2Sharp in the self-contained app |
| `unstripped-binary-or-object` libHarfBuzzSharp.so, libSkiaSharp.so, libgit2-5853918.so (lintian E, rpmlint W, namcap W) | all | stripping would change the archive's bytes; could be done in `build.ps1` for every package (size gain not measured) |
| `binary-or-shlib-defines-rpath` createdump, libmscordbi.so (`RUNPATH $ORIGIN`) | rpmlint | .NET runtime binaries; `$ORIGIN` only |
| hardening-no-fortify-functions, hardening-no-bindnow, "lacks FULL RELRO", binary-has-unneeded-section, exit-in-shared-library, spelling-error-in-binary; namcap "Unused shared library" (libdl, libpthread, librt, libm) | lintian I/X, namcap W | upstream .NET, SkiaSharp, HarfBuzzSharp, libgit2 and Oniguruma builds |
| `package-contains-documentation-outside-usr-share-doc` app/licenses/* | lintian I | part of the application folder; the texts are also in the copyright file |
| `spelling-error` "worktrees" | rpmlint | Git's own term |
| `explicit-lib-dependency libicu` | rpmlint | ICU is loaded with dlopen and its soname is versioned, so the package name is the only portable requirement |
| `zero-perms /usr/bin/simple-git-desktop` | rpmlint | nFPM writes RPM symlinks with mode 0; Linux ignores symlink modes |
| "Dependency included, but may not be needed" (icu, openssl, the X11 libraries, git, bash, libgcc) | namcap | loaded with dlopen or used by the launcher/at run time; namcap only sees link-time needs |
| "Referenced library 'sh' is an uninstalled dependency" | namcap | `bash` (which provides `sh`) is a dependency; namcap does not match the two |

Fixed after the first lint runs: shared libraries 0755 in the `.deb` (lintian E), the Debian changelog name/format
and line length, the RPM `%changelog` version, man page not marked `%doc`, missing `/bin/sh` requirement, RPM
`branding-requires-unversioned` (openSUSE), Arch: `hicolor-icon-theme` missing (namcap E), file entries without owner
names (namcap E on every file), `pacman -Qkk` permission mismatch on two directories, `gcc-libs` → `libgcc` +
`libstdc++`.

## Untested and open

- **Upgrade from an older version**: no earlier Linux package exists; only the same-version reinstall was tested.
- **Real desktops**: menu entry and icon were validated (`desktop-file-validate`, triggers ran), but not looked at
  in GNOME/KDE; the app ran on Xvfb only (no Wayland session, no GPU).
- **Signing**: packages are unsigned; no apt/dnf/pacman repository.
- **Not run**: RHEL 8 and 10 and their rebuilds (AlmaLinux 9 passed), openSUSE Leap, Debian 11 / Ubuntu 20.04
  (glibc and OpenSSL 1.1; not targets of .NET 10), linters on AlmaLinux (rpmlint is in EPEL), aarch64 (no arm64
  Linux build exists), Git 2.36–2.38 (the oldest Git that passed is 2.39.5).
- **OpenSSL 4** (Fedora 45, Arch): the libraries resolve and the app starts and passes its checks, but nothing in the
  tests exercises .NET cryptography (the app calls none).
- **Third-party notices**: the archive's `app/licenses/` holds only `JetBrainsMono-OFL.txt`; the notices of the .NET
  runtime, Avalonia, SkiaSharp, HarfBuzzSharp, LibGit2Sharp/libgit2, Tmds.DBus, Inter and the other bundled
  components are not in the payload, so none of the packages (nor the portable ones) carries them. To fix in the
  application's publish output; `linux.ps1` ships whatever `app/licenses/` contains.
