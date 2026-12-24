# Removing the code that runs Git (inventory, nothing removed yet)

Base `10a8a3ac` (nogit/next23). Read, not run. Scope: `crates/` and the Rust edition's documents. The C# edition
(`src/`, `tests/SimpleGit.*`, `packaging/{windows,linux,macos}`) is not touched.

## 1. Where Git can be started

The shipped app cannot start it: the runner is behind `sgd_core`'s feature `command-git`, which `sgd_app` turns on only
for its dev build, and CI fails a shipped build that has it (`tools/nogit/check-command-git-off.sh`,
`check-binary-has-no-git-runner.sh`, the tripwire job).

| Piece | Where | Replaced by | Fate |
|---|---|---|---|
| Runner: `GitProcess` spawn, `run_bytes`, `stream`, `copy_output`, `run_tracked`, local client and wrapper environment, `existing_executables` | `process.rs` (about half of its 1,067 lines) | nothing needed | delete |
| `Git::find`, `with_executable`, `with_environment`, `executable`, `version`, `local_client_path`, `run_git`, `run*` | `lib.rs` | `Git::native` | delete |
| Command arms of reads | `reads`, `history`, `comparison` (export, side text), `inventory`, `sync_commits`, `unpushed`, `submodule_details`, `submodules` (status stream), `stash` (lists and checks), `line_staging`, `settings` (author, remote, search arguments) | the built-in reads (each already declines by name where it cannot answer) | delete arm and its parser |
| Command arms of writes | `revisions` (undo, squash, rewrite), `cherry_pick`, `stash`, `submodule_update` and add, `network`, `transport`, `mutation`, `tracked`, `repository::run_write` | `native_write/*`, `network_native` | delete |
| Route switch `ReadRoute::Command` (55 uses) | `native.rs` and users | — | delete the variant; `Auto` and `Native` merge |
| Configuration locations from `git var -l` and its cache file | `locations.rs` (resolver), `lib.rs::locations` | `config_context` (already used) | keep the data type, delete the resolver |
| GitHub accounts through `git credential-manager` | `credentials.rs` | list and forget read the system's store | delete the command arms |
| Speed up Git | `speed_up.rs` (685 lines), `speed_up_feature.rs`, its dialog rows and scenes | "Refresh from file changes" | delete (keep the notice about settings an earlier edition left on) |
| `is_native()` branches in the UI | `speed_up_feature`, `settings_feature`, `settings_host`, `changes_actions`, `header_actions_registry` | always true | delete the branches |
| Git path setting | `app_settings.rs` `git_path` | no UI and no reader since the engine | **keep** the round trip while C# shares `settings.json` |
| Command Git in tools and checks | examples `dump`, `patch_timing`, `diff_demo`; `selfcheck/shots` (`build_shell_with_git`); `views/minigit_parity.rs` | built-in engine, or `std::process` in the parity test | change |

Not Git, stays: the person's `ssh` and signing program; `sh` of Git for Windows for hooks and `core.sshCommand`; reading
the configuration files of an installed Git; the credential store format of Git Credential Manager; hooks (which may
themselves call `git`).

## 2. No built-in replacement

