# The person's own ssh program as a transport

Design note, 2026-12-23, lane `ssh-program`, from `0b1a9348`, with the decisions made on it. **R** = run here, **S** = read in source only.

## 1. Decision

A Rust subtransport in a new module `network_ssh_program.rs`, not libgit2's `ssh_exec.c`. `git2::transport::register` takes a
private scheme once, before the first connection; `Link::new` decides, puts a plan (arguments, folder, environment) in a table and
gives libgit2 the address `sgd-ssh-program://<number>/`. All other addresses go to libssh2 as today. No libgit2 patch is expected
(to be confirmed by the first build: the lookup by prefix is S).

Why not `ssh_exec.c` (S): `GIT_SSH` wins over `core.sshCommand` (Git: the other way round); no variants; it reads the process's
variables, not the `Git` value's; it does not capture stderr; it has no Cancel; `ssh.c` picks one transport when compiled. All of that
would be a large patch, and the process handling exists in Rust already (`native_write/hooks.rs`: job or process group, no window).

## 2. When, and what is started

What Git does with an address and the settings is in `ssh-behaviour.md` (R). The person's address is passed as it is written; ssh applies its own ssh_config.

| Case | Started |
| --- | --- |
| Profile of the app (key, agent, Pageant) and any case below | BUILD004's command: `'<client>' -o IdentitiesOnly=yes -i '<key>'`, `'<client>'`, `'<client>' -agent -batch`; variant ssh or plink |
| `GIT_SSH_COMMAND`, else `core.sshCommand` | through `sh -c '<command> "$@"' <command> ...` when it has a shell character, else directly |
| `GIT_SSH` | the program itself, never a shell |
| None of them, but ssh_config needs OpenSSH (everything `resolve` refuses today), or the key is a FIDO key or has a certificate beside it | `ssh` |
| Everything else | libssh2, unchanged |

Arguments after the command: `-4`/`-6` (never set: the app has no such option), `-batch` (tortoiseplink), `-p N` (ssh) or `-P N` (plink, putty,
tortoiseplink), `[user@]host`, `git-upload-pack '<path>'` or `git-receive-pack '<path>'`, quoted as there.
Variant: `GIT_SSH_VARIANT`, `ssh.variant`, the program's name, else the `-G` probe. A port with `simple`, and a host or path that begins with a dash,
fail with Git's words. Folder: the worktree. The repository's variables are removed (`ssh-behaviour.md`, section 6), `LC_ALL=C` as BUILD004.

**Differences from Git.** (a) No `-o SendEnv=GIT_PROTOCOL`: libgit2 speaks protocol 0 only (S), so the command line is that of `protocol.version=0`,
and a `GIT_PROTOCOL` of the environment is removed. The server therefore sends the list of **all** its references at every connection, which
matters in a repository with many branches; the libssh2 route has the same limit, because it is libgit2 that speaks protocol 0. (b) `ssh://user:password@host`: Git puts the password on the command line (S); refused by name.

**Windows:** `ssh` is looked up in PATH, then `System32\OpenSSH`, then Git for Windows' folders. A command that needs a shell uses Git for Windows' `sh`
(`find_shell`); without one it is split when it has only blanks and quotes, else refused by name. `CREATE_NO_WINDOW` and a job.

## 3. Cancel, silence, the end

