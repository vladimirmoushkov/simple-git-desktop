# Linux installer packages

`.deb` (Debian, Ubuntu), `.rpm` (Fedora and other RPM systems) and an Arch Linux package, built from the portable
package `SimpleGitDesktop-<version>-linux-x64.tar.gz` with [nFPM](https://nfpm.goreleaser.com) in Docker. They install
that archive's application unchanged.

A statement or command marked *not tried* was read from the scripts and has not been run as written here.

| Format | File |
| --- | --- |
| Debian, Ubuntu | `simple-git-desktop_<version>_amd64.deb` |
| RPM | `simple-git-desktop-<version>-1.x86_64.rpm` |
| Arch Linux | `simple-git-desktop-<version>-1-x86_64.pkg.tar.zst` |

Beside each: `<file without extension>.manifest.json` with the version, commit, source archive, licence, the
dependencies read back from the package, the package's size and SHA-256 and one line per installed file.

## Build

```powershell
pwsh packaging/installers/linux.ps1 -Archive artifacts/packages/<v>/SimpleGitDesktop-<v>-linux-x64.tar.gz -OutputDirectory artifacts/packages/<v>
```

*Not tried.* Optional: `-Formats deb,rpm,archlinux`, `-License <SPDX>`, `-LicenseFile <path>`, `-KeepStage`. Needs
PowerShell 7.4+ and Docker. The script

1. checks the archive against its manifest;
2. fills in `packaging/rust/nfpm.yaml` for each format, with the man page, the Debian `copyright` file and the
   changelogs;
3. runs `packaging/linux/build-packages.sh` in the `simplegit-nfpm:1` image (`packaging/docker/nfpm.Dockerfile`, built
   on first use) without network. There each package is built, its identity read back, unpacked with its own tool, its
   digests checked and every file compared with the archive; the Arch package is repacked the way `makepkg` lays it
   out;
4. writes the manifests and `build-linux-installers.log`.

A format that fails leaves no package. Every file gets the commit time, so the same archive gives the same packages
(*not tried*).

## Layout

| Path | What |
| --- | --- |
| `/opt/simple-git-desktop/app/` | the executable and `licenses/` |
| `/opt/simple-git-desktop/simple-git-desktop` | the launcher |
| `/usr/bin/simple-git-desktop` | symlink to the launcher |
| `/usr/share/applications/simple-git-desktop.desktop` | menu entry |
| `/usr/share/icons/hicolor/<size>/apps/simple-git-desktop.png` | icons, 16 to 256 px |
| `/usr/share/man/man1/simple-git-desktop.1.gz` | manual page |
| `/usr/share/doc/simple-git-desktop/` | `.deb`: `copyright`, `changelog.gz` |
| `/usr/share/licenses/simple-git-desktop/` | `.rpm` and Arch: the licence files |

The archive's `install.sh`, `uninstall.sh` and `README.txt` are not installed. Settings stay in
`~/.config/SimpleGitDesktop/` when the package is removed.

## Dependencies

Written in `packaging/rust/nfpm.yaml`; nFPM adds none. No package depends on Git. The Vulkan loader and the Wayland
client library are opened at run time, so they are listed by hand.

| | Depends / Requires | Weak |
| --- | --- | --- |
| `.deb` | `libc6 (>= <glibc floor>)`, `libgcc-s1`, `libfontconfig1`, `libfreetype6`, `libxkbcommon0`, `libxkbcommon-x11-0`, `libxcb1`, `libx11-xcb1`, `libwayland-client0`, `libssl3 (>= 3.0.0)`, `libvulkan1` | Recommends `mesa-vulkan-drivers`; Suggests `fonts-noto-cjk`, `fonts-noto-color-emoji` |
| `.rpm` | the same libraries by soname (`libssl.so.3`, `libcrypto.so.3`, which `openssl3-libs` has on Fedora 45, `libvulkan.so.1` and so on), `hicolor-icon-theme >= 0.17`, `/bin/sh` | Recommends `mesa-vulkan-drivers`; Suggests the Noto CJK and emoji fonts |
| Arch | `glibc`, `libgcc`, `bash`, `fontconfig`, `freetype2`, `libxkbcommon`, `libxkbcommon-x11`, `libxcb`, `wayland`, `libssl.so=3-64`, `libcrypto.so=3-64` (OpenSSL 3: the package `openssl-3` where `openssl` is version 4), `vulkan-icd-loader`, `hicolor-icon-theme` | optdepends a Vulkan driver, `noto-fonts-cjk`, `noto-fonts-emoji` |

The glibc floor is the highest `GLIBC_` symbol version of the executable, taken from the archive's manifest.

## Test

```sh
docker run --rm -v <packages>:/pkg:ro -v <repo>/packaging:/scripts:ro ubuntu:24.04 \
    sh /scripts/rust/linux-package-test.sh deb /pkg/simple-git-desktop_<v>_amd64.deb <v>
```

*Not tried as written here.* The format is `deb`, `rpm` or `archlinux`, in a container of that distribution. It
installs the package with the distribution's tool, checks the files, the licences and the menu entry, that `ldd` finds
every library and that the two run-time libraries are installed, runs `--version`, removes the package and checks that
nothing is left. It does not open a window; `packaging/smoke-linux.sh` does that for the tar.gz.

## Install (for users)

```sh
sudo apt install ./simple-git-desktop_<version>_amd64.deb
sudo dnf install ./simple-git-desktop-<version>-1.x86_64.rpm
sudo pacman -U simple-git-desktop-<version>-1-x86_64.pkg.tar.zst
```

*Not tried.* Remove with `apt remove`, `dnf remove` or `pacman -R simple-git-desktop`. The `.rpm` on openSUSE is not
tried. The packages are not signed: check them against the release's `SHA256SUMS`.

A pre-release `1.2.0-rc.1` is `1.2.0~rc.1` in the `.deb` and `.rpm` (their release files have a `.` for the `~`) and
`1.2.0rc.1` in the Arch package.
