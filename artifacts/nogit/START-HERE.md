# Start here: finish the Git-free Simple Git Desktop on Windows

State of 2026-12-30. The archive (2.3) is made again when the pushed state moves; its name has the commit it belongs to.

Written by the coordinator on the Linux machine, for a coordinator on the owner's Windows machine. It replaces the notes of
2026-12-22, which described the move in the other direction. `PLAN.md`, section 1, still says what "done" means.

**The goal** has not changed: the Rust edition never looks for or starts the Git program, gives the same results as Git, is no
slower than Git, and reads and writes SHA-256 repositories (reftable: read only for now). It becomes `1.0.0-rc.2`.

**Two releases, in this order** (the owner's word of 2026-12-29):

- **RC2**: libgit2 is still inside; no installed Git is needed; the old way through the Git program is removed. New for the person:
  blame, find in files, history of one file, compare branches, delete file and discard changes with Undo, merge from the sync
  button, a question before a push to a branch of another name.
- **RC3** comes after it. Its plan is in the archive (2.3).

## 1. Where everything is

| What | Where |
| --- | --- |
| The state to go on from | `nogit/main` = `3d347605`, green on Windows, macOS and Linux (run 52700821949, see below) |
| The newest pushed state, perhaps not green yet | `nogit/integration` |
| The last state that can still start the Git program | `nogit/last-with-git-program` = `3d347605` |
| These notes | `nogit/handover` (never merge it) |
| What must come to this machine by hand | one archive from the owner, see 2.3 |
| Release `main` and the tags | untouched since RC1 |

`nogit/integration` and `nogit/main` hold large combined commits ("one push = one commit"); the single steps are in the archive.

That run needed three attempts for one macOS job, each time with another result. The first had a search test that a fast computer
finishes before the test cancels it; the test is cured. The second had an `ssh` with `ControlMaster yes` that left the file of its
socket behind (`an_ssh_that_other_sessions_go_through_is_left_to_them`). The app could end such an `ssh` in the moment it was ending by
itself; that is cured too, but whether it was the cause of that red run is not proven. Both cures go into the next push.

## 2. Set up

### 2.1 Tools

Rust from `rust-toolchain.toml`, the Visual Studio C++ tools, Python 3 with the packages of
`tools/ci/transport-tests-requirements.txt` (use `--require-hashes`), Perl for OpenSSL (`OPENSSL_SRC_PERL`), and as oracles Git
**2.56.1** (`SIMPLE_GIT_DESKTOP_TEST_GIT`, the full path of its `git.exe`) and git-lfs **3.8.1**. Another Git version changes the
answers of some tests: print the version first.

### 2.2 Running tests

- `docs/RUST.md` and `docs/RUST-TESTS.md` have the commands. The profile is `dev-opt`.
- Without `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1` the network tests pass without testing anything.
- `tools/ci/test-parts.py` divides the programs among the jobs of `rust.yml`: a new test program needs a line there.
- `GIT_CONFIG_GLOBAL` and `SIMPLE_GIT_DESKTOP_SETTINGS_PATH` point to files in a temporary folder, `GIT_CONFIG_NOSYSTEM=1`.
- The slow part here was never the writing but the tests. Compile errors first (`cargo check --tests`), then the programs around
  a change, then the whole library, and everything only for a combined push.

### 2.3 What the owner brings

One archive, copied from machine to machine and never through GitHub or another service. Its own `READ-FIRST.md` says what
is in it. Without it the release must not be made.

## 3. Rules that never bend

As in the notes of 2026-12-22, section 3, with what the owner has decided since:

- The owner's OK is needed for the release (tag, GitHub release, Store). Steps before it go on without asking.
- `nogit/*` may be pushed after the check of each push (names, addresses, tokens, lines that must wait), as one combined commit after a
  complete green run. `rust.yml` may be started by hand on `nogit/*`.
- libgit2 stays for RC2. The engine (`sgd_core`) stays a library of its own: no UI in it, no Git logic in the UI.
- Nothing is posted on another project's tracker without asking the owner.
- Git is GPL-2.0-only: nobody opens or follows its C source. Behaviour comes from its documentation and from running it.
- Same results as Git, no slower than Git; what cannot be done yet is refused by name and changes nothing.

## 4. What is left, in this order

What of this is done by the day of the move is struck out then.

1. Remove the route that starts `git`, and "Speed up Git". This is done, on the branch `nogit/route-removed` in the archive's
   `steps.bundle`, by the seven steps of `remove-old/plan.md`; `remove-old/tests-gone.md` says for each test that went what covers it
   now. It is not joined yet: look at `nogit/integration` first, it may have it by now. `remove-old/trial.patch` is
   out of date.
2. Remove the .NET edition: `remove-old/net-plan.md`, tried out once on Linux: the app compiled and its tests passed. The scripts that
   make the packages were changed there and only parsed, never run: go through `remove-old/try-packages.md` on Windows and a Mac
   before it is joined. The speed harness (`tools/SimpleGit.Bench`) needs nothing from the .NET edition and stays until the
   measurements of section 5 are made.
3. The last review: `docs/REFUSALS.md`, the marks "before RC2", every place that writes.
4. `rust-packages.yml` once, its packages started on each system.
5. By hand on real machines: the password stores of Windows, macOS and Linux (18 checks for the sign-in help), the comparison of two
   branches with keyboard and screen reader, new screenshots for the Store.
6. The measurements against Git and BUILD004 on this machine; then the "Speed" lines in README and the listing.
7. The texts of the release and the Store, the download links, and the owner's OK.

## 5. Measuring

BUILD004 and Git on the same machine, runs in turns, the machine quiet. Figures of the Linux machine are not for the release
texts. Look first at the cases that were slower than Git at the last measurement on Linux:

- the first push of a large repository over http (about a third slower; planned for after RC2),
- a clone of a thousand branches from a folder of the same computer (after RC2),
- writing thousands of files in one switch, on a real disk (never measured there: the figure decides about more threads),
- aborting a merge (three to six times Git's time in every size; under 0.12 s for up to 100 conflicts in folders of up to 10,000
  files, 0.4 s and more in a project of 100,000; the cure is planned for after RC2),
- bringing 1,000 stashed new files back into one folder of 100,000 (five times Git's time in `3d347605`, about two times with a cure
  that goes into the next push),
- a search in an old commit with 100,000 files, and blame of a file with very many changes (up to a fifth slower; accepted for RC2).

No longer slower: taking one side of a conflict among 100,000 files (118 ms, Git 145 ms), status, stage, unstage, commit, and a switch
of 100 to 100,000 files. Measure unstage by itself: the operation `unstage-all` of `examples/one_write.rs` reads the whole status first,
which the app has already.

These are the ones that the notes name; there was no single measurement of everything after the last changes. The figures so far are
in the archive (`release-texts/facts.md`, `network-costs/`).

## 6. Traps of Windows met on the way

- The clock of files moves 64 times a second: two writes within one tick have the same time.
- `core.autocrlf=true` comes with Git for Windows; a `text` attribute without `core.eol=lf` gives CRLF.
- A folder that is some program's current folder can't be moved. An append-only handle can't be locked.
- `canonicalize` gives `\\?\C:\...`; the temporary folder of GitHub's machine has a short name (`RUNNER~1`).
- A listing of a folder shows the old size and time of a file until it is closed: ask the file itself.
- `..` in the goal of a link goes up from the goal of a symbolic link, but from a junction's own name; `name\..` in a goal is taken out
  as text. `crates/sgd_core/src/inside.rs` has the rule and is the one place that answers it.
- `remove_file` does not delete a link that was made for a folder. `mklink` takes `/x` in a path for an option.
- A file that somebody deletes while another program has it open can answer "access denied" for a moment, not "not found".
- WinHTTP does not send a request again when the server closes a kept connection as it arrives, other than libcurl.
- While a program replaces the list of the reference tables, that list is missing for up to 0.2 seconds, and Git itself can answer
  with no branches at that moment. The engine waits for it.
- A half or senseless answer of a server on a kept connection: the question goes once more there; a push never does.
- Process numbers are given away again at once.
- libgit2's C code: `small`, `near`, `far`, `hyper` and `interface` are macros there.

## 7. After RC2

`after-rc2.txt` in the archive is the list of small points; the plan of RC3 is there too.
