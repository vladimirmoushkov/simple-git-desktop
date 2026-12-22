# No-Git migration: owner decisions at G1

These come from the four lanes' wave-1 work and the five Opus reviews (artifacts\nogit\*\review-g1.md and the
rechecks). Each decision has a recommendation. Wave 2 writes (staging, commit, switch, branches) and network work can't
land until the decisions that block them are made.

## Owner answers (2026-12-15)

| # | Decision | Answer |
| --- | --- | --- |
| 1 | libgit2's git.exe probe | **Patch it out** (vendored libgit2-sys via `[patch.crates-io]`). |
| 2 | System config and line endings | **Read Git for Windows' system file** at its two standard install paths, with no search. |
| 4 | Hooks | **Run hooks with Git's `sh`.** On Windows: `sh.exe` from the same fixed Git for Windows paths as decision 2, looked up only when an active hook exists. Elsewhere: `/bin/sh`. When a hook is active and no `sh` is found, refuse with a message. A hook that runs `git` itself is the user's own code, like an ssh_config `ProxyCommand`; the process gate treats a hook's descendants as the user's. |
| 9 | Network | **"Find a library that would work."** Instead of the app's own subtransports: research existing libraries for HTTPS and SSH (licence, Windows/macOS/Linux, key types, agents, ssh_config, proxies, corporate auth). The library research goes first; decisions 10-13 wait for it. |
| 9-14 (after research) | Network | **libgit2's own transports** (WinHTTP, SecureTransport, OpenSSL 3; SSH through libssh2 with OpenSSL 3 built in), licence check narrowed to OpenSSL 3+; Linux uses the distribution's libssl3; Windows-account sign-in only for approved servers; Strawberry Perl portable for local builds. 10 is moot (no ssh process); 11-14 stand. See `network/network-decisions.md`. |
| 3, 3b, 5-8, 14-17 | The rest | The recommendations below stand unless the owner says otherwise (stated when the questions were asked). |

## A. Configuration and Git's installation

**1. libgit2 looks for Git when it starts (Windows).** Blocks: the spec's "no Git lookup".
- What happens: at init, libgit2 checks PATH for `git.exe`/`git.cmd` and reads Git for Windows' registry key, to guess
  the system config folder and the template folder.
  - It only checks that files exist; it never starts them.
  - No public API prevents it.
- Options:
  - (a) A two-line patch to the bundled libgit2 (`[patch.crates-io]`, a vendored libgit2-sys) that turns the guess off.
  - (b) Accept it as "a lookup but no launch", and document it.
- **Recommendation: (a).**

**2. Which system settings file the app reads, and line endings (Windows).** Blocks: native staging, commit and
switch.
- What happens:
  - Git for Windows' installed `etc\gitconfig` sets `core.autocrlf=true`, `core.symlinks` and the LFS filter.
  - Today the built-in engine reads only `%PROGRAMDATA%\Git\config`. So files with CRLF line endings show as modified,
    and native staging would commit CRLF blobs where your terminal's Git would commit LF.
- Options:
  - (a) Also read Git for Windows' system file at its two standard locations, `%ProgramFiles%\Git\etc\gitconfig` and
    `%LOCALAPPDATA%\Programs\Git\etc\gitconfig`. A fixed-path read: no PATH or registry search.
  - (b) Read no installation file; users who rely on it must set `core.autocrlf` themselves.
  - (c) Act as if `core.autocrlf=true` on Windows when no system file sets it.
- **Recommendation: (a).** It matches the terminal for standard installs, without searching for Git.

**3. "Speed up Git"** (fsmonitor and untracked cache). The built-in engine can't run Git's fsmonitor daemon.
- **Recommendation:** hide the feature, and its one-time offer, under the built-in engine. Leave repositories' existing
  settings untouched.

