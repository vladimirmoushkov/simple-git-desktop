# Install Git Worktree Client

Download the file for your system from the [Releases page](https://github.com/vladimirmoushkov/git-worktree-client/releases/latest). Every package includes the .NET runtime. The only other thing the app needs is Git, version 2.36 or later.

- [Windows](#windows)
- [macOS](#macos)
- [Linux](#linux)
- [Verify a download](#verify-a-download)
- [Where settings live](#where-settings-live)

## Windows

**Requires** Windows 10 or 11 (x64) and [Git for Windows](https://git-scm.com/download/win) 2.36 or later. The app finds `git.exe` on `PATH`, in `Program Files\Git`, in `%LOCALAPPDATA%\Programs\Git` or in a Scoop install.

### Installer (`.msi`)

1. Run `GitWorktreeClient-<version>-win-x64.msi`. It installs for your user only, so no administrator rights are needed. The default folder is `%LOCALAPPDATA%\Programs\Git Worktree Client`, and the wizard lets you choose another one.
2. Start **Git Worktree Client** from the Start menu.

The installer is not code-signed yet. If SmartScreen says *Windows protected your PC*, choose **More info › Run anyway**.

A newer installer upgrades the installed version in place. To uninstall, use **Settings › Apps › Installed apps › Git Worktree Client › Uninstall**. Your settings are kept.

For scripted installs:

```powershell
msiexec /i GitWorktreeClient-<version>-win-x64.msi /qn     # install silently
msiexec /x GitWorktreeClient-<version>-win-x64.msi /qn     # uninstall silently
```

### Portable (`.zip`)

1. Before extracting, right-click the zip › **Properties** › **Unblock**, so Windows does not mark every file as downloaded.
2. Extract the whole zip to a folder you can write to, for example `%LOCALAPPDATA%\Programs\GitWorktreeClient-<version>`.
3. Start `GitWorktreeClient.exe`. To open a checkout directly: `GitWorktreeClient.exe "C:\path\to\checkout"`.

To remove it, delete the folder.

## macOS

**Requires** a Mac with Apple silicon (M1 or later) and macOS 14 or later. Intel Macs are not supported. For Git, install the Xcode Command Line Tools (`xcode-select --install`) or Git from [Homebrew](https://brew.sh); the app finds either, and both are new enough.

> **Untested on a Mac.** The macOS package is built and verified on Linux: every executable is arm64 and its signature is checked. It has not yet been started on a Mac. Please [open an issue](https://github.com/vladimirmoushkov/git-worktree-client/issues) with what you see.

### Disk image (`.dmg`)

1. Open `GitWorktreeClient-<version>-osx-arm64.dmg`.
2. Drag **Git Worktree Client** onto **Applications**.
3. Eject the disk image.

### First start

The app is ad-hoc signed and not notarized, so macOS blocks the first start of the downloaded copy. Do **one** of these:

- **Finder:** open the app once and dismiss the warning. Then go to **System Settings › Privacy & Security**, click **Open Anyway** next to the message about Git Worktree Client, and confirm.
- **Terminal:** remove the quarantine flag, then open the app normally:

  ```sh
  xattr -dr com.apple.quarantine "/Applications/Git Worktree Client.app"
  ```

### Portable (`.zip`)

Unzip `GitWorktreeClient-<version>-osx-arm64.zip`, move `Git Worktree Client.app` to Applications if you want it there, then follow [First start](#first-start).

To uninstall, move the app to the Trash.

## Linux

**Requires** x86-64 Linux with an X11 session, or a Wayland session with Xwayland (the app is an X11 client). The `.deb`, `.rpm` and Arch packages pull in Git and the libraries the app needs through your package manager.

| Distribution | Install | Uninstall |
| --- | --- | --- |
| Ubuntu 24.04+, Debian 12+ | `sudo apt install ./git-worktree-client_<version>_amd64.deb` | `sudo apt remove git-worktree-client` |
| Fedora, RHEL 9 and its rebuilds | `sudo dnf install ./git-worktree-client-<version>-1.x86_64.rpm` | `sudo dnf remove git-worktree-client` |
| openSUSE Tumbleweed | `sudo zypper install --allow-unsigned-rpm ./git-worktree-client-<version>-1.x86_64.rpm` | `sudo zypper remove git-worktree-client` |
| Arch Linux | `sudo pacman -U git-worktree-client-<version>-1-x86_64.pkg.tar.zst` | `sudo pacman -R git-worktree-client` |

These were tested on Ubuntu 24.04 and 26.04, Debian 12 and 13, Fedora 42 and 45, AlmaLinux 9, openSUSE Tumbleweed and Arch Linux. Ubuntu 22.04 ships Git 2.34, which is too old, so `apt` refuses the package there; a newer Git (for example from the `git-core` PPA) is needed first, which has not been tested.

The packages install the app to `/opt/git-worktree-client`, the `git-worktree-client` command to `/usr/bin`, and a menu entry with icons. Start it from the application menu, or from a terminal with `git-worktree-client [path/to/checkout]`.

For other distributions, use the portable archive:

```sh
tar -xzf GitWorktreeClient-<version>-linux-x64.tar.gz
cd GitWorktreeClient-<version>-linux-x64
./git-worktree-client            # run without installing
./install.sh                     # or install for your user into ~/.local (no root)
```

`install.sh` adds a menu entry and the `git-worktree-client` command in `~/.local/bin`. Remove it with `~/.local/share/git-worktree-client/uninstall.sh`. The archive's `README.txt` lists the libraries to install on each distribution.

Optional: install Noto CJK and Noto Color Emoji fonts if you see boxes instead of CJK text or emoji.

## Verify a download

Each release has a `SHA256SUMS` file. Download it into the same folder as the package, then:

```sh
sha256sum --check --ignore-missing SHA256SUMS          # Linux
shasum -a 256 --check --ignore-missing SHA256SUMS      # macOS
```

```powershell
# Windows: compare with the line for your file in SHA256SUMS
(Get-FileHash .\GitWorktreeClient-<version>-win-x64.msi -Algorithm SHA256).Hash.ToLower()
```

## Where settings live

| System | File |
| --- | --- |
| Windows | `%LOCALAPPDATA%\GitWorktreeClient\desktop-settings.json` |
| macOS | `~/Library/Application Support/GitWorktreeClient/settings.json` |
| Linux | `${XDG_CONFIG_HOME:-~/.config}/GitWorktreeClient/settings.json` |

To use a different file, set `GIT_WORKTREE_CLIENT_SETTINGS_PATH` to its full path before starting the app. Uninstalling never deletes settings; remove the file yourself if you want a clean slate.

On Windows, the first start imports the settings of R32, the previous WPF release (`%LOCALAPPDATA%\GitWorktreeClient\settings.json`), once and read-only. Both versions can be installed side by side.