- The child leads its own session (Unix `setsid`: it can't take the terminal the app was started from) or job. A thread reads stdout into a bounded queue,
  one reads stderr. Cancel kills the tree and wakes the waiting thread at once, during the `-G` probe too. A `ControlPersist` master leaves the session itself and
  survives, as with Git; it keeps stderr open, so the end of stderr is waited for only briefly.
- After a push has sent its pack, Cancel follows the rule the writer lane sets for libgit2's transports. A program that exits with an error after a fetch fails it, as in Git.
- Silence: no limit while signing in (a person may be touching a key); afterwards the engine's read timeout (120 s).
- Two operations: each has its own plan, process and answers; nothing is process-wide except the registered scheme.

## 4. Questions

BUILD004 sets no `SSH_ASKPASS` (S): ssh fails without a terminal, unless the person has an askpass program and a display. Now: when the person has set `SSH_ASKPASS`, it stays theirs.
Otherwise `SSH_ASKPASS` is the app's executable with `SSH_ASKPASS_REQUIRE=force` (OpenSSH 8.4+; `DISPLAY` is set for older ones). `main.rs` sees a variable, passes
the question over a private socket or pipe (random name, one-use token) and prints the answer. Answers never stand in a variable, argument, log or error.

It fits today's flow (fail, dialog, run again): an unanswered question becomes a typed error and **the program is killed at once**. That matters: R, with OpenSSH 8.9, a
helper that gives no answer made ssh send three empty passwords to the server.

| ssh asks (R for the first three) | The app |
| --- | --- |
| authenticity of host, fingerprint | the unknown-host dialog; on the next run "yes" only if the fingerprint is the approved one; ssh writes known_hosts |
| `Enter passphrase for key '...'` | the passphrase dialog |
| `user@host's password:` | the credentials dialog, for this session only |
| touch (`SSH_ASKPASS_PROMPT=none`) | the status text "Touch your security key" |
| anything else (code, PIN) | one general dialog with ssh's text; the answer is used once |

The helper says "yes" to a host question only when host, port, key type and fingerprint all match what the person approved; a text that is not exactly as expected goes to the
general dialog and never becomes "yes". The helper mode runs before settings, windows, the single-instance check and logging; without a valid token it ends with an error and prints
nothing. Control characters in ssh's texts are removed before they are shown.

An answer is given once per run; the same question again means it was refused. plink has no helper: a question on its stderr stops it and is refused by name.

**Until the helper is in:** ssh gets `-o BatchMode=yes` unless the person's own `SSH_ASKPASS` can be used, because without a terminal and a helper it sends the server three empty
passwords (R); the error says that questions cannot be passed on yet. plink gets `-batch` for good. A program of the variant `simple` takes no such option.

## 5. Trust in the repository's own settings

Today (S): opening checks the owner and `safe.directory`, and every network operation opens through libgit2 again with the same check. A copied folder that the person owns
passes, in Git too. The app already runs such a repository's hooks (`reference-transaction` in a fetch, `pre-push`). Decided: a local `core.sshCommand` is treated as
those hooks and as Git do, after the ownership check of the same operation, on the repository that is used. One function decides it (`may_start_what_the_settings_name`). No fetch runs by itself when a repository is opened (searched for, none found). A question "this repository names a program" would be stricter than Git: the owner's choice, and that function is its place.
A submodule reads its own configuration; its first clone sees only the global one, as in Git.

## 6. Risks

- **Tests could reach the owner's `~/.ssh`.** After this change two existing tests (`network_native.rs:658`, `native_transport.rs:984`) would start a real `ssh`. First commit, before any
  product code: the test harnesses put an `ssh` first in PATH that fails and records the call. Tests that need ssh use a wrapper with `-F` and every path given.
- `StrictHostKeyChecking no|accept-new` in the person's settings: ssh accepts a new key without a question. libssh2's route always asks.
  Decided: the setting is honoured on this route only; the app never sets or weakens it, and its helper never accepts a changed key.
- Microsoft Store package: whether ssh can start the app's executable from there as its helper, and whether Windows' own OpenSSH follows `SSH_ASKPASS_REQUIRE`,
  can only be found out on a Windows machine: for the owner's check.
- Windows and macOS code can only be checked by CI; plink and real security keys by nobody here.

## 7. Files, tests, refused

New: `network_ssh_program.rs`, `ssh_askpass.rs`, tests `native_ssh_program.rs`. A few lines: `network_policy.rs` (refusals go), `network_conn.rs` (`Link::new`, `map_error`),
`network_ssh.rs` (one flag), `network_error.rs`, `lib.rs`, `sgd_app/src/main.rs`, `sgd_workspace/src/signin/*` (two dialogs), docs, CHANGELOG.

Twin tests (arguments and environment recorded by a stand-in, Git with `protocol.version=0` beside the engine): order of the settings, each variant, quoting, dash, ports, IPv6, shell or not.
With real OpenSSH: fetch, pull, push, clone, submodule, ProxyCommand, ProxyJump, `Match exec`; each question, wrong answers, no empty password; Cancel in each phase with no
process left; silent server; two at once; stderr in the error without secrets.

Still refused by name: a password in the address; no `ssh` found; a shell command on Windows without `sh`; plink's questions; settings that are not text.
