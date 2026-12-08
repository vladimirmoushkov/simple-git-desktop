# Install Simple Git Desktop

Download the file for your system from the [Releases page](https://github.com/vladimirmoushkov/simple-git-desktop/releases/latest). Every package includes the .NET runtime. The only other thing the app needs is Git, version 2.36 or later.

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

The installer is not code-signed yet. If SmartScreen says *Windows protected your PC*, choose **More info › Run anyway**.

A newer installer upgrades the installed version in place. To uninstall, use **Settings › Apps › Installed apps › Simple Git Desktop › Uninstall**. Your settings are kept.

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

> **Untested on a Mac.** The macOS package is built and verified on Linux: every executable is arm64 and its signature is checked. It has not yet been started on a Mac. Please [open an issue](https://github.com/vladimirmoushkov/simple-git-desktop/issues) with what you see.

### Disk image (`.dmg`)

1. Open `SimpleGitDesktop-<version>-osx-arm64.dmg`.
2. Drag **Simple Git Desktop** onto **Applications**.
3. Eject the disk image.

### First start

The app is ad-hoc signed and not notarized, so macOS blocks the first start of the downloaded copy. Do **one** of these:

- **Finder:** open the app once and dismiss the warning. Then go to **System Settings › Privacy & Security**, click **Open Anyway** next to the message about Simple Git Desktop, and confirm.
- **Terminal:** remove the quarantine flag, then open the app normally:

  ```sh
  xattr -dr com.apple.quarantine "/Applications/Simple Git Desktop.app"
  ```

### Portable (`.zip`)

Unzip `SimpleGitDesktop-<version>-osx-arm64.zip`, move `Simple Git Desktop.app` to Applications if you want it there, then follow [First start](#first-start).

To uninstall, move the app to the Trash.

## Linux

**Requires** x86-64 Linux with an X11 session, or a Wayland session with Xwayland (the app is an X11 client). The `.deb`, `.rpm` and Arch packages pull in Git and the libraries the app needs through your package manager.

| Distribution | Install | Uninstall |
| --- | --- | --- |
| Ubuntu 24.04+, Debian 12+ | `sudo apt install ./simple-git-desktop_<version>_amd64.deb` | `sudo apt remove simple-git-desktop` |
| Fedora, RHEL 9 and its rebuilds | `sudo dnf install ./simple-git-desktop-<version>-1.x86_64.rpm` | `sudo dnf remove simple-git-desktop` |
| openSUSE Tumbleweed | `sudo zypper install --allow-unsigned-rpm ./simple-git-desktop-<version>-1.x86_64.rpm` | `sudo zypper remove simple-git-desktop` |
| Arch Linux | `sudo pacman -U simple-git-desktop-<version>-1-x86_64.pkg.tar.zst` | `sudo pacman -R simple-git-desktop` |

These were tested on Ubuntu 24.04 and 26.04, Debian 12 and 13, Fedora 42 and 45, AlmaLinux 9, openSUSE Tumbleweed and Arch Linux. Ubuntu 22.04 ships Git 2.34, which is too old, so `apt` refuses the package there; a newer Git (for example from the `git-core` PPA) is needed first, which has not been tested.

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
