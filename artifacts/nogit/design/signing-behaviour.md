# What Git 2.56.1 does with a signing program

For whoever writes the code that starts the program. Everything here was seen in runs of `git commit -S` or `commit.gpgSign` with stand-in programs, on Linux. The application differs from Git on purpose where a line says "decided". Nothing was run on Windows or macOS. The twins are in `crates/sgd_core/tests/native_signing_behaviour.rs`; the name of the test is in brackets.

## 1. gpg and gpgsm (`gpg.format` openpgp, x509) [what_gpg_and_gpgsm_are_given]
- Arguments, three: `--status-fd=2`, `-bsau`, and the key.
- The key is `user.signingKey` as one argument, blanks included. Without it: the committer as `Name <address>`.
- Input: the commit object's text as it would be without a signature. No temporary file.
- Folder: the top of the checkout.

What counts as signed [what_is_a_signature_of_gpg]:

| The program | Git |
|---|---|
| exit 0, and a line of its error output begins with `[GNUPG:] SIG_CREATED ` (with the blank; nothing need follow; other lines may come before) | signed |
| that line without the blank, in the middle of a line, or on the standard output | not signed |
| that line, but exit 1, or killed | not signed |
| signed by this rule, but its output is empty or other text | a commit all the same: without `gpgsig`, or with that text in it. The application makes no commit here (decided) |

- CR directly before LF is removed from the signature; another CR stays.
- When the signature does not end with a LF, Git makes a damaged commit, exit 0: the empty line after the headers is missing, and the first line of the message becomes a header. With the message `subject`, an empty line and `body`, `git log` shows `body` as the subject, and `git verify-commit` fails. The application adds the LF, so the message is whole and the commit can be verified (decided) [also a_signature_without_its_last_line_end_costs_no_line_of_the_message, in `native_signing.rs`, with real keys].
- Not signed: exit 128, `error: gpg failed to sign the data:`, then the program's error output or `(no gpg output)`, then `fatal: failed to write commit object`.

## 2. ssh-keygen (`gpg.format` ssh) [what_ssh_keygen_is_given]
- Arguments: `-Y sign -n git -f <key file>`, then `-U` only when the key was given as text, then the file to sign.
- The file to sign is a temporary file in `$TMPDIR`, mode 0600, with the commit object's text without a signature.
- Folder: the top of the checkout.

| `user.signingKey` | `-f` | `-U` |
|---|---|---|
| a path, there or not, relative or not | as written | no |
| `~/some key` | the path in the home folder | no |
| begins with `ssh-` | a temporary file, mode 0600, with that text and no line end | yes |
| begins with `key::` | the same with the text after `key::`, whatever it is, also nothing | yes |
| `ecdsa-...`, `SSH-...`, or a blank before `key::` | as written | no |

What counts as signed [what_is_a_signature_of_ssh_keygen]:
- Exit 0, and the signature is in the file to sign's name with `.sig` after it. What the program prints does not matter.
- CR before LF, and a missing LF at the end, as for gpg.
- An empty file or other text: a commit all the same. The application makes none (decided).
- Exit 0 without that file: `failed to write commit object`, exit 128.
- Another exit code: `error: ` and the program's error output, also when the file is there. Killed: `died of signal 9` as well.
- Exit 1 with `usage:` in the error output: first `error: ssh-keygen -Y sign is needed for ssh signing (available in openssh version 8.2p1+)`.
- Git removes its temporary files. When the program failed after it wrote the `.sig` file, Git leaves that one; the application removes it too.

## 3. `gpg.ssh.defaultKeyCommand` [what_the_command_that_names_a_key_may_answer]
- Run only when `user.signingKey` is not set. When that is set but empty, the command is not run and signing fails.
- Neither is set: `either user.signingkey or gpg.ssh.defaultKeyCommand needs to be configured`, exit 128.
- Its first line is the key when it begins with `key::` or `ssh-`, and then counts as text (section 2). A CR at the end of the line stays in it. Later lines and the error output do not matter.
- No key: exit code other than 0 (also with a key printed), no output, or a first line that is empty or something else. The signing program is not started; `user.signingKey needs to be set for ssh signing`, exit 128. Git repeats in its warning what the command printed; the application does not (decided).
- No shell takes part. How the line becomes words: one table for this and for the ssh settings, in `ssh-behaviour.md` of the SSH lane; the twin with Git's own splitting is [a_command_line_is_split_as_git_splits_it].

