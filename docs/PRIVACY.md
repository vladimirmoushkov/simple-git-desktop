# Privacy policy

Simple Git Desktop is a desktop Git client developed by Vladimir Moushkov and published as open source under the
GNU General Public License, version 3 or later. This policy covers every edition: the Microsoft Store package, the Windows MSI and zip, the macOS
and Linux packages, and builds from source.

**In short: the app collects nothing.** It has no telemetry, no analytics, no advertising, no account and no server.
What it stores stays on your computer. It connects to the servers of the repositories you work with and, unless you
turn it off, once a day to check for a new version (see "Updates" below).

## What the app stores on your computer

| What | Where | Contents |
| --- | --- | --- |
| Settings | Windows: `%LOCALAPPDATA%\SimpleGitDesktop\settings.json`; macOS: `~/Library/Application Support/SimpleGitDesktop/`; Linux: `~/.config/SimpleGitDesktop/` | The repositories you opened (their folders and the names you gave them), the commit identities you entered (name and email address), which sign-in method each remote uses (for example the path of an SSH key file), the servers you approved for your Windows account and the server certificates you chose to trust, your editor, the theme, the window's size, position and layout, and for the update check whether it is on, when it last asked and a version you chose to skip |
| Commit message drafts | `settings.drafts.json` beside the settings | Messages you typed and have not committed yet |
| Saved sign-ins, only when you ask for it | Windows Credential Manager, the macOS Keychain, or the Linux desktop's password store | The user name and password or token for a server, in the form Git Credential Manager uses; on Windows both see the same accounts |
| A sign-in kept for one repository, only when you ask for it | The same store, under the repository's address (server and path) | The user name and password or token. The repository's `.git/config` says that it has a sign-in of its own, without any secret |
| Your repositories | The repository's own folder | What Git would write there, the large files the app downloads, and the app's notes about work it has started, such as an unfinished merge |

The **Microsoft Store edition** runs in a package. Windows may keep the files the app writes under
`%LOCALAPPDATA%` in the package's own folder
(`%LOCALAPPDATA%\Packages\VladimirMoushkov.SimpleGitDesktop_07c5drsawp5ha\`) and deletes them when you uninstall
the app.

The app writes no password or token into its own files. It saves one only when you ask for it, in your system's
credential store; otherwise it is kept in memory until the app closes. Key passphrases are never saved. The app reads
saved sign-ins of Git Credential Manager from that store when a server asks for one. Where your Git settings switch saved
sign-ins off (an empty `credential.helper`), it neither reads nor saves any, except where you chose "HTTPS · account name"
or a sign-in of its own for a repository in Repository settings.

To remove what the app stored, delete the `SimpleGitDesktop` settings folder named above (and, for the Store edition,
uninstall the app). Saved sign-ins are removed with **Forget** in **GitHub accounts**, or in your system's credential
store. A sign-in kept for one repository is removed with **Forget sign-in** in Repository settings, by unticking "Use a
sign-in of its own for this repository" there, or by giving the remote another address or account there. Removing a
repository from the app's list or deleting its folder does not remove its entry from the store.

## What goes over the network

The app connects by itself, with its own engine, when you do something that needs a server:

- **Your remotes.** Clone, fetch, pull, push, rewriting a remote branch, testing a connection, and adding,
  initializing or updating submodules connect to the addresses in your repository's configuration. A submodule's
  address can come from the repository itself (`.gitmodules`).
- **Large files (Git LFS).** Switching, pulling, merging, cherry-picking, applying a stash, making a worktree, pushing
  and "Download LFS files" can connect to the large-file server. Its address comes from the remote, your settings or
  the repository's `.lfsconfig`, and that server can name further addresses to send or fetch the files.
- **Proxy.** A proxy set in your Git configuration or environment is used.
- **Your SSH program.** Where your settings ask for it, the connection is made by your own `ssh`.

Those servers (for example GitHub or your company's Git server) handle that traffic under their own policies. They get
what Git would send them: what you push or ask for, and your sign-in for that server.

Other programs can connect on their own when the app starts them: your repository's hooks, your signing program, your
editor and your terminal. Links you open from the app, such as **Download** in the update notice, open in your web
browser.

**Updates.** One request is not about your repositories: once a day at most, the app asks
`api.github.com` for the latest release of this project
(`https://api.github.com/repos/vladimirmoushkov/simple-git-desktop/releases/latest`). The request carries no cookies,
no account and nothing about you or your repositories; like every web request it shows GitHub your IP address, and its
User-Agent names the app and its version (`SimpleGitDesktop/<version>`). GitHub handles it under the
[GitHub Privacy Statement](https://docs.github.com/site-policy/privacy-policies/github-general-privacy-statement). When
a newer version exists, the status row offers **Download** (the release page in your browser) and
**Skip this version**. Turn the check off with **Check for updates** in Settings. The Microsoft Store edition never
checks: the Store updates it.

**Copy diagnostics** in Settings puts text on your clipboard for you to paste into a bug report; the app sends nothing
itself. The text names the app's version and edition, the operating system, the Rust build, the Git engine and its version, the display scale and theme, and counts about the open repository. It
leaves out repository paths, remote URLs, branch names, names and email addresses. Read it before you post it.

## The Microsoft Store

When you install the app from the Microsoft Store, Microsoft delivers and updates it under the
[Microsoft Privacy Statement](https://privacy.microsoft.com/privacystatement). Partner Center shows the developer
aggregated reports, such as install counts and crash reports that Windows collects; they do not identify you, and
the app adds nothing to them.

## Children

The app does not collect data from anyone, including children.

## Changes

Changes to this policy are made in this file; its history is in the
[repository](https://github.com/vladimirmoushkov/simple-git-desktop/commits/main/docs/PRIVACY.md).

## Contact

Questions: [open an issue](https://github.com/vladimirmoushkov/simple-git-desktop/issues). Security problems: see
[SECURITY.md](../SECURITY.md).

Last updated: 2026-12-27.