- **Sign in to GitHub in the browser** (`sign_in_to_github`): the dialog takes a user name and a token.
- **Credential helpers** other than the Credential Manager's store are not run.
- **Speed up Git** (Git's file monitor and untracked cache) is not offered; the watcher takes its place.
- Everything else behind `no_command_route` has a built-in route and refuses only particular cases: `docs/REFUSALS.md`.
  Those refusals do not depend on the command code, so removal adds none.

## 3. Tests: the large part

The twins use Git in two ways.

1. `common::command()`, a plain process: stays. It needs no `sgd_core` feature.
2. A **command-route `Git`** (`common::git()`, `git_private()`, `command_git()`), which runs `sgd_core`'s own command
   arms and parsers as the oracle: 46 files of `sgd_core/tests` (167 calls), 8 files of `sgd_workspace/tests`,
   `test_host.rs`, and test modules in `state.rs`, `reads.rs`, `history.rs` and a few more. **These stop compiling when
   the arms go.** Each needs an oracle that runs `git` and parses the output in `tests/common/`.

**Decision for the owner.** (a) Remove everything, and move the parsers the twins still need into test code: the
cleanest result, and most of the work (about 55 files). (b) Keep the arms behind `command-git`, never shipped and
already guarded, and remove only UI branches, Speed up Git and documents: a day or less, but the old code stays. I
recommend (a), as a lane of its own when the other lanes have merged, since it touches most test files.

## 4. Order (each commit compiles and its tests pass)

1. `tests/common/oracle.rs`: run `git`, parse what the twins compare (status, history, inventory, commit files, patch,
   stash list, sync tips, submodules). Copy parsers from `parse.rs`; do not share them with the engine.
2. Move the twins to it, one area per commit (reads; writes; network; submodules; workspace). The old arms still exist,
   so a commit can be checked against them.
3. Examples, self-check scenes, parity test, `test_host`, src test modules.
4. UI: `is_native` branches, Speed up Git, browser sign-in remains.
5. `sgd_core`: delete the command arms module by module, callers first.
6. Delete the runner, the constructors, `ReadRoute::Command`, the locations resolver, then the feature in the three
   `Cargo.toml` files.
7. CI: remove the job `command-git-off` and the two check scripts (nothing left to check). **Keep the tripwire job**: it
   also catches a `git` started by name from any new code.
8. Documents (below) and `docs/RUST-TESTS.md`.

## 5. Packaging and licences

Rust packages declare no Git dependency and their READMEs (`packaging/rust/`) already say none is needed. The smoke
scripts keep using `git` to build fixtures. No component leaves the licence bundle: nothing of Git is shipped as a
program.

## Appendix: documents that describe the Rust edition as using an installed Git

| File:line | Now | Proposed |
|---|---|---|
| `AGENTS.md:12-14` | "It drives the user's installed Git (2.36 or later) and reads some data in-process with libgit2 where that is provably identical to Git." | "The Rust edition reads and writes repositories itself (libgit2 and its own code) and starts no Git program; Git is needed only to build and test it. The C# edition drives the installed Git (2.36 or later)." |
| `README.md:90` | "Workers read Git data, ..." | "Workers read repository data, ..." |
| `README.md:92` | "Returning to an unchanged checkout can skip Git processes." | "Returning to an unchanged checkout can skip the read." |
| `README.md:196` | "Choose Git defaults, Git Credential Manager, an OpenSSH key or agent, or Plink with Pageant for a remote." | "For a remote choose Automatic, HTTPS with an account name, an SSH private key file or an SSH agent (OpenSSH or Pageant)." |
| `README.md:197` | "The GitHub accounts dialog manages accounts through Git Credential Manager. Git's helpers handle credentials." | "Sign-ins are kept in the system's credential store, in the form Git Credential Manager uses, so both read each other's entries." |
| `docs/PRIVACY.md:6-7` (intro) | "It reaches the network through the Git commands you start" | "It reaches the network when you clone, fetch, pull or push" |
| `docs/PRIVACY.md:15` | "the Git and editor programs you chose" | "the editor you chose (and, if an earlier edition saved one, the path of a Git program, which is not used)" |
| `docs/PRIVACY.md:17` | row "Git locations ... git-locations-v1.json" | remove for the Rust edition (C#: keep) |
| `docs/PRIVACY.md:25-26` | "Sign-in stays with Git and its helpers (...)" | "The app keeps no password itself. A sign-in you choose to save goes to the system's credential store; SSH keys stay with your SSH agent or key file." |
| `docs/PRIVACY.md:33-34` | "the app runs your installed Git, which contacts the remotes ... credential helpers" | "the app contacts the remotes you configured itself, with your Git configuration and your saved sign-ins. Where your SSH settings need it, it runs your `ssh`." |
| `docs/PRIVACY.md:49` | "the .NET runtime, the Git version and its path" | "the built-in engine's version" |
| `SECURITY.md:15` | "runs your installed Git and the credential helpers you choose ... the helper path" | "reads and writes repositories and talks to servers itself. It runs your repository's hooks, and your `ssh` or signing program where your settings name them. It stores the sign-in method and key file path; passwords and tokens go only to the system's credential store." |
| `docs/DESIGN.md:185,186,188` | Speed up Git under "a command Git" | delete with step 4; keep 189-190 |
| `docs/ARCHITECTURE.md:106`, "The boundary" | `GitProcess::start` records the attempt | rewrite with step 6: there is no command line route |
| `docs/RUST.md:28` | "anything that runs Git lives in `sgd_core`" | "all repository access lives in `sgd_core`" (step 5) |

Store texts (`docs/store/listing.md` 14, 31, 61, 63, 67, 123-124, 140; `docs/PACKAGING.md` 180-181) describe the C#
0.34.3 package that the Store ships. Change them only with the first Rust submission: "Requires Git for Windows" goes
("No Git installation needed; repository hooks need Git for Windows"); line 61 "Per-repository sign-in: your saved
sign-ins, an SSH key file or agent"; line 63 "Its own Git engine; no account, no telemetry"; the certification note says
the app reads and writes repositories and contacts servers itself, and starts only hooks, `ssh` and signing programs.
`docs/INSTALL.md` and `packaging/rust/README.*` are already right. `README.md:293` (Git needed to build) stays.
