# Privacy policy

Simple Git Desktop is a desktop Git client developed by Vladimir Moushkov and published as open source under the
Apache License 2.0. This policy covers every edition: the Microsoft Store package, the Windows MSI and zip, the macOS
and Linux packages, and builds from source.

**In short: the app collects nothing and sends nothing.** It has no telemetry, no analytics, no advertising, no
account and no server. What it stores stays on your computer, and it reaches the network only through the Git
commands you start.

## What the app stores on your computer

| What | Where | Contents |
| --- | --- | --- |
| Settings | Windows: `%LOCALAPPDATA%\SimpleGitDesktop\settings.json`; macOS: `~/Library/Application Support/SimpleGitDesktop/`; Linux: `~/.config/SimpleGitDesktop/` | The repositories you opened (their folders and the names you gave them), the commit identities you entered (name and email address), which sign-in method each remote uses (for example "Git Credential Manager" or the path of an SSH key file), the Git and editor programs you chose, the theme, and the window's size, position and layout |
| Commit message drafts | `settings.drafts.json` beside the settings | Messages you typed and have not committed yet |
| Git locations | `SimpleGitDesktop/git-locations-v1.json` in the local application-data folder | Where your Git keeps its configuration files, so the next start is faster |
| Temporary files | The system's temporary folder | Very large comparisons are spooled to disk while they are shown and deleted when they close |

The **Microsoft Store edition** runs in a package. Windows may keep the files the app writes under
`%LOCALAPPDATA%` in the package's own folder
(`%LOCALAPPDATA%\Packages\VladimirMoushkov.SimpleGitDesktop_07c5drsawp5ha\`) and deletes them when you uninstall
the app.

The app never stores passwords, tokens or key passphrases. Sign-in stays with Git and its helpers (Git Credential
Manager, the operating system's credential store, an SSH agent or Pageant).

To remove everything the app stored, delete the `SimpleGitDesktop` settings folder named above (and, for the Store
edition, uninstall the app).

## What goes over the network

Nothing, from the app itself. When you clone, fetch, pull or push, or sign in to GitHub, the app runs your installed
Git, which contacts the remotes you configured, with your Git configuration and credential helpers. Those servers
(for example GitHub or your company's Git server) handle that traffic under their own policies. Links you open from
the app, such as **Get Git…**, open in your web browser.

**Updates.** A future version may check for updates: it would ask `api.github.com` for the latest release of this
project, which sends what every web request sends (your IP address and the app's name and version), and you could
turn the check off in Settings. The Microsoft Store edition never checks: the Store updates it.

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

Last updated: 2026-12-08.
