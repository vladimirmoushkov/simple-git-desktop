# Install Simple Git Desktop

Choose the [1.0 RC1+BUILD003 pre-release](https://github.com/vladimirmoushkov/simple-git-desktop/releases/tag/v1.0.0-rc.1.build.3)
or the [latest stable release](https://github.com/vladimirmoushkov/simple-git-desktop/releases/latest).
Install Git 2.36 or later. The Rust edition runs without a .NET runtime and uses the same settings as 0.34.3.
[Verify the download](#verify-a-download) before running an installer. The Microsoft Store updates its own edition separately.

- [Windows](#windows)
- [macOS](#macos)
- [Linux](#linux)
- [Verify a download](#verify-a-download)
- [Where settings live](#where-settings-live)

## Windows

**Requires** Windows 10 or 11 (x64) and [Git for Windows](https://git-scm.com/download/win) 2.36 or later. The app finds `git.exe` on `PATH`, in `Program Files\Git`, in `%LOCALAPPDATA%\Programs\Git` or in a Scoop install.

### Installer (`.msi`)

1. Run `SimpleGitDesktop-<version>-win-x64.msi`. It installs for your user only, so no administrator rights are needed. The default folder is `%LOCALAPPDATA%\Programs\Simple Git Desktop`, and the wizard lets you choose another one.
2. Start **Simple Git Desktop** from the Start menu.

The MSI is unsigned. Verify the checksum and source first. If you trust this download and
[SmartScreen](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/publish-first-app)
shows a warning, the available steps are **More info → Run anyway**. Managed devices may block the installation.

Close all copies of the app before upgrading. In BUILD002, use **Alt+F4** if the X does not respond. The MSI replaces the existing installation. Windows lists RC1 and its
maintenance builds as `1.0.0`. Use `SimpleGitDesktop.exe --version` to check for `1.0.0-rc.1.build.3`.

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

**Requires** a Mac with Apple silicon (M1 or later) and macOS 14 or later. Intel Macs are not supported. For Git, install the Xcode Command Line Tools (`xcode-select --install`) or Git from [Homebrew](https://brew.sh); the app finds either, and both are new enough.

The Rust packages are built and smoke-tested on Apple silicon in CI. The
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

The Rust build targets x86-64 Linux with glibc 2.36 or newer, Vulkan and either X11 or Wayland.

The top bar doubles as the window title bar when the desktop allows the app to draw its own controls.
Drag the title or status row to move the window. Double-click a free part of either row to maximize or restore.
If your desktop requires its own title bar, the app hides its duplicate window controls.

When both displays are available, the app prefers X11. To use native Wayland for one launch, run
`SIMPLE_GIT_DESKTOP_WAYLAND=1 simple-git-desktop`. To request the window manager's frame instead,
run `SIMPLE_GIT_DESKTOP_LINUX_SYSTEM_FRAME=1 simple-git-desktop`. The desktop decides which frame it grants.
Native packages install dependencies through your package manager. The portable archive includes a list of the required libraries.

Use the filename exactly as downloaded. RC1+BUILD003 uses `1.0.0.rc.1.build.3` in the DEB and RPM filenames,
`1.0.0rc.1.build.3` in the Arch filename and `1.0.0-rc.1.build.3` in the portable archive.

| Distribution | Install | Uninstall |
| --- | --- | --- |
| Ubuntu 24.04+, Debian 12+ | `sudo apt install ./simple-git-desktop_<version>_amd64.deb` | `sudo apt remove simple-git-desktop` |
| Fedora | `sudo dnf install ./simple-git-desktop-<version>-1.x86_64.rpm` | `sudo dnf remove simple-git-desktop` |
| openSUSE Tumbleweed | `sudo zypper install --allow-unsigned-rpm ./simple-git-desktop-<version>-1.x86_64.rpm` | `sudo zypper remove simple-git-desktop` |
| Arch Linux | `sudo pacman -U simple-git-desktop-<version>-1-x86_64.pkg.tar.zst` | `sudo pacman -R simple-git-desktop` |

The Rust package checks cover Ubuntu 24.04, Debian 12, Fedora 45 and Arch Linux in clean containers.
Other distributions may need newer system libraries. The [desktop checks](RUST-REAL-MACHINES.md) cover native window behavior.

The packages install the app to `/opt/simple-git-desktop`, the `simple-git-desktop` command to `/usr/bin`, and a menu entry with icons. Start it from the application menu, or from a terminal with `simple-git-desktop [path/to/checkout]`.

For other distributions, use the portable archive:

```sh
tar -xzf SimpleGitDesktop-<version>-linux-x64.tar.gz
cd SimpleGitDesktop-<version>-linux-x64
./simple-git-desktop            # run without installing
./install.sh                     # or install for your user into ~/.local (no root)
```

`install.sh` adds a menu entry and the `simple-git-desktop` command in `~/.local/bin`. Remove it with `~/.local/share/simple-git-desktop/uninstall.sh`. The archive's `README.txt` lists the libraries to install on each distribution.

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

## Faster on large repositories

On a working tree with tens of thousands of files, `git status` spends most of its time looking at every file and folder. Git has two settings that avoid that work, and Simple Git Desktop turns them on for a repository when you add it, unless you untick **Speed up Git for this repository**:

- `core.fsmonitor=true`: Git's built-in file monitor, one small background process per worktree that tells Git which files changed. Windows and macOS, Git 2.37 or later; not on a network drive, where Git refuses it.
- `core.untrackedCache=true`: Git remembers which folders hold untracked files and reads again only the folders that changed.

They are written with `git config --local`, in the repository and in each initialized submodule. Your global and system Git configuration are never changed. Other Git tools that open the repository (the command line, editors) use them too.

- **Clone** has the checkbox, ticked by default; your last answer becomes the default.
- **Add existing** and **Initialize** have no dialog: the status row says `Git speed-ups turned on for <name>` with **Undo**.
- **Repository settings** has a **Speed up Git** checkbox to turn them on or off later. Off unsets both keys, removes the caches from the index and stops the repository's file monitor processes.
- The first start of a version with this option offers once, in the status row, to speed up the repositories already in your list.

To turn them off by hand in a repository:

```sh
git config --local --unset core.fsmonitor
git config --local --unset core.untrackedCache
git update-index --no-untracked-cache --no-fsmonitor
git fsmonitor--daemon stop
```

## Where settings live

| System | File |
| --- | --- |
| Windows | `%LOCALAPPDATA%\SimpleGitDesktop\settings.json` |
| macOS | `~/Library/Application Support/SimpleGitDesktop/settings.json` |
| Linux | `${XDG_CONFIG_HOME:-~/.config}/SimpleGitDesktop/settings.json` |

To use a different file, set `SIMPLE_GIT_DESKTOP_SETTINGS_PATH` to its full path before starting the app. Uninstalling never deletes settings; remove the file yourself if you want a clean slate.

When that file does not exist yet, the first start imports older settings once, read-only, and never changes the older file:

- the settings of the pre-release builds, from the `GitWorktreeClient` folder next to `SimpleGitDesktop` (`desktop-settings.json` on Windows, `settings.json` on macOS and Linux);
- otherwise, on Windows, the settings of R32, the previous WPF release (`%LOCALAPPDATA%\GitWorktreeClient\settings.json`). Both versions can be installed side by side.
