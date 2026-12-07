# Security policy

## Reporting a vulnerability

Please report security problems privately through GitHub: open the repository's **Security** tab and choose **Report a vulnerability**. Do not open a public issue.

Include the version and package, your OS, the steps to reproduce, and what an attacker could achieve. You should get a reply within a week. Once a fix is released, the report is published with credit to you, unless you prefer otherwise.

## Supported versions

Only the latest release receives security fixes.

## What is in scope

Git Worktree Client runs your installed Git and the credential helpers you choose (Git Credential Manager, OpenSSH, Pageant). The app stores the sign-in method, the helper path and the key file path in its settings. It never stores passwords, passphrases, PINs or tokens, and the clone dialog refuses an HTTPS URL that contains a password.

Especially relevant reports:

- content of a repository (file names, branch names, configuration, hooks) that makes the app run an unintended command or write outside the repository;
- credentials or tokens that appear in the settings file, logs or the user interface;
- a Git write that leaves a repository in a state the equivalent `git` command would not.
