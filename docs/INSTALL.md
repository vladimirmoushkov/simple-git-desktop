# Install Simple Git Desktop

Choose a package from [the releases](https://github.com/vladimirmoushkov/simple-git-desktop/releases).
Simple Git Desktop needs no Git installation: it reads and writes repositories itself. It uses the same settings as
0.34.3.
[Verify the download](#verify-a-download) before running an installer. The Microsoft Store updates its own edition separately.

- [Windows](#windows)
- [macOS](#macos)
- [Linux](#linux)
- [Verify a download](#verify-a-download)
- [Where settings live](#where-settings-live)

## Windows

**Requires** Windows 10 or 11 (x64).

### Installer (`.msi`)

1. Run `SimpleGitDesktop-<version>-win-x64.msi`. It installs for your user only, so no administrator rights are needed. The default folder is `%LOCALAPPDATA%\Programs\Simple Git Desktop`, and the wizard lets you choose another one.
2. Start **Simple Git Desktop** from the Start menu.

The MSI is unsigned. Verify the checksum and source first. If you trust this download and
[SmartScreen](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/publish-first-app)
shows a warning, the available steps are **More info → Run anyway**. Managed devices may block the installation.

Close all copies of the app before upgrading. The MSI replaces the existing installation. Use
`SimpleGitDesktop.exe --version` to see which version is installed.

To uninstall, use **Settings › Apps › Installed apps › Simple Git Desktop › Uninstall**. Your settings are kept.

For scripted installs:

```powershell
msiexec /i SimpleGitDesktop-<version>-win-x64.msi /qn     # install silently
msiexec /x SimpleGitDesktop-<version>-win-x64.msi /qn     # uninstall silently
```

### Portable (`.zip`)

1. Before extracting, right-click the zip › **Properties** › **Unblock**, so Windows does not mark every file as downloaded.
2. Extract the whole zip to a folder you can write to, for example `%LOCALAPPDATA%\Programs\SimpleGitDesktop-<version>`.
3. Start `SimpleGitDesktop.exe`. To open a checkout directly: `SimpleGitDesktop.exe "C:\path\to\checkout"`.

To remove it, delete the folder.

## macOS

**Requires** a Mac with Apple silicon (M1 or later) and macOS 14 or later. Intel Macs are not supported.

The packages are built and smoke-tested on Apple silicon in CI. The
[physical desktop checklist](RUST-REAL-MACHINES.md) covers the remaining hands-on checks.

### Disk image (`.dmg`)

1. Open `SimpleGitDesktop-<version>-osx-arm64.dmg`.
2. Drag **Simple Git Desktop** onto **Applications**.
3. Eject the disk image.

### First start

The app has an ad-hoc signature and lacks Apple notarization. Verify the checksum and source first.
After trying to open a trusted download, follow [Apple’s instructions](https://support.apple.com/guide/mac-help/open-a-mac-app-from-an-unknown-developer-mh40616/mac)
in **System Settings → Privacy & Security → Open Anyway** if prompted.

### Portable (`.zip`)

Unzip `SimpleGitDesktop-<version>-osx-arm64.zip`, move `Simple Git Desktop.app` to Applications if you want it there, then follow [First start](#first-start).

To uninstall, move the app to the Trash.

## Linux

**Requires** x86-64 Linux with glibc 2.36 or newer, Vulkan and either X11 or Wayland.

The top bar doubles as the window title bar when the desktop allows the app to draw its own controls.
Drag the title or status row to move the window. Double-click a free part of either row to maximize or restore.
If your desktop requires its own title bar, the app hides its duplicate window controls.

When both displays are available, the app prefers X11. To use native Wayland for one launch, run
`SIMPLE_GIT_DESKTOP_WAYLAND=1 simple-git-desktop`. To request the window manager's frame instead,
run `SIMPLE_GIT_DESKTOP_LINUX_SYSTEM_FRAME=1 simple-git-desktop`. The desktop decides which frame it grants.
Native packages install dependencies through your package manager. The portable archive includes a list of the required libraries.

Use the file name exactly as downloaded: a pre-release is written differently in the names of the DEB, RPM and Arch
packages.

| Distribution | Install | Uninstall |
| --- | --- | --- |
| Ubuntu 24.04+, Debian 12+ | `sudo apt install ./simple-git-desktop_<version>_amd64.deb` | `sudo apt remove simple-git-desktop` |
| Fedora | `sudo dnf install ./simple-git-desktop-<version>-1.x86_64.rpm` | `sudo dnf remove simple-git-desktop` |
| openSUSE Tumbleweed | `sudo zypper install --allow-unsigned-rpm ./simple-git-desktop-<version>-1.x86_64.rpm` | `sudo zypper remove simple-git-desktop` |
| Arch Linux | `sudo pacman -U simple-git-desktop-<version>-1-x86_64.pkg.tar.zst` | `sudo pacman -R simple-git-desktop` |

The package checks cover Ubuntu 24.04, Debian 12, Fedora 45 and Arch Linux in clean containers.
Other distributions may need newer system libraries. The [desktop checks](RUST-REAL-MACHINES.md) cover native window behavior.

The packages install the app to `/opt/simple-git-desktop`, the `simple-git-desktop` command to `/usr/bin`, and a menu entry with icons. Start it from the application menu, or from a terminal with `simple-git-desktop [path/to/checkout]`.

For other distributions, use the portable archive:

```sh
tar -xzf SimpleGitDesktop-<version>-linux-x64.tar.gz
cd SimpleGitDesktop-<version>-linux-x64
./simple-git-desktop            # run without installing
./install.sh                     # or install for your user into ~/.local (no root)
```

`install.sh` adds a menu entry and the `simple-git-desktop` command in `~/.local/bin`. Remove it with `~/.local/share/simple-git-desktop/uninstall.sh`. The archive's `README.txt` lists the libraries to install on each distribution. The app needs OpenSSL 3. Where the usual OpenSSL is version 4, install version 3 beside it: `openssl-3` on Arch Linux, `openssl3-libs` on Fedora 45.

Optional: install Noto CJK and Noto Color Emoji fonts if you see boxes instead of CJK text or emoji.

## Verify a download

Each release has a `SHA256SUMS` file. Download it into the same folder as the package, then:

```sh
sha256sum --check --ignore-missing SHA256SUMS          # Linux
shasum -a 256 --check --ignore-missing SHA256SUMS      # macOS
```

```powershell
# Windows: compare with the line for your file in SHA256SUMS
(Get-FileHash .\SimpleGitDesktop-<version>-win-x64.msi -Algorithm SHA256).Hash.ToLower()
```

## Other programs the app can use

Nothing here has to be installed to use the app. Some things in a repository or in your Git settings ask for a program:

- **Hooks** are shell scripts. On Windows they need the `sh` of [Git for Windows](https://git-scm.com/downloads/win).
- **Signed commits** (`commit.gpgSign`) need your signing program: `gpg`, `gpgsm` or `ssh-keygen`.
- **Your own SSH program** is used where your settings ask for it (`core.sshCommand`, `GIT_SSH_COMMAND`, or SSH
  settings such as `ProxyJump`).

Git's credential helpers and filter programs (`filter` in `.gitattributes`, other than Git LFS) are not run. The app asks
you to sign in instead, or says what it cannot do. The git-lfs program is not needed, except where a hook of
your repository calls it.

The terminal buttons take Windows Terminal, else PowerShell 7, Windows PowerShell or `cmd`; on a Mac iTerm or Terminal;
on Linux `$TERMINAL`, `x-terminal-emulator` or the first of the common ones that is there. **Open in editor** takes the
editor of Settings, else Notepad, the Mac's text editor or what `xdg-open` starts.

## What the app does not do yet

In these cases the app says so and leaves things as they were:

- HTTPS with a client certificate, or with certificate checks turned off (`http.sslVerify=false`) or with a
  certificate file of your own (`http.sslCAInfo`, `http.sslCAPath`), or only with a certain key of the server
  (`http.pinnedPubkey`).
- A push that has to be signed (`push.gpgSign`).
- Writing to a repository that keeps its references in a reftable. Such a repository can be read.
- In a repository with SHA-256 object names: adding, moving, locking, unlocking and removing worktrees, everything
  about submodules, and saving a remote.
- Staging or writing files that need a filter program of your own, or a `working-tree-encoding`.

## Upgrading from 0.34.3

Settings, repositories, identities and drafts carry over. The Git path you chose is kept in the settings file and not
used. **Speed up Git** is gone: the app uses neither Git's file monitor nor its untracked-files cache, and leaves the
repository's own settings as they are. Repository settings says when they are on and can turn them off.

## Where settings live

| System | File |
| --- | --- |
| Windows | `%LOCALAPPDATA%\SimpleGitDesktop\settings.json` |
| macOS | `~/Library/Application Support/SimpleGitDesktop/settings.json` |
| Linux | `${XDG_CONFIG_HOME:-~/.config}/SimpleGitDesktop/settings.json` |

To use a different file, set `SIMPLE_GIT_DESKTOP_SETTINGS_PATH` to its full path before starting the app. Uninstalling never deletes settings; remove the file yourself if you want a clean slate.

Settings are written whole to a file beside the old one, which then takes its place; the window waits for that when it
closes. A damaged settings file is kept as `settings.json.corrupt-<time>`. One that can't be read is never written over:
what you change then holds until the app closes.

When that file does not exist yet, the first start imports older settings once, read-only, and never changes the older file:

- the settings of the pre-release builds, from the `GitWorktreeClient` folder next to `SimpleGitDesktop` (`desktop-settings.json` on Windows, `settings.json` on macOS and Linux);
- otherwise, on Windows, the settings of R32, the earlier Windows-only release (`%LOCALAPPDATA%\GitWorktreeClient\settings.json`). Both versions can be installed side by side.
