# Simple Git Desktop interface and authentication design

## Palette and placement

Use an ink-navy title area with off-white text, a separate slate-violet surface for repository, worktree and branch pickers, and brighter neutral surfaces for the lists, editor and comparison. The sync action has an off-white fill and ink text. Indigo carries focus and selection. Added diff lines use blue and removed lines use rose. Tune the three surfaces separately for light and dark Windows settings and keep the system brushes for contrast themes. This follows Fluent’s use of neutral surfaces for hierarchy and a limited accent for interaction. [Windows color guidance](https://learn.microsoft.com/en-us/windows/uwp/design/style/color) · [Fluent color roles](https://fluent2.microsoft.design/color)

Inset the repository control from the dividers. Keep Worktree and Branch adjacent. Put the status, progress and cancellation in the dark header beneath the controls. Put New and Delete inside the worktree and branch lists. Preserve the existing move, lock and merge workflows and require an explicit target for a safe Git deletion. Keep a drag area and fit the native caption controls at minimum width. [Windows title bar guidance](https://learn.microsoft.com/en-us/windows/apps/design/basics/titlebar-design)

Put File Explorer and CMD in the working-file comparison toolbar beside the diff modes. Explorer selects the current file when it exists and opens its nearest available directory otherwise. CMD opens in that directory. Keep commit inspection available in Terminal through the History context menu. Place the composer’s expand icon inside the upper-right of the message field. Share its action row between a compact identity selector and Commit. Keep Undo and Squash icons at the right of the History range, with selection and branch state determining whether they can run.

## Repository settings and identities

The repository pencil opens one dialog for the alias, repository commit identity and remotes. The default commit identity and repository identity both select from the same profile list, with an Edit identities action that opens a dedicated manager. Preserve existing saved names and emails as profiles. Automatic author selection uses Git’s effective worktree and repository configuration, with the selected app default as fallback. Remote sign-in accounts are independent of commit authors.

## Remote authentication

The built-in engine runs no SSH client program, no Plink and no Git Credential Manager: it speaks HTTPS and SSH itself through libgit2 and reads and writes the system's credential store itself. A remote has one of four modes.

| Choice | How it runs |
|---|---|
| Automatic | The engine reads the user's SSH configuration, tries the SSH agent and the default keys, and uses the sign-in saved for the server. It asks when it needs something. |
| HTTPS, account name | The remote's account name is the user name of the URL. The password or token is asked for once and can be saved in the system's credential store. |
| SSH, private key file | Uses this key only. A passphrase is asked for if the key has one and kept in memory for the session. |
| SSH, agent | Uses the keys of the running agent: the OpenSSH agent, Pageant on Windows, or the agent `SSH_AUTH_SOCK` names. A saved Pageant choice reads as this mode. |

Persist the mode and the key path per repository and remote. Keys, passphrases and tokens are never persisted by the app: a token goes only to the system's credential store, and only when the person ticks Save. Keep normal host-key verification: an unknown server asks first (Trust and continue, Cancel focused by default), a changed key has no way on, and a trusted certificate is remembered by host, port and fingerprint. The decisions that outlive a session (Windows account approvals, trusted certificates) are kept in the settings file and can be removed in Settings. Every question is a dialog over the operation that asked it (`docs/DESIGN.md`, Dialogs, "Sign-in dialogs"); Cancel ends the operation as cancelled and nothing is retried on its own.

What this build cannot do yet, and says: save a sign-in where the engine cannot write the credential store (the Sign in button is off, with its reason), forget a saved sign-in (waits for the store's writer), and restore a trusted certificate to the engine after a restart (the engine takes it again from the settings once it has a way to name host and port).

## Initial comparison and verification

Open the first available uncommitted file when a checkout loads. In a clean checkout, open the first changed file from its tip commit. Respect a user selection made while Git is reading. Keep this behavior scoped to checkout opening so Refresh preserves the selected file and viewport.

Build and exercise the title layout, both themes, the author and repository dialogs, automatic comparison, launch targets and safe deletion on disposable checkouts. Exercise authentication routing with local fixtures and verify that the configured mode reaches each transport without exposing secrets. Report hardware and live sign-in checks separately from the local routing tests.
