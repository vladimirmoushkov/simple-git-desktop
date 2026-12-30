# Security policy

## Reporting a vulnerability

Please report security problems privately through GitHub: open the repository's **Security** tab and choose **Report a vulnerability**. Do not open a public issue.

Include the version and package, your OS, the steps to reproduce, and what an attacker could achieve. You should get a reply within a week. Once a fix is released, the report is published with credit to you, unless you prefer otherwise.

## Supported versions

Only the latest release receives security fixes.

## What is in scope

Simple Git Desktop reads and writes repositories and connects to their servers with its own engine. It starts no Git and no credential helper. It does start your repository's hooks, your signing program and, where your settings ask for it, your SSH program. The app stores the sign-in method and the key file path in its settings. It writes no password, passphrase, PIN or token into its own files; a password or token goes into your system's credential store, and only when you ask for that. The clone dialog refuses an address that contains a password. ([docs/PRIVACY.md](docs/PRIVACY.md) lists what is stored where.)

Especially relevant reports:

- content of a repository (file names, branch names, configuration, hooks) that makes the app run an unintended command or write outside the repository;
- credentials or tokens that appear in the settings file, logs or the user interface;
- a write that leaves a repository in a state the equivalent `git` command would not, other than the differences described in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).
