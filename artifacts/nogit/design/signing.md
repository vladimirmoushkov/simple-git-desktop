# Signed commits: design (lane signing, 2026-12-23, base 0b1a9348)

[R] = I ran it here (Git 2.56.1, gpg 2.2.27, OpenSSH 8.9, Linux). [S] = read in our own source or libgit2's, not run. Nothing was run on Windows or macOS.

## 1. One helper: `native_write/signing.rs`
- `Signer::prepare(git, repo, wanted, operation) -> Result<Option<Signer>>`: reads all settings before the first write. `None` when nothing is to be
  signed. `wanted`: `Config` (commit.gpgSign) or `Asked(key)` (`gpg-sign` of `sequencer/opts`).
- `create_commit(repo, signer: Option<&Signer>, author, committer, message, tree, parents, cancel) -> Result<Oid>` replaces the five `repo.commit(None, ..)`
  calls: commit.rs:434, integrate.rs:977, pick.rs:369, rewrite.rs:406 and :411. Without a signer it is that call, unchanged.
- With one: `repo.commit_create_buffer` gives the exact buffer (cleaned message, after the hooks), the program signs it, CR before LF goes, the header is inserted
  as Git does it, and the bytes are written as a commit object. In Git it is the last header, after `encoding`; each further line of the signature begins with a blank, and the line feed
  at its end gives no line of its own [R]. git2's `commit_signed` is not used: it turns that line feed into one more line, " " [S], so the id would differ.
- Header: `gpgsig` (SHA-1) or `gpgsig-sha256` (SHA-256), chosen by `object_id::Format`.

## 2. Settings
| Setting | As Git [R] |
| --- | --- |
| commit.gpgSign | the only switch for commit, merge, pick, squash. No operation has its own (`merge.gpgSign` and the like do nothing); stash never signs; undo makes no commit (ours) |
| `options.gpg-sign` in sequencer/opts | Git writes it (empty) for a list of picks when commit.gpgSign is on, and no such file when it is off. Read and written by us (pick.rs). It signs the picks after the resolved one; the resolved one follows the config as it is at `--continue`. Without the entry all follow the config |
| gpg.format | openpgp, x509, ssh; another value: Git's error, exit 128. Lower case only |
| gpg.program = gpg.openpgp.program (the last one wins), gpg.x509.program, gpg.ssh.program | one path, not a command line, no shell. `~/` expanded. No slash: looked up in PATH. `gpg.program` does not count for x509 and ssh: without a setting of their own they start `gpgsm` and `ssh-keygen` |
| user.signingKey | else openpgp/x509: `Name <email>` of the committer; ssh: defaultKeyCommand. ssh: `key::...` or `ssh-...` goes to a temporary file with `-U`; else a path, `~/` expanded |
| gpg.ssh.defaultKeyCommand | **no shell**: Git splits it at blanks, with `'`, `"` and `\` as quotes, and starts the program itself; `$HOME`, `*`, `;`, `\|`, `>` and `#` arrive as they are written, and `~/` is not expanded. A quote that is not closed: exit 128. The first output line must begin with `key::` or `ssh-` (section 3 of `signing-behaviour.md`) |
| gpg.minTrustLevel | for verifying only: every valid value signs, in upper case too; an invalid, empty or missing value stops the signing, exit 128 |

Commands: `<gpg> --status-fd=2 -bsau <key>`, buffer on stdin, good only with exit 0 and a line `[GNUPG:] SIG_CREATED `; `<ssh-keygen> -Y sign -n git -f <key> [-U] <file>`,
buffer in a private file in the temporary folder, signature read from `<file>.sig`; all are removed on every way out.