**3b. A personal config file in the XDG folder while `GIT_CONFIG_GLOBAL` is set.** This happens only in isolated or
test setups, never for a normal user (to be confirmed by lane A's recheck).
- What happens: Git ignores `$XDG/git/config` when `GIT_CONFIG_GLOBAL` is set, but libgit2 would read it. Lane A made
  the built-in engine refuse to open in that case, so it never silently reads settings Git wouldn't.
- **Recommendation: keep the refusal.**

## B. Things libgit2 doesn't do, which Git does during writes

**4. Hooks.** pre-commit, commit-msg, prepare-commit-msg, post-commit, post-checkout, post-index-change,
reference-transaction, pre-push.
- Options:
  - (a) Refuse an operation whose hooks are active, with a clear message.
  - (b) Run the hooks ourselves. That means starting `sh`, which ships with Git.
  - (c) Ignore them, with a warning.
- **Recommendation: (a)** for hooks that can block or change the operation (pre-commit, commit-msg,
  prepare-commit-msg, pre-push, reference-transaction). **(c), a one-time notice per repository,** for post-commit,
  post-checkout and post-index-change.

**5. Clean/smudge filters, including Git LFS.**
- **Recommendation:** refuse staging, checkout and switch for paths with a `filter` attribute, with a message. LFS
  support is a later project.

**6. Signed commits, commit encoding, `commit.cleanup=scissors`, a multi-character or `auto` `core.commentChar`.**
- **Recommendation:** refuse the commit when one of these is set, naming the setting. Signing could come later.

**7. Branch rename.**
- libgit2's rename deletes the old name before it checks the new one, which can lose the branch.
- Git also rewrites the HEAD of other worktrees that have the branch checked out.
- **Recommendation:** the app's own rename that mirrors Git:
  - create the new name;
  - move the config, the reflog and every worktree's HEAD;
  - then delete the old name.

**8. Git's own background maintenance** (`gc --auto`, `maintenance run --auto`). Native writes won't start it, so loose
objects accumulate until Git runs in a terminal.
- **Recommendation:** accept for now, and note it in the docs.

## C. Network

**9. How the app talks to remotes.**
- Options:
  - (a) The app supplies the connection to libgit2:
    - HTTPS over the ureq/rustls the update check already uses (the spike passed);
    - SSH by starting the user's own `ssh` or `plink`, which keeps ssh_config, agents, Pageant and FIDO keys working.
  - (b) libssh2 and OpenSSL inside libgit2. The licence audit forbids them today, and libssh2 on Windows takes RSA keys
    only.
- **Recommendation: (a).**

**10. May the app start `ssh` or `plink`?** Neither is Git. A user's own ssh_config `ProxyCommand` could still start
anything, Git included.
- **Recommendation: yes,** and treat the user's ssh_config as theirs.

**11. HTTPS sign-in without Git Credential Manager** (GCM starts Git itself).
- **Recommendation:**
  - read and write the operating system's credential store in GCM's format (Windows Credential Manager
    `git:https://host` entries, the macOS Keychain, libsecret);
  - ask for a username and token when nothing is stored;
  - no GitHub browser sign-in in this migration, because it would need an OAuth client ID.

**12. Corporate HTTPS features:** NTLM/Negotiate (on-premises Azure DevOps Server), client certificates, `http.sslCAInfo`,
`http.sslVerify=false`.
- **Recommendation:** refuse each with a message naming it, for now. Proxies are supported (`http.proxy`, environment
  variables, `no_proxy`).

**13. Pushing to a repository on the same machine.**
- libgit2 refuses every push into a non-bare repository, where Git allows branches that aren't checked out there.
- It also skips the receiving repository's hooks: a `pre-receive` that refuses was bypassed in a test.
- **Recommendation:**
  - refuse local pushes into non-bare repositories;
  - refuse local pushes when the receiving repository has hooks or `receive.*` settings;
  - allow plain bare remotes.

**14. May a reviewer download an OpenSSH server image to test SSH against a real sshd?** The tests used a Python
stand-in.
- **Recommendation:** not now. Test SSH against your real servers by hand before the release.

## D. Small confirmations

**15.** "Copy commit details" replaces "Show commit in terminal". Today it copies the ID, parents, author, date and
subject; the full message will be added. **Recommendation: confirm.**

**16.** Commit `tools/nogit/` (the launch checker and its source-only probe tools) to the repository.
**Recommendation: yes.**
