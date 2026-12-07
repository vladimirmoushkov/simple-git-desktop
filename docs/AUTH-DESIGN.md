# Git Worktree Client interface and authentication design

## Palette and placement

Use an ink-navy title area with off-white text, a separate slate-violet surface for repository, worktree and branch pickers, and brighter neutral surfaces for the lists, editor and comparison. The sync action has an off-white fill and ink text. Indigo carries focus and selection. Added diff lines use blue and removed lines use rose. Tune the three surfaces separately for light and dark Windows settings and keep the system brushes for contrast themes. This follows Fluent’s use of neutral surfaces for hierarchy and a limited accent for interaction. [Windows color guidance](https://learn.microsoft.com/en-us/windows/uwp/design/style/color) · [Fluent color roles](https://fluent2.microsoft.design/color)

Inset the repository control from the dividers. Keep Worktree and Branch adjacent. Put the status, progress and cancellation in the dark header beneath the controls. Put New and Delete inside the worktree and branch lists. Preserve the existing move, lock and merge workflows and require an explicit target for a safe Git deletion. Keep a drag area and fit the native caption controls at minimum width. [Windows title bar guidance](https://learn.microsoft.com/en-us/windows/apps/design/basics/titlebar-design)

Put File Explorer and CMD in the working-file comparison toolbar beside the diff modes. Explorer selects the current file when it exists and opens its nearest available directory otherwise. CMD opens in that directory. Keep commit inspection available in Terminal through the History context menu. Place the composer’s expand icon inside the upper-right of the message field. Share its action row between a compact identity selector and Commit. Keep Undo and Squash icons at the right of the History range, with selection and branch state determining whether they can run.

## Repository settings and identities

The repository pencil opens one dialog for the alias, repository commit identity and remotes. The default commit identity and repository identity both select from the same profile list, with an Edit identities action that opens a dedicated manager. Preserve existing saved names and emails as profiles. Automatic author selection uses Git’s effective worktree and repository configuration, with the selected app default as fallback. Remote sign-in accounts are independent of commit authors.

## Remote authentication

| Choice | How it runs |
|---|---|
| Git defaults | Use the installed Git configuration and its configured credential or SSH helpers. |
| HTTPS | Use the Git Credential Manager helper. The remote can have an account name. GCM handles browser sign-in and Windows credential storage. |
| OpenSSH private key | Select the installed SSH client and an existing key file. Use that identity for the selected remote. An agent can provide an unlocked key. |
| OpenSSH agent or security key | Use the selected OpenSSH client with its configured agent, host aliases and security-key identities. |
| PuTTY Pageant or YubiKey | Use Plink with Pageant for authentication, including an already configured PIV-backed identity. |

Persist the authentication choice and local paths per repository and remote. Apply it only to the Git process for that remote. Keep keys, passphrases, PINs and tokens with Git Credential Manager, OpenSSH or Pageant. Keep normal host-key verification. Expose the choices for clone and remote checks as well as fetch, pull, push and a confirmed remote rewrite. [Git SSH environment](https://git-scm.com/docs/git#Documentation/git.txt-codeGITSSHCOMMANDcode) · [GCM credential stores](https://github.com/git-ecosystem/git-credential-manager/blob/main/docs/credstores.md) · [Windows OpenSSH key management](https://learn.microsoft.com/en-us/windows-server/administration/openssh/openssh_keymanagement)

## Initial comparison and verification

Open the first available uncommitted file when a checkout loads. In a clean checkout, open the first changed file from its tip commit. Respect a user selection made while Git is reading. Keep this behavior scoped to checkout opening so Refresh preserves the selected file and viewport.

Build and exercise the title layout, both themes, the author and repository dialogs, automatic comparison, launch targets and safe deletion on disposable checkouts. Exercise authentication routing with local fixtures and verify that the configured mode reaches each transport without exposing secrets. Report hardware and live sign-in checks separately from the local routing tests.