## 4. Which program [which_program_is_started]
- The setting is one name, never split: words after a program are part of its name. No shell reads it: `;`, `$` and blanks are ordinary.
- `~/` at the beginning is the home folder.
- A name without a slash is looked for in `PATH`. A script without a first line `#!` is run by `sh`, and so is any file whose format the system does not know: a
  broken program ends with an error of `sh`. A script whose interpreter is not there is not started. [which_program_is_started]
- How ours does it: on Unix it is the system's `execvp` that hands a file of an unknown format to `sh`, in the same process, with
  the arguments as arguments, so a Cancel ends it like any other program. Run on Linux; not run on macOS, whose `execvp` is
  documented to do the same. On Windows a file that begins with `#!` is started through the `sh` of Git for Windows as
  `sh -c 'exec "$0" "$@"' <file> <arguments>`, the file's path with slashes: so its first line decides who runs it (Python, Perl),
  and `dirname "$0"` finds its folder. Everything else is started as it is. [a_script_is_run_by_the_interpreter_it_names, a unit
  test; not run on Windows yet]
- Not there, not executable, a folder, or an empty setting: nothing is started, `failed to write commit object`, exit 128.

## 5. Environment [the_environment_of_the_program]
- What Git was started with is passed on unchanged (`GPG_TTY`, `SSH_ASKPASS`, `LC_ALL` were tried).
- Added always: `GIT_PREFIX`, empty at the top of the checkout.
- Added for every commit of the commit command: the author's `GIT_AUTHOR_NAME`, `GIT_AUTHOR_EMAIL` and `GIT_AUTHOR_DATE` (`@<seconds> <zone>`), as in the commit's author line, also when they come from the settings. That includes an amend and the commit that ends a stopped merge or cherry-pick (there the author of the picked commit). [the_author_in_the_environment_of_the_program, the_author_of_the_commit_that_ends_a_stopped_merge, the_author_of_the_commit_that_ends_a_stopped_cherry_pick]. An amend has no twin: the app cannot amend.
- `gpg.ssh.defaultKeyCommand` is told the author for the same commits as the signing program [what_the_command_that_names_a_key_may_answer];
  for a clean merge it isn't (a run of Git 2.56.1).
- Not added for a merge or a cherry-pick that commits without a stop [a_merge_without_a_stop_gives_the_program_no_author, a_cherry_pick_without_a_stop_gives_the_program_no_author].
- Seen in runs of Git 2.56.1 with a stand-in program: a rebase that squashes gives the author for the commit it makes of several, and not
  for those it only puts on another one. The app's squash has no command of Git to compare with, and does the same
  [the_author_is_told_where_git_tells_it].
- Added for a merge: `GIT_REFLOG_ACTION=merge <branch>`. Seen in a run; no twin, and not compared with the engine.
- Seen in Git and without a twin, since they are Git's own: `GIT_EXEC_PATH`, and that folder first in `PATH`.
- Not set: `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`.

## 6. The folder for ssh-keygen (ours) [the_folder_for_the_program_is_private_and_does_not_stay]
- What ssh-keygen reads and writes is in one new folder that only this person can read (0700, its files 0600), under a random name;
  a name that exists is an error. It is gone after a signature, an error, a Cancel and a program that did not start.
- An application that is killed meanwhile leaves it. Then the text of one commit, maybe its signature, and maybe a public key lie
  there. A private key is never written.

## 7. Not found out
Windows (how a name is found, scripts, CRLF of a real gpg), macOS, a real `gpgsm`, and what the standard input of ssh-keygen and of the key command is when Git's own is a terminal.