## 3. Order and what is held while the program waits
| Operation | Before | While waiting | After a failure or Cancel |
| --- | --- | --- | --- |
| commit | as today, through the commit-msg hook | no lock. Branch, index and MERGE_HEAD as they were | nothing but COMMIT_EDITMSG (and the index's cache tree): the staged files stay. Same as Git [R] |
| merge | files and index written, MERGE_* written, hooks | no lock; the merge shows as in progress, as in Git [R] | the merge stays in progress, staged: Git's state [R]. So here Cancel is **not** "nothing changed" |
| pick, each commit | files, index, CHERRY_PICK_HEAD, MERGE_MSG | no lock; the pick shows as in progress [R] | stays in progress; Continue signs again. Same as Git [R] |
| squash | all checks | **signing moves before `HeadLock::take`** (today the objects are made under HEAD.lock) | only unreachable objects |
Then: MERGE_HEAD or CHERRY_PICK_HEAD is looked at again (waiting can take minutes; commit does this already), the branch moves with its old value expected.
Git itself holds index.lock during `commit -a` [R]; we have no such command. The app's own write lock is held, so its other writes to this repository wait.

## 4. The process
- stdout and stderr apart, stdin written by a thread, working folder = top of the checkout, `GIT_*` as the hooks get them. No window on Windows (CREATE_NO_WINDOW, job object), as for hooks.
- Unix: a **session of its own** (`setsid`), not only a group. In a group, ssh-keygen that asks on a terminal is stopped by the system and hangs [R]; in a session it fails or uses SSH_ASKPASS [R].
  BUILD004 used a group, so it has that hang when it is started from a terminal (concluded, not run with BUILD004).
- Passphrase: gpg-agent's pinentry. ssh-keygen: the agent, or SSH_ASKPASS, which it uses only with DISPLAY or SSH_ASKPASS_REQUIRE [R]. BUILD004 passed the environment on and had nothing of its own. So do we, GPG_TTY
  included; when an ssh key fails without either, our error adds one sentence: load the key into the agent. A question window of the app is for later, with lane ssh-program.
- LC_ALL: BUILD004 set `C`. With it gpg does not find a key by a name such as "Jörg" [R]. So the person's own locale is passed on.
- Cancel kills the group or job. gpg-agent and an open pinentry are not ours and stay: the window stays until it is answered [R]; no signature comes of it.
  On Windows an agent that this gpg started may be in our job and end with it (not run).
- Finding the program. Unix: PATH as the app has it, then /usr/local/bin, /opt/homebrew/bin, /opt/local/bin. BUILD004 had this list for `git` only, so from the Dock it did not find a Homebrew gpg [S].
  Windows: BUILD004's order for local commands: Git for Windows' `mingw64\bin`, `usr\bin`, `~\bin`, then PATH [S]. So Git's own gpg comes before Gpg4win unless gpg.program says otherwise. HOME is set as Git does.
- Errors: Git's words with the program's stderr (`error: gpg failed to sign the data:`, `fatal: failed to write commit object`, exit 128; a pick: `error: ...`, exit 1) [R]. No secret passes through us:
  we never read a passphrase; the buffer and the key's file name are not logged.

## 5. Trust
A folder of another user is not opened (`native_open.rs`, safe.directory), nor opened for a write (libgit2's ownership check) [S]. Hooks of the repository run on the same condition, so gpg.program in its config reaches no further than
`.git/hooks` does now. No extra question; the same as Git.

## 6. Refused by name (nothing changed)
`%(prefix)/` and `~user/` in a path; a value that is not UTF-8; a setting without a value or an unknown gpg.format (Git stops too, but only after the hooks; we stop before); (a repository with `extensions.compatObjectFormat`, whose commits have two signatures, is not opened at all);
on Windows a script as gpg.program when Git for Windows' `sh` is missing. As today: i18n.commitEncoding, tag and push signing (not touched).

## 7. Decided by the coordinator
1. Cancel is offered in merge and squash only while the program is waited for ("Waiting for your signing program..."). After a Cancel a merge says that it is in progress, with its files staged: commit it or abort it.
2. Squash signs the replayed commits as BUILD004 did, each with its own committer's key unless user.signingKey names one. When one cannot be signed, nothing is changed and the message names that commit and the setting.
3. The person's own locale, and the longer PATH on macOS, last and only for a name without a slash.
4. safe.directory only, as for hooks.
5. The commit is not made when what is staged, HEAD, MERGE_HEAD or CHERRY_PICK_HEAD changed while the program was waited for. `sgd-merging` goes only after the commit. The app's own question window comes through `question_environment` in signing.rs.

6. A merge signs since the commit "A merge signs its commit"; a merge that stops at a conflict signs nothing, the commit that ends it does.

7. The passphrase of an SSH key: only ssh-keygen starts again after the answer, never the operation (hooks have run, a merge is in progress). No limit on wrong answers; asked once per operation; Cancel in the dialog is the operation's Cancel; the person's own `SSH_ASKPASS` comes first. The passphrase lives as long as the operation's `Signer`.

## 8. Files and tests
New: `native_write/signing.rs`, `tests/native_signing.rs`. A few lines: guards.rs (drops the refusal), merge_state.rs:90, rewrite.rs:321 and 390-413, commit.rs:434, integrate.rs:977, pick.rs:369 and `gpg-sign`/opts, hooks.rs (its `os` part shared).
Changed on purpose, since they assert the refusal: native_sha256_writes, native_wiring, local_writes (commit, t5d_state, t5d_rewrite), workspace changes_actions. Each becomes a test of a signed commit or of a failing signer, none is dropped.
Twins against Git: ssh ed25519 (same commit id) for commit, root commit, merge, resolved merge, pick, list of picks with a stop, squash, both hash formats, message changed by commit-msg; gpg (same buffer, `git verify-commit`);
every settings row; key with spaces, `~`, literal key through an agent of the test; failing, missing and killed program; Cancel during each operation with a second Git reading and committing meanwhile; signing off again; no file left in TMPDIR.
A stand-in program that records arguments, folder, environment and locks compares ours with Git's. x509: arguments only, by the stand-in, unless gpgsm can make a test certificate here. Windows and macOS: only on GitHub.
