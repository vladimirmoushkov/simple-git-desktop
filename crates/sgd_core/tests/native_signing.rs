//! Commits signed by the person's own program (`native_write/signing.rs`), against Git 2.56.1.
//!
//! An ed25519 signature is the same every time, so a commit signed through ssh-keygen has the same id as Git's; with gpg the
//! signature holds the time, so what was signed is compared and `git verify-commit` asked. Every key, key ring and agent
//! is made here, in the test's own folder, and ended with it; nothing of the person who runs the tests is used. The
//! programs are Unix scripts, so this file is empty on Windows.
#![cfg(unix)]

mod common;
#[path = "common/git_does.rs"]
mod git_does;
#[path = "native_local_writes/support.rs"]
mod support;

use git_does::{Plain, Writes as _};
use sgd_core::native_write::{CommitRequest, commit, merge_cancelled_before_commit, partial_write};
use sgd_core::{
    Cancel, CherryPickOptions, CherryPickResult, CherryPickStop, Git, GitError, NeedsPassphrase, SigningQuestion,
    SshPurpose, SshQuestion, is_cancelled,
};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use support::*;

/// A stand-in for the signing program: it writes down how it was started, does what `SIGN_MODE` says, and signs with
/// ssh-keygen.
const STAND_IN: &str = r#"#!/bin/sh
{
  echo "folder $PWD"
  for word in "$@"; do
    case "$word" in
      */.git_signing_buffer_tmp*|*/.sgd_signing_*/commit) echo "argument BUFFER"; echo "data:"; cat "$word"; echo "end" ;;
      */.git_signing_key_tmp*|*/.sgd_signing_*/key.pub) echo "argument KEY"; echo "key:"; cat "$word"; echo ;;
      *) echo "argument $word" ;;
    esac
  done
  echo "GIT_DIR ${GIT_DIR-none} PREFIX ${GIT_PREFIX-none} LANG ${LANG-none} GPG_TTY ${GPG_TTY-none}"
  echo "AUTHOR ${GIT_AUTHOR_NAME-none}, ${GIT_AUTHOR_EMAIL-none}, ${GIT_AUTHOR_DATE-none}"
} >> "$SIGN_LOG"
find "${SIGN_REPO:-.git}" -name '*.lock' >> "$SIGN_LOG"
[ "$SIGN_MODE" = second ] && { [ -e "$SIGN_LOG.first" ] && SIGN_MODE=wait || : > "$SIGN_LOG.first"; }
case "$SIGN_MODE" in
  fail) echo "no key today" >&2; exit 3 ;;
  silent) exit 1 ;;
  killed) kill -9 $$ ;;
  wait) sleep 300 & echo "$$ $!" > "$SIGN_LOG.pids"; mv "$SIGN_LOG.pids" "$SIGN_LOG.waiting"; wait ;;
  gate)
    : > "$SIGN_LOG.waiting"
    n=0
    while [ ! -e "$SIGN_LOG.go" ]; do n=$((n+1)); [ $n -le 1200 ] || exit 4; sleep 0.05; done ;;
esac
exec ssh-keygen "$@"
"#;

struct Signing {
    sandbox: Sandbox,
    pair: Pair,
    extra: Vec<(String, String)>,
    /// What the application does with a question of the signing program; it is given the engine that asks.
    person: Option<Person>,
}

type Person = Arc<dyn Fn(&Git, anyhow::Error, &Cancel) -> bool + Send + Sync>;

fn tool(name: &str, arguments: &[&str]) -> Output {
    let output =
        Command::new(name).args(arguments).stdin(Stdio::null()).output().unwrap_or_else(|e| panic!("{name}: {e}"));
    assert!(output.status.success(), "{name}: {}", String::from_utf8_lossy(&output.stderr));
    output
}

impl Signing {
    /// Both repositories sign with the same key, which has no passphrase, through ssh-keygen itself.
    fn new(name: &str) -> Signing {
        Signing::on(name, Pair::new)
    }

    fn on(name: &str, pair: impl Fn(&Sandbox) -> Pair) -> Signing {
        let sandbox = Sandbox::new(name);
        let pair = pair(&sandbox);
        std::fs::create_dir(sandbox.path("tmp")).unwrap();
        std::fs::create_dir(sandbox.path("my keys")).unwrap();
        let signing = Signing { extra: Vec::new(), pair, sandbox, person: None };
        let key = signing.key();
        tool("ssh-keygen", &["-q", "-t", "ed25519", "-N", "", "-C", "test", "-f", &key]);
        signing.config("commit.gpgSign", "true");
        signing.config("gpg.format", "ssh");
        signing.config("user.signingKey", &key);
        let public = std::fs::read_to_string(format!("{key}.pub")).unwrap();
        std::fs::write(signing.sandbox.path("allowed"), format!("* {public}")).unwrap();
        signing.config("gpg.ssh.allowedSignersFile", &signing.sandbox.path("allowed").display().to_string());
        signing
    }

    fn key(&self) -> String {
        self.sandbox.path("my keys").join("id").display().to_string()
    }

    fn public_key(&self) -> String {
        std::fs::read_to_string(format!("{}.pub", self.key())).unwrap().trim().to_string()
    }

    fn config(&self, name: &str, value: &str) {
        self.pair.both(|d| git_ok(d, &["config", name, value]));
    }

    fn unset(&self, name: &str) {
        self.pair.both(|d| git_ok(d, &["config", "--unset-all", name]));
    }

    fn with(mut self, name: &str, value: &str) -> Signing {
        self.set(name, value);
        self
    }

    fn set(&mut self, name: &str, value: &str) {
        self.extra.retain(|(known, _)| known != name);
        self.extra.push((name.to_string(), value.to_string()));
    }

    /// The stand-in instead of ssh-keygen, writing to a log for each side.
    fn stand_in(self, mode: &str) -> Signing {
        let program = self.sandbox.path("the signer");
        common::write_hook(&program, STAND_IN).unwrap();
        self.config("gpg.ssh.program", &program.display().to_string());
        self.with("SIGN_MODE", mode)
    }

    fn log(&self, side: &str) -> PathBuf {
        self.sandbox.path(&format!("{side}.log"))
    }

    fn environment(&self, side: &str, time: i64) -> Vec<(String, String)> {
        let mut all = dated(time);
        all.push(("TMPDIR".into(), self.sandbox.path("tmp").display().to_string()));
        all.push(("SIGN_LOG".into(), self.log(side).display().to_string()));
        all.extend(self.extra.iter().cloned());
        all
    }

    fn engine(&self, time: i64) -> Git {
        let variables = self.environment("native", time);
        let git = native_with(&variables.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect::<Vec<_>>());
        if let Some(person) = self.person.clone() {
            git.set_ssh_question_helper(&std::env::current_exe().unwrap());
            // (what the engine keeps does not hold the engine)
            let slot: Arc<Mutex<Option<Git>>> = Arc::default();
            let asked = slot.clone();
            let ask: SigningQuestion = Arc::new(move |question, cancel| {
                let git = asked.lock().unwrap().clone().expect("the engine");
                person(&git, question, cancel)
            });
            git.set_signing_question(ask);
            *slot.lock().unwrap() = Some(git.clone());
        }
        git
    }

    fn git(&self, time: i64, arguments: &[&str]) -> Out {
        git_try_env(&self.pair.git, &self.environment("git", time), arguments)
    }

    fn ours(&self, time: i64, message: &str, cancel: &Cancel) -> anyhow::Result<String> {
        let request = CommitRequest { message: message.into(), default_identity: None };
        commit(&self.engine(time), &self.pair.location(), &request, cancel).map(|made| made.id)
    }

    fn stage(&self, name: &str) {
        self.pair.both(|d| {
            write(d, name, &format!("{name}\n"));
            git_ok(d, &["add", name]);
        });
    }

    /// Both commit what is staged: the same object, signed, and good for Git.
    fn commit_both(&self, time: i64, message: &str) -> String {
        let theirs = self.git(time, &["commit", "-q", "-m", message]);
        assert!(theirs.ok(), "git: {}", theirs.text());
        let id = self.ours(time, message, &Cancel::new()).expect("our commit");
        let object = git_ok(&self.pair.native, &["cat-file", "commit", "HEAD"]);
        assert_eq!(object, git_ok(&self.pair.git, &["cat-file", "commit", "HEAD"]), "{message}");
        assert_eq!(snapshot(&self.pair.native), snapshot(&self.pair.git), "{message}");
        let header = if id.len() == 64 { "\ngpgsig-sha256 -----BEGIN" } else { "\ngpgsig -----BEGIN" };
        assert!(object.contains(header), "{object}");
        let verified = git_try_env(&self.pair.native, &self.environment("verify", time), &["verify-commit", &id]);
        assert!(verified.ok(), "{}", verified.text());
        self.nothing_left();
        id
    }

    /// Both fail with the same words, and nothing but `COMMIT_EDITMSG` is different from before.
    fn fail_both(&self, time: i64) -> String {
        let before = snapshot(&self.pair.native);
        let theirs = self.git(time, &["commit", "-q", "-m", "not signed"]);
        let error = self.ours(time, "not signed", &Cancel::new()).expect_err("no signature");
        let known = error.downcast_ref::<GitError>().unwrap_or_else(|| panic!("not Git's: {error:#}"));
        assert_eq!((theirs.code, 128), (128, known.exit_code), "{} / {error}", theirs.text());
        assert_eq!(snapshot(&self.pair.native), before);
        assert_eq!(self.objects(), Vec::<String>::new(), "a commit nobody signed");
        self.nothing_left();
        let lines = |text: &str| -> String {
            text.lines().map(str::trim_end).filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n")
        };
        assert_eq!(lines(&known.message).replace("; nothing was changed", ""), lines(&theirs.stderr));
        known.message.clone()
    }

    /// The commits that no reference leads to.
    fn objects(&self) -> Vec<String> {
        let found = git_ok(&self.pair.native, &["fsck", "--unreachable", "--no-reflogs", "--no-progress"]);
        found.lines().filter(|line| line.contains("commit")).map(str::to_string).collect()
    }

    fn nothing_left(&self) {
        let left: Vec<_> = std::fs::read_dir(self.sandbox.path("tmp")).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(left, Vec::<PathBuf>::new(), "temporary files");
        let git_dir = git_dir(&self.pair.native);
        for name in ["index.lock", "HEAD.lock", "refs/heads/main.lock"] {
            assert!(!git_dir.join(name).exists(), "{name}");
        }
    }

    /// What the stand-in wrote down on both sides, with the folders called the same.
    fn logs(&self) -> (String, String) {
        let read = |side: &str, folder: &Path| {
            let folder = std::fs::canonicalize(folder).unwrap();
            let text = std::fs::read_to_string(self.log(side)).unwrap_or_default();
            text.replace(&folder.display().to_string(), "CHECKOUT")
        };
        (read("native", &self.pair.native), read("git", &self.pair.git))
    }

    /// The stand-in waits for this sign. The guard gives it at the latest at the end of the scope that it is made in.
    fn go(&self) {
        std::fs::write(self.sandbox.path("native.log.go"), "").unwrap();
    }

    fn goes_at_the_end(&self) -> common::AtTheEnd<impl FnMut()> {
        let file = self.sandbox.path("native.log.go");
        common::AtTheEnd(move || drop(std::fs::write(&file, "")))
    }

    fn waiting(&self) -> String {
        let file = self.sandbox.path("native.log.waiting");
        wait_for("the program to wait", || file.exists());
        std::fs::read_to_string(file).unwrap()
    }
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(60), "waited for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn runs(pid: &str) -> bool {
    // (a process that has ended and is not waited for yet is a zombie)
    let output = Command::new("ps").args(["-o", "stat=", "-p", pid]).output().expect("ps");
    let state = String::from_utf8_lossy(&output.stdout).trim().to_string();
    !state.is_empty() && !state.starts_with('Z')
}

struct Agent {
    child: Child,
    socket: String,
}

impl Agent {
    fn new(folder: &Path) -> Agent {
        let socket = folder.join("a").display().to_string();
        let child = Command::new("ssh-agent")
            .args(["-D", "-a", &socket])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .expect("ssh-agent");
        wait_for("the agent", || Path::new(&socket).exists());
        Agent { child, socket }
    }

    fn add(&self, key: &str) {
        let added = Command::new("ssh-add")
            .arg(key)
            .env("SSH_AUTH_SOCK", &self.socket)
            .stdin(Stdio::null())
            .output()
            .expect("ssh-add");
        assert!(added.status.success(), "{}", String::from_utf8_lossy(&added.stderr));
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn a_signed_commit_is_the_one_git_makes() {
    let signing = Signing::new("sign_same");
    signing.stage("one.txt");
    signing.commit_both(T0 + 1000, "one");
    // what the hooks make of the message is signed, not what was typed
    signing.pair.both(|d| {
        let hook = git_dir(d).join("hooks").join("commit-msg");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        common::write_hook(&hook, "#!/bin/sh\nprintf '\\nChecked-by: a hook\\n' >> \"$1\"\n").unwrap();
    });
    signing.stage("two.txt");
    signing.commit_both(T0 + 1010, "two  \n\n\nwith a body, größer\n\n");
    assert!(git_ok(&signing.pair.native, &["log", "-1", "--format=%B"]).contains("Checked-by: a hook"));
    // on a detached HEAD
    signing.pair.both(|d| git_ok(d, &["checkout", "-q", "--detach"]));
    signing.stage("three.txt");
    signing.commit_both(T0 + 1020, "three");
    // and off again
    signing.config("commit.gpgSign", "false");
    signing.stage("four.txt");
    let id = signing.ours(T0 + 1030, "four", &Cancel::new()).unwrap();
    assert!(!git_ok(&signing.pair.native, &["cat-file", "commit", &id]).contains("gpgsig"));
}

#[test]
fn the_first_commit_and_a_resolved_merge_are_signed() {
    let first = Signing::on("sign_root", Pair::empty);
    first.stage("root.txt");
    first.commit_both(T0 + 1100, "the first");

    let merge = Signing::new("sign_merge_commit");
    merge.pair.both(|d| {
        git_ok(d, &["config", "commit.gpgSign", "false"]);
        write(d, "c.txt", "the other side\n");
        git_ok(d, &["add", "c.txt"]);
        git_dated_ok(d, T0 + 1110, &["commit", "-q", "-m", "ours"]);
        assert_eq!(git_try(d, &["merge", "other"]).code, 1);
        write(d, "c.txt", "resolved\n");
        git_ok(d, &["add", "c.txt"]);
        git_ok(d, &["config", "commit.gpgSign", "true"]);
    });
    merge.commit_both(T0 + 1120, "resolved");
    assert_eq!(git_ok(&merge.pair.native, &["log", "-1", "--format=%P"]).split_whitespace().count(), 2);
}

#[test]
fn a_linked_worktree_signs_like_git() {
    let signing = Signing::new("sign_linked").stand_in("");
    let linked = |d: &Path| d.with_extension("linked");
    signing.pair.both(|d| {
        git_ok(d, &["worktree", "add", "-q", "-b", "linked", &linked(d).display().to_string()]);
        write(&linked(d), "l.txt", "l\n");
        git_ok(&linked(d), &["add", "l.txt"]);
    });
    let theirs = linked(&signing.pair.git);
    let ours = linked(&signing.pair.native);
    let made = git_try_env(&theirs, &signing.environment("git", T0 + 1200), &["commit", "-q", "-m", "linked"]);
    assert!(made.ok(), "{}", made.text());
    let request = CommitRequest { message: "linked".into(), default_identity: None };
    commit(&signing.engine(T0 + 1200), &location(&ours), &request, &Cancel::new()).unwrap();
    assert_eq!(git_ok(&ours, &["rev-parse", "HEAD"]), git_ok(&theirs, &["rev-parse", "HEAD"]));
    signing.nothing_left();
}

/// Every way to name the key and the program: the same start of the program, and the same commit.
#[test]
fn the_settings_are_followed_as_git_follows_them() {
    let mut signing = Signing::new("sign_settings").stand_in("");
    let agent = Agent::new(&signing.sandbox.root);
    agent.add(&signing.key());
    signing.set("SSH_AUTH_SOCK", &agent.socket);
    signing.set("LANG", "C.UTF-8");
    signing.set("GPG_TTY", "/dev/null");
    let home = base_variables().into_iter().find(|(name, _)| name == "HOME").unwrap().1;
    for ending in ["", ".pub"] {
        std::fs::copy(format!("{}{ending}", signing.key()), format!("{home}/sign key{ending}")).unwrap();
    }
    let program = signing.sandbox.path("the signer");
    std::fs::copy(&program, format!("{home}/signer")).unwrap();
    std::fs::create_dir(signing.sandbox.path("bin")).unwrap();
    std::fs::copy(&program, signing.sandbox.path("bin").join("sign-by-name")).unwrap();
    let path = std::env::var("PATH").unwrap();
    signing.set("PATH", &format!("{}:{path}", signing.sandbox.path("bin").display()));
    let public = signing.public_key();
    let key = signing.key();
    let mut time = T0 + 2000;
    let mut check = |what: &str, settings: &[(&str, &str)]| {
        time += 10;
        let missing = |name: &str| settings.iter().any(|(known, value)| *known == name && value.is_empty());
        for (name, value) in settings.iter().filter(|(_, value)| !value.is_empty()) {
            signing.config(name, value);
        }
        if missing("user.signingKey") {
            signing.unset("user.signingKey");
        }
        for side in ["git", "native"] {
            let _ = std::fs::remove_file(signing.log(side));
        }
        signing.stage(&format!("{time}.txt"));
        signing.commit_both(time, what);
        let (ours, theirs) = signing.logs();
        assert_eq!(ours, theirs, "{what}");
        assert_eq!(ours.matches("argument BUFFER").count(), 1, "{what}: {ours}");
        assert!(!ours.contains(".lock"), "{what}: a lock is held\n{ours}");
        ours
    };
    let log = check("a file whose name has a space", &[]);
    assert!(log.contains("LANG C.UTF-8 GPG_TTY /dev/null"), "{log}");
    check("the public key's file", &[("user.signingKey", &format!("{key}.pub"))]);
    let log = check("in the home folder", &[("user.signingKey", "~/sign key")]);
    assert!(log.contains("home/sign key"), "{log}");
    let log = check("a literal key", &[("user.signingKey", &format!("key::{public}"))]);
    assert!(log.contains(&format!("argument KEY\nkey:\n{public}\nargument -U")), "{log}");
    check("a literal key without key::", &[("user.signingKey", &public)]);
    // the agent's first key, named by a command that is split without a shell
    let command = r#"sh -c 'ssh-add -L | sed "s/^/key::/"'"#;
    check("a command", &[("user.signingKey", ""), ("gpg.ssh.defaultKeyCommand", command)]);
    signing.config("user.signingKey", &key);
    let mut check = |what: &str, settings: &[(&str, &str)]| {
        time += 10;
        for (name, value) in settings {
            signing.config(name, value);
        }
        signing.stage(&format!("{time}.txt"));
        signing.commit_both(time, what);
        let (ours, theirs) = signing.logs();
        assert_eq!(ours, theirs, "{what}");
    };
    check("a program by its name", &[("gpg.ssh.program", "sign-by-name")]);
    check("a program in the home folder", &[("gpg.ssh.program", "~/signer")]);
    check("one that is optional and not there", &[("gpg.ssh.program", ":(optional)/no/such/program")]);
    signing.pair.both(|d| std::fs::copy(&program, d.join("signer.sh")).unwrap());
    check("one in the checkout", &[("gpg.ssh.program", "./signer.sh")]);
    std::fs::write(signing.sandbox.path("plain"), "exec ssh-keygen \"$@\"\n").unwrap();
    common::make_executable(&signing.sandbox.path("plain")).unwrap();
    check("a script without #!", &[("gpg.ssh.program", &signing.sandbox.path("plain").display().to_string())]);
    check("trust levels are for verifying", &[("gpg.minTrustLevel", "Fully")]);
}

/// gpg and gpgsm get the same arguments and the same data as from Git, whoever the key belongs to.
#[test]
fn gpg_is_started_as_git_starts_it() {
    let mut signing = Signing::new("sign_gpg_arguments");
    let program = signing.sandbox.path("a gpg");
    let script = "#!/bin/sh\n{ for word in \"$@\"; do echo \"argument $word\"; done; cat; echo; echo end; } >> \"$SIGN_LOG\"\n\
                  printf '%b' \"$SIGN_SAYS\" >&2\n\
                  printf -- '-----BEGIN PGP SIGNATURE-----\\r\\n\\r\\nabc\\r\\n-----END PGP SIGNATURE-----\\r\\n'\n";
    common::write_hook(&program, script).unwrap();
    let program = program.display().to_string();
    const SAYS: &str = "gpg: hello\\n[GNUPG:] SIG_CREATED D 1\\n";
    signing.set("SIGN_SAYS", SAYS);
    let mut time = T0 + 3000;
    for (settings, last_argument) in [
        (vec![("gpg.format", "openpgp"), ("gpg.program", &*program), ("user.signingKey", "ABCD 0123")], "ABCD 0123"),
        (vec![("gpg.program", "/no/such/gpg"), ("gpg.openpgp.program", &program)], "ABCD 0123"),
        (vec![("gpg.format", "x509"), ("gpg.x509.program", &program)], "ABCD 0123"),
    ] {
        time += 10;
        for (name, value) in settings {
            signing.config(name, value);
        }
        signing.stage(&format!("{time}.txt"));
        assert!(signing.git(time, &["commit", "-q", "-m", "gpg"]).ok());
        signing.ours(time, "gpg", &Cancel::new()).unwrap();
        let object = git_ok(&signing.pair.native, &["cat-file", "commit", "HEAD"]);
        assert_eq!(object, git_ok(&signing.pair.git, &["cat-file", "commit", "HEAD"]));
        assert!(
            object.contains(" -----BEGIN PGP SIGNATURE-----\n \n abc\n -----END PGP SIGNATURE-----\n\ngpg\n"),
            "{object}"
        );
        let (ours, theirs) = signing.logs();
        assert_eq!(ours, theirs);
        assert!(
            ours.contains(&format!("argument --status-fd=2\nargument -bsau\nargument {last_argument}\n")),
            "{ours}"
        );
    }
    // without a key it is the committer's: the one the commit names
    signing.unset("user.signingKey");
    signing.stage("mine.txt");
    assert!(signing.git(time + 10, &["commit", "-q", "-m", "mine"]).ok());
    signing.ours(time + 10, "mine", &Cancel::new()).unwrap();
    let (ours, theirs) = signing.logs();
    assert_eq!(ours, theirs);
    assert!(ours.contains(&format!("argument {} <{}>\n", COMMITTER.0, COMMITTER.1)), "{ours}");
    // an exit code of 0 is not enough: the status line has to be there, at the start of a line
    for says in ["gpg: nothing\\n", "x [GNUPG:] SIG_CREATED D\\n", ""] {
        signing.set("SIGN_SAYS", says);
        signing.stage("unsigned.txt");
        let said = signing.fail_both(time + 20);
        assert!(said.contains("gpg failed to sign the data"), "{said}");
    }
}

fn no_gpg() -> bool {
    let missing = cfg!(not(target_os = "linux")) && Command::new("gpg").arg("--version").output().is_err();
    if missing {
        eprintln!("NOT RUN: there is no gpg here");
    }
    missing
}

/// A key ring of the test, with an agent that ends with it.
struct KeyRing(PathBuf);

impl KeyRing {
    fn new(folder: &Path, user: &str, passphrase: &str) -> KeyRing {
        let home = folder.join("g");
        std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(&home).unwrap();
        let ring = KeyRing(home);
        let home = ring.0.display().to_string();
        let mut make = vec!["--homedir", &home, "--batch", "--pinentry-mode", "loopback", "--passphrase", passphrase];
        make.extend(["--quick-gen-key", user, "ed25519", "sign", "never"]);
        let made = Command::new("gpg").args(make).env("LC_ALL", "C.UTF-8").output().expect("gpg");
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        ring
    }
}

impl Drop for KeyRing {
    fn drop(&mut self) {
        let _ = Command::new("gpgconf").arg("--homedir").arg(&self.0).args(["--kill", "all"]).output();
    }
}

#[test]
fn a_commit_signed_by_gpg_is_good_for_git() {
    if no_gpg() {
        return;
    }
    let mut signing = Signing::new("sign_gpg");
    // (a name that is found only with the person's own locale)
    let ring = KeyRing::new(&signing.sandbox.root, "Jörg Example <joerg@example.com>", "");
    let home = ring.0.display().to_string();
    signing.set("GNUPGHOME", &home);
    signing.set("LC_ALL", "C.UTF-8");
    signing.config("gpg.format", "openpgp");
    signing.config("user.signingKey", "Jörg Example <joerg@example.com>");
    signing.stage("gpg.txt");
    let id = signing.ours(T0 + 4000, "by gpg", &Cancel::new()).unwrap();
    let verified = git_try_env(&signing.pair.native, &[("GNUPGHOME".into(), home)], &["verify-commit", &id]);
    assert!(verified.ok(), "{}", verified.text());
    assert!(verified.stderr.contains("Good signature"), "{}", verified.text());
    let without = |object: String| -> String {
        object
            .lines()
            .filter(|line| !line.starts_with("gpgsig") && !line.starts_with(' '))
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(signing.git(T0 + 4000, &["commit", "-q", "-m", "by gpg"]).ok());
    assert_eq!(
        without(git_ok(&signing.pair.native, &["cat-file", "commit", "HEAD"])),
        without(git_ok(&signing.pair.git, &["cat-file", "commit", "HEAD"]))
    );
    signing.nothing_left();
}

#[test]
fn a_program_that_does_not_sign_leaves_everything_as_it_was() {
    let mut signing = Signing::new("sign_fail").stand_in("fail");
    signing.stage("f.txt");
    let said = signing.fail_both(T0 + 5000);
    assert!(said.contains("error: no key today") && said.ends_with("fatal: failed to write commit object"), "{said}");
    for mode in ["silent", "killed"] {
        signing.set("SIGN_MODE", mode);
        signing.fail_both(T0 + 5010);
    }
    // the next one works, with what is still staged
    signing.set("SIGN_MODE", "");
    signing.commit_both(T0 + 5020, "signed after all");
}

/// Git finds these when it signs, after the hooks; here nothing is touched, not even `COMMIT_EDITMSG`.
#[test]
fn settings_that_cannot_work_are_found_before_anything_is_written() {
    let signing = Signing::new("sign_refused");
    signing.stage("r.txt");
    let everything = || (snapshot(&signing.pair.native), read(&git_dir(&signing.pair.native), "COMMIT_EDITMSG"));
    let before = everything();
    for (name, value, says) in [
        ("gpg.ssh.program", "no-such-program", "cannot run no-such-program"),
        ("gpg.ssh.program", "/no/such/program", "/no/such/program"),
        ("gpg.format", "weird", "invalid value for 'gpg.format': 'weird'"),
        ("gpg.minTrustLevel", "weird", "invalid value for 'gpg.minTrustLevel': 'weird'"),
        ("user.signingKey", "", "user.signingKey needs to be set"),
        ("user.signingKey", "~nobody/key", "another user's folder"),
        ("gpg.program", "%(prefix)/bin/gpg", "folder of a Git installation"),
        ("commit.gpgSign", "maybe", "commit.gpgSign"),
    ] {
        let old = git_try(&signing.pair.native, &["config", name]);
        git_ok(&signing.pair.native, &["config", name, value]);
        let request = CommitRequest { message: "no".into(), default_identity: None };
        let result = signing
            .engine(T0 + 6000)
            .open(&signing.pair.native)
            .and_then(|location| commit(&signing.engine(T0 + 6000), &location, &request, &Cancel::new()));
        let error = format!("{:#}", result.expect_err(name));
        assert!(error.to_lowercase().contains(&says.to_lowercase()), "{name}={value}: {error}");
        let mut back = vec!["config"];
        back.extend(if old.ok() { vec![name, old.stdout.trim_end()] } else { vec!["--unset", name] });
        git_ok(&signing.pair.native, &back);
        assert_eq!(everything(), before, "{name}");
    }
    signing.unset("user.signingKey");
    let error = signing.ours(T0 + 6000, "no", &Cancel::new()).unwrap_err().to_string();
    assert!(error.contains("either user.signingkey or gpg.ssh.defaultKeyCommand needs to be configured"), "{error}");
    // a command that gives no key fails as in Git, and what it printed is not repeated
    for (command, says) in
        [("false", "failed"), ("echo secret-text", "returned no keys"), ("no-such-command", "cannot run")]
    {
        signing.config("gpg.ssh.defaultKeyCommand", command);
        let theirs = signing.git(T0 + 6010, &["commit", "-q", "-m", "no"]);
        assert_eq!(theirs.code, 128, "{}", theirs.text());
        assert!(theirs.stderr.contains(says), "{}", theirs.text());
        let error = signing.ours(T0 + 6010, "no", &Cancel::new()).unwrap_err().to_string();
        assert!(error.contains(says) && error.contains("user.signingKey needs to be set for ssh signing"), "{error}");
        assert!(!error.contains("secret-text"), "{error}");
    }
}

/// While the program waits no lock is held: another Git reads and stages. A Cancel ends the program and what it started.
#[test]
fn a_cancel_ends_the_program_and_commits_nothing() {
    let signing = Signing::new("sign_cancel").stand_in("wait");
    signing.stage("w.txt");
    let before = snapshot(&signing.pair.native);
    let cancel = Cancel::new();
    std::thread::scope(|scope| {
        let commit = scope.spawn(|| signing.ours(T0 + 7000, "cancelled", &cancel));
        let processes = signing.waiting();
        assert_eq!(snapshot(&signing.pair.native), before);
        assert!(!signing.logs().0.contains(".lock"), "{}", signing.logs().0);
        cancel.cancel();
        let error = commit.join().unwrap().expect_err("cancelled");
        assert!(is_cancelled(&error), "{error:#}");
        for pid in processes.split_whitespace() {
            wait_for("the processes to end", || !runs(pid));
        }
    });
    assert_eq!(snapshot(&signing.pair.native), before);
    assert_eq!(signing.objects(), Vec::<String>::new());
    signing.nothing_left();
}

/// A person who works on while the program waits: the commit is not made of what they looked at before.
#[test]
fn a_change_made_while_the_program_waits_stops_the_commit() {
    type Change = fn(&Path);
    let changes: [(&str, &str, Change); 5] = [
        ("index", "The staged files have changed", |d| {
            write(d, "later.txt", "later\n");
            git_ok(d, &["add", "later.txt"]);
        }),
        ("commit", "The branch or HEAD has moved", |d| {
            git_dated_ok(d, T0 + 8001, &["-c", "commit.gpgSign=false", "commit", "-q", "-m", "theirs"]);
        }),
        ("switch", "The branch or HEAD has moved", |d| {
            git_ok(d, &["switch", "-q", "-c", "elsewhere"]);
        }),
        ("merge", "The merge in progress has changed", |d| {
            let other = git_ok(d, &["rev-parse", "other"]);
            write(&git_dir(d), "MERGE_HEAD", &other);
        }),
        ("pick", "The cherry-pick in progress has changed", |d| {
            let other = git_ok(d, &["rev-parse", "other"]);
            write(&git_dir(d), "CHERRY_PICK_HEAD", &other);
        }),
    ];
    for (name, says, change) in changes {
        let signing = Signing::new(&format!("sign_changed_{name}")).stand_in("gate");
        let d = &signing.pair.native;
        write(d, "c.txt", "mine\n");
        git_ok(d, &["add", "c.txt"]);
        let after = std::thread::scope(|scope| {
            let _go = signing.goes_at_the_end();
            let commit = scope.spawn(|| signing.ours(T0 + 8000, "mine", &Cancel::new()));
            signing.waiting();
            change(d);
            let after = snapshot(d);
            signing.go();
            let error = commit.join().unwrap().expect_err(name).to_string();
            assert!(error.contains(says) && error.contains("Nothing was committed"), "{name}: {error}");
            after
        });
        assert_eq!(snapshot(d), after, "{name}");
        assert_eq!(signing.objects(), Vec::<String>::new(), "{name}");
        signing.nothing_left();
    }
}

/// A key with a passphrase and nothing that could ask for it: an error that says what to do, and no program that hangs.
/// With `SSH_ASKPASS` the person is asked.
#[test]
fn a_passphrase_is_asked_for_by_the_persons_own_program() {
    let mut signing = Signing::new("sign_passphrase");
    let key = signing.sandbox.path("locked").display().to_string();
    tool("ssh-keygen", &["-q", "-t", "ed25519", "-N", "open sesame", "-C", "test", "-f", &key]);
    signing.config("user.signingKey", &key);
    signing.stage("p.txt");
    let error = signing.ours(T0 + 9000, "asked", &Cancel::new()).unwrap_err().to_string();
    assert!(error.contains("ssh-add") && error.contains("failed to write commit object"), "{error}");
    let ask = signing.sandbox.path("ask");
    common::write_hook(&ask, "#!/bin/sh\necho open sesame\n").unwrap();
    signing.set("SSH_ASKPASS", &ask.display().to_string());
    signing.set("SSH_ASKPASS_REQUIRE", "force");
    let id = signing.ours(T0 + 9000, "asked", &Cancel::new()).unwrap();
    assert!(git_ok(&signing.pair.native, &["cat-file", "commit", &id]).contains("\ngpgsig"));
    signing.nothing_left();
}

/// A script of the person's that prints a line before the signature: Git makes a commit that it cannot verify itself. Ours
/// makes none, and says why.
#[test]
fn text_beside_the_signature_is_explained() {
    if no_gpg() {
        return;
    }
    let mut signing = Signing::new("sign_beside");
    let ring = KeyRing::new(&signing.sandbox.root, "Beside Example <beside@example.com>", "");
    let program = signing.sandbox.path("my gpg");
    common::write_hook(&program, "#!/bin/sh\necho Signing for you\nexec gpg \"$@\"\n").unwrap();
    signing.set("GNUPGHOME", &ring.0.display().to_string());
    signing.config("gpg.format", "openpgp");
    signing.config("user.signingKey", "beside@example.com");
    signing.config("gpg.program", &program.display().to_string());
    signing.stage("beside.txt");
    let before = snapshot(&signing.pair.native);
    let theirs = signing.git(T0 + 4200, &["commit", "-q", "-m", "beside"]);
    assert!(theirs.ok(), "{}", theirs.text());
    let environment = signing.environment("git", T0 + 4200);
    assert!(!git_try_env(&signing.pair.git, &environment, &["-c", "gpg.program=gpg", "verify-commit", "HEAD"]).ok());
    let error = signing.ours(T0 + 4200, "beside", &Cancel::new()).unwrap_err().to_string();
    let first = error.split("\n\n").next().unwrap();
    assert!(first.contains("printed other text") && first.contains("no commit was made"), "{error}");
    assert_eq!(commits_of_what_is_staged(&signing.pair.native), Vec::<String>::new());
    assert_eq!(snapshot(&signing.pair.native), before);
}

/// A script of the person's that loses the last line end of the signature, for gpg (its output) and ssh-keygen (its file).
const WITHOUT_THE_LAST_LINE_END: &str = r#"#!/bin/sh
if [ "$1" = -Y ]; then
  ssh-keygen "$@" || exit
  for file in "$@"; do :; done
  text=$(cat "$file.sig") && printf '%s' "$text" > "$file.sig"
else
  text=$(gpg "$@") && printf '%s' "$text"
fi
"#;

/// Git takes the first line of the message for a part of the signature then: the message is not whole, and Git cannot verify
/// its own commit. The engine adds the line end, so its commit is whole and good for Git.
#[test]
fn a_signature_without_its_last_line_end_costs_no_line_of_the_message() {
    for format in ["ssh", "openpgp"] {
        if format == "openpgp" && no_gpg() {
            continue;
        }
        let mut signing = Signing::new(&format!("sign_line_end_{format}"));
        let ring =
            (format == "openpgp").then(|| KeyRing::new(&signing.sandbox.root, "Line End <line@example.com>", ""));
        if let Some(ring) = &ring {
            signing.set("GNUPGHOME", &ring.0.display().to_string());
            signing.config("user.signingKey", "line@example.com");
        }
        let program = signing.sandbox.path("my signer");
        common::write_hook(&program, WITHOUT_THE_LAST_LINE_END).unwrap();
        signing.config("gpg.format", format);
        signing.config(&format!("gpg.{format}.program"), &program.display().to_string());
        signing.stage("line.txt");
        let message = "first line\n\nsecond line\n";
        let theirs = signing.git(T0 + 4300, &["commit", "-q", "-m", message]);
        assert!(theirs.ok(), "{format}: {}", theirs.text());
        signing.ours(T0 + 4300, message, &Cancel::new()).unwrap();
        let said = |d: &Path| git_ok(d, &["log", "-1", "--format=%B"]).trim_end().to_string();
        assert_eq!(said(&signing.pair.git), "second line", "{format}: Git");
        assert_eq!(said(&signing.pair.native), "first line\n\nsecond line", "{format}");
        let own = if format == "ssh" { "gpg.ssh.program=ssh-keygen" } else { "gpg.openpgp.program=gpg" };
        let environment = signing.environment("verify", T0 + 4300);
        let verified = |d: &Path| git_try_env(d, &environment, &["-c", own, "verify-commit", "HEAD"]);
        assert!(!verified(&signing.pair.git).ok(), "{format}: Git");
        let ours = verified(&signing.pair.native);
        assert!(ours.ok(), "{format}: {}", ours.text());
        signing.nothing_left();
    }
}

/// A stand-in for the pinentry: it gives the passphrase once there is a file `answer`, and ends without one after a
/// minute. It notes each time it is asked.
const PINENTRY: &str = r#"#!/bin/sh
here=$(dirname "$0")
echo "OK ready"
while read -r command rest; do
  case "$command" in
    GETPIN)
      echo "$$" >> "$here/asked"
      n=0
      while [ ! -e "$here/answer" ]; do n=$((n+1)); [ $n -le 1200 ] || exit 4; sleep 0.05; done
      echo "D open sesame"; echo OK ;;
    BYE) echo OK; exit 0 ;;
    *) echo OK ;;
  esac
done
"#;

/// gpg starts the agent that keeps the person's passphrase, for every other program too: a Cancel ends that gpg and never
/// the agent it has started.
#[test]
fn a_cancel_ends_gpg_and_not_the_agent_it_started() {
    if no_gpg() {
        return;
    }
    let mut signing = Signing::new("sign_agent");
    let ring = KeyRing::new(&signing.sandbox.root, "Agent Example <agent@example.com>", "open sesame");
    let home = ring.0.display().to_string();
    let end_agent = || drop(tool("gpgconf", &["--homedir", &home, "--kill", "all"]));
    end_agent();
    let pinentry = signing.sandbox.path("pinentry");
    common::write_hook(&pinentry, PINENTRY).unwrap();
    std::fs::write(ring.0.join("gpg-agent.conf"), format!("pinentry-program {}\n", pinentry.display())).unwrap();
    let program = signing.sandbox.path("noting gpg");
    common::write_hook(&program, "#!/bin/sh\necho $$ > \"$SIGN_LOG.gpg\"\nexec gpg \"$@\"\n").unwrap();
    signing.set("GNUPGHOME", &home);
    signing.config("gpg.format", "openpgp");
    signing.config("user.signingKey", "agent@example.com");
    signing.config("gpg.program", &program.display().to_string());
    signing.stage("agent.txt");
    let agent = || -> Option<String> {
        let arguments = ["--homedir", &home, "--no-autostart", "getinfo pid", "/bye"];
        let output = Command::new("gpg-connect-agent").args(arguments).stdin(Stdio::null()).output().unwrap();
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.lines().find_map(|line| line.strip_prefix("D ")).map(|pid| pid.trim().to_string())
    };
    assert_eq!(agent(), None, "no agent runs yet");
    let asked = signing.sandbox.path("asked");
    let cancel = Cancel::new();
    let (gpg, started) = std::thread::scope(|scope| {
        let _ends = common::AtTheEnd(|| cancel.cancel());
        let made = scope.spawn(|| signing.ours(T0 + 4300, "agent", &cancel));
        wait_for("the question", || asked.exists());
        let gpg = std::fs::read_to_string(signing.log("native").with_extension("log.gpg")).unwrap().trim().to_string();
        let started = agent().expect("this gpg has started an agent");
        assert!(runs(&gpg) && runs(&started));
        cancel.cancel();
        assert!(is_cancelled(&made.join().unwrap().unwrap_err()));
        (gpg, started)
    });
    wait_for("gpg to end", || !runs(&gpg));
    // (long enough for an agent that was hit to be gone)
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(agent().as_ref(), Some(&started), "the agent goes on");
    // and it serves the next ones: asked once, it knows the passphrase
    std::fs::write(signing.sandbox.path("answer"), "").unwrap();
    signing.ours(T0 + 4310, "agent", &Cancel::new()).unwrap();
    let questions = std::fs::read_to_string(&asked).unwrap().lines().count();
    signing.stage("again.txt");
    signing.ours(T0 + 4320, "again", &Cancel::new()).unwrap();
    assert!(signing.signed("HEAD") && signing.signed("HEAD~1"));
    assert_eq!(std::fs::read_to_string(&asked).unwrap().lines().count(), questions, "asked again");
    assert_eq!(agent(), Some(started));
    end_agent();
}

/// Without a pinentry that has a window, gpg's own words do not say what to do: ours come first.
#[test]
fn a_missing_pinentry_is_explained() {
    if no_gpg() {
        return;
    }
    let mut signing = Signing::new("sign_pinentry");
    let ring = KeyRing::new(&signing.sandbox.root, "Pin Example <pin@example.com>", "open sesame");
    std::fs::write(ring.0.join("gpg-agent.conf"), "pinentry-program /no/such/pinentry\n").unwrap();
    drop(KeyRing(ring.0.clone()));
    signing.set("GNUPGHOME", &ring.0.display().to_string());
    signing.config("gpg.format", "openpgp");
    signing.config("user.signingKey", "pin@example.com");
    signing.stage("pin.txt");
    let before = snapshot(&signing.pair.native);
    let error = signing.ours(T0 + 4100, "no window", &Cancel::new()).unwrap_err().to_string();
    let (ours, theirs) = error.split_once("\n\n").expect("two paragraphs");
    assert!(ours.contains("no window to ask") && ours.contains("pinentry"), "{error}");
    assert!(
        theirs.contains("gpg failed to sign") && theirs.ends_with("fatal: failed to write commit object"),
        "{error}"
    );
    assert_eq!(snapshot(&signing.pair.native), before);
}

/// Git finds a program by an empty or relative entry of `PATH` in the checkout, where it runs; so do we (not on Windows:
/// `searched` in signing.rs).
#[test]
fn entries_of_path_that_are_not_whole_are_of_the_checkout() {
    let mut signing = Signing::new("sign_path").stand_in("");
    let agent = Agent::new(&signing.sandbox.root);
    agent.add(&signing.key());
    signing.set("SSH_AUTH_SOCK", &agent.socket);
    let key = signing.public_key();
    let (program, path) = (signing.sandbox.path("the signer"), std::env::var("PATH").unwrap());
    let mut time = T0 + 9100;
    for (folder, entry) in [("", ""), ("bin", "bin"), ("bin", "./bin")] {
        signing.pair.both(|d| {
            std::fs::create_dir_all(d.join(folder)).unwrap();
            std::fs::copy(&program, d.join(folder).join("sign-here")).unwrap();
            common::write_hook(d.join(folder).join("key-here"), format!("#!/bin/sh\necho 'key::{key}'\n")).unwrap();
        });
        signing.config("gpg.ssh.program", "sign-here");
        signing.config("gpg.ssh.defaultKeyCommand", "key-here");
        signing.pair.both(|d| git_try(d, &["config", "--unset", "user.signingKey"]));
        time += 10;
        signing.stage(&format!("{time}.txt"));
        // the folders of `PATH` as they are: there is no such program in them
        signing.set("PATH", &path);
        assert_ne!(signing.git(time, &["commit", "-q", "-m", "none"]).code, 0);
        let error = signing.ours(time, "none", &Cancel::new()).unwrap_err().to_string();
        assert!(error.contains("cannot run sign-here"), "{error}");
        signing.set("PATH", &format!("{entry}:{path}"));
        signing.commit_both(time, "found in the checkout");
        let (ours, theirs) = signing.logs();
        assert_eq!(ours, theirs, "{entry:?}");
        assert!(ours.contains("argument KEY"), "{entry:?}: {ours}");
        signing.pair.both(|d| {
            std::fs::remove_file(d.join(folder).join("sign-here")).unwrap();
            std::fs::remove_file(d.join(folder).join("key-here")).unwrap();
        });
    }
}

/// The commits in the object store, reachable or not, whose tree is the one that is staged.
fn commits_of_what_is_staged(d: &Path) -> Vec<String> {
    let tree = git_ok(d, &["write-tree"]);
    let all = git_ok(d, &["cat-file", "--batch-all-objects", "--batch-check=%(objecttype) %(objectname)"]);
    all.lines()
        .filter_map(|line| line.strip_prefix("commit "))
        .map(|id| git_ok(d, &["cat-file", "commit", id]))
        .filter(|object| object.starts_with(&format!("tree {}", tree.trim())))
        .collect()
}

/// Signs, or not, for gpg and for ssh-keygen alike: the text goes to standard output or to the file.
const HALF_SIGNER: &str = r#"#!/bin/sh
for last in "$@"; do :; done
if [ "$1" = -Y ]; then kind=SSH; out="$last.sig"; else kind=PGP; out=/dev/stdout; cat > /dev/null; fi
whole() { printf -- "-----BEGIN $kind SIGNATURE-----

abc
-----END $kind SIGNATURE-----
"; }
say() { echo "[GNUPG:] SIG_CREATED D 1" >&2; }
case "$SIGN_MODE" in
  nothing) say; : > "$out" ;;
  break) say; echo > "$out" ;;
  breaks) say; printf '

' > "$out" ;;
  cut) say; whole | head -c 40 > "$out" ;;
  cut-later) say; whole | head -n 3 > "$out" ;;
  other) say; echo "signed, honestly" > "$out" ;;
  killed) say; whole > "$out"; kill -9 $$ ;;
  fails) say; whole > "$out"; exit 1 ;;
  late)
    say; whole > "$out"; : > "$SIGN_LOG.waiting"
    n=0
    while [ ! -e "$SIGN_LOG.go" ]; do n=$((n+1)); [ $n -le 3000 ] || exit 4; sleep 0.02; done ;;
  whole) say; whole > "$out" ;;
esac
"#;

/// Every way out of the program that is not a whole signature: no commit with that tree is in the object store, not even an
/// unreachable one, and HEAD, the staged files and the reflogs are as they were.
#[test]
fn without_a_whole_signature_there_is_no_commit_at_all() {
    for format in ["openpgp", "x509", "ssh"] {
        let mut signing = Signing::new(&format!("sign_ways_out_{format}"));
        let program = signing.sandbox.path("half");
        common::write_hook(&program, HALF_SIGNER).unwrap();
        signing.config("gpg.format", format);
        signing.config(&format!("gpg.{format}.program"), &program.display().to_string());
        signing.stage("half.txt");
        let d = signing.pair.native.clone();
        let before = snapshot(&d);
        let nothing_changed = |what: &str| {
            assert_eq!(commits_of_what_is_staged(&d), Vec::<String>::new(), "{format} {what}");
            assert_eq!(snapshot(&d), before, "{format} {what}");
            assert_eq!(std::fs::read_dir(signing.sandbox.path("tmp")).unwrap().count(), 0, "{format} {what}");
        };
        for mode in ["nothing", "break", "breaks", "cut", "cut-later", "other", "killed", "fails"] {
            let mut variables = signing.environment("native", T0 + 9200);
            variables.push(("SIGN_MODE".into(), mode.into()));
            let git = native_with(&variables.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect::<Vec<_>>());
            let request = CommitRequest { message: mode.into(), default_identity: None };
            let error = commit(&git, &signing.pair.location(), &request, &Cancel::new()).expect_err(mode).to_string();
            assert!(error.contains("failed to write commit object"), "{format} {mode}: {error}");
            let explained = error.contains("so no commit was made.");
            assert_eq!(explained, !["killed", "fails"].contains(&mode), "{format} {mode}: {error}");
            nothing_changed(mode);
        }
        // Cancel when the whole signature is there and the program is about to end
        let mut late = signing.environment("native", T0 + 9200);
        late.push(("SIGN_MODE".into(), "late".into()));
        let git = native_with(&late.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect::<Vec<_>>());
        let request = CommitRequest { message: "late".into(), default_identity: None };
        let cancel = Cancel::new();
        std::thread::scope(|scope| {
            let _go = signing.goes_at_the_end();
            let made = scope.spawn(|| commit(&git, &signing.pair.location(), &request, &cancel));
            signing.waiting();
            signing.go();
            cancel.cancel();
            assert!(is_cancelled(&made.join().unwrap().expect_err("cancelled")));
        });
        nothing_changed("a late Cancel");
        // Cancel at any moment: the commit is there and signed, or nothing has changed
        signing.set("SIGN_MODE", "whole");
        let (mut made, mut cancelled) = (0, 0);
        for step in 0..24 {
            let (cancel, before) = (Cancel::new(), snapshot(&d));
            let result = std::thread::scope(|scope| {
                scope.spawn(|| {
                    std::thread::sleep(Duration::from_millis(step * 2));
                    cancel.cancel();
                });
                signing.ours(T0 + 9300, &format!("step {step}"), &cancel)
            });
            let objects = commits_of_what_is_staged(&d);
            assert!(objects.iter().all(|object| object.contains("\ngpgsig")), "{format} {step}: {objects:?}");
            match result {
                Ok(id) => {
                    assert_eq!(git_ok(&d, &["rev-parse", "HEAD"]).trim(), id);
                    write(&d, "next.txt", &format!("{step}\n"));
                    git_ok(&d, &["add", "next.txt"]);
                    made += 1;
                }
                Err(error) => {
                    assert!(is_cancelled(&error), "{format} {step}: {error:#}");
                    assert_eq!(snapshot(&d), before, "{format} {step}");
                    cancelled += 1;
                }
            }
        }
        eprintln!("{format}: {made} made, {cancelled} cancelled");
        assert!(cancelled > 0);
    }
}

/// `main` with four commits after the first two, the last of them by somebody else.
fn for_a_squash(signing: &Signing) {
    signing.config("commit.gpgSign", "false");
    signing.pair.both(|d| {
        for (step, who) in
            ["Fixture Committer", "Fixture Committer", "Fixture Committer", "Somebody Else"].iter().enumerate()
        {
            write(d, &format!("s{step}.txt"), "s\n");
            git_ok(d, &["add", "."]);
            let mut variables = dated(T0 + 300 + step as i64);
            variables.push(("GIT_COMMITTER_NAME".into(), who.to_string()));
            variables.push(("GIT_COMMITTER_EMAIL".into(), format!("{}@example.com", who.replace(' ', "."))));
            assert!(git_try_env(d, &variables, &["commit", "-q", "-m", &format!("step {step}\n\nbody")]).ok());
        }
    });
    signing.config("commit.gpgSign", "true");
}

fn squash(git: &Git, d: &Path, progress: Option<&dyn Fn(sgd_core::Progress)>, cancel: &Cancel) -> anyhow::Result<()> {
    let ids = to_squash(d);
    git.squash_commits_with(&location(d), "main", &head_id(d), &ids, "squashed\n\nboth", None, progress, cancel)
}

fn to_squash(d: &Path) -> Vec<String> {
    git_ok(d, &["rev-list", "HEAD~2", "--max-count=2"]).lines().map(str::to_string).collect()
}

/// The squashed commit and the two that come after it are signed as Git signs them (`commit-tree -S`): the same
/// ids. No lock is held while the program runs.
#[test]
fn a_squash_signs_every_commit_it_makes() {
    let signing = Signing::new("sign_squash").stand_in("");
    for_a_squash(&signing);
    let mut variables = base_variables();
    variables.extend(signing.environment("git", T0 + 9500));
    let d = &signing.pair.git;
    let squashed = Plain::with(variables).squash_commits(
        &location(d),
        "main",
        &head_id(d),
        &to_squash(d),
        "squashed\n\nboth",
        None,
    );
    squashed.expect("Git's squash");
    let phases = std::sync::Mutex::new(Vec::new());
    let report = |progress: sgd_core::Progress| phases.lock().unwrap().push((progress.phase, progress.can_cancel));
    squash(&signing.engine(T0 + 9500), &signing.pair.native, Some(&report), &Cancel::new()).expect("our squash");
    assert_eq!(head_id(&signing.pair.native), head_id(&signing.pair.git));
    assert_eq!(snapshot(&signing.pair.native), snapshot(&signing.pair.git));
    for id in git_ok(&signing.pair.native, &["rev-list", "-3", "HEAD"]).lines() {
        let verified = git_try(&signing.pair.native, &["-c", "gpg.ssh.program=ssh-keygen", "verify-commit", id]);
        assert!(verified.ok(), "{}", verified.text());
    }
    let (ours, theirs) = signing.logs();
    assert_eq!(ours.matches("argument sign\n").count(), 3, "{ours}");
    assert_eq!(theirs.matches("argument sign\n").count(), 3, "{theirs}");
    assert!(!ours.contains(".lock"), "{ours}");
    let waiting = ("Waiting for your signing program".to_string(), true);
    let phases = phases.into_inner().unwrap();
    assert_eq!(phases.iter().filter(|phase| **phase == waiting).count(), 3, "{phases:?}");
    assert!(phases.iter().filter(|phase| **phase != waiting).all(|(_, can_cancel)| !can_cancel), "{phases:?}");
    signing.nothing_left();
}

/// A commit of somebody else after the squashed ones: without `user.signingKey` it needs that person's key. The message
/// names it, and nothing has changed.
#[test]
fn a_squash_names_the_commit_that_cannot_be_signed() {
    let signing = Signing::new("sign_squash_other");
    for_a_squash(&signing);
    let program = signing.sandbox.path("only mine");
    let script = "#!/bin/sh\ncat > /dev/null\ncase \"$3\" in *Somebody*) echo 'gpg: No secret key' >&2; exit 2;; esac\n\
                  echo '[GNUPG:] SIG_CREATED D' >&2\n\
                  printf -- '-----BEGIN PGP SIGNATURE-----\\n\\nabc\\n-----END PGP SIGNATURE-----\\n'\n";
    common::write_hook(&program, script).unwrap();
    signing.config("gpg.format", "openpgp");
    signing.config("gpg.program", &program.display().to_string());
    signing.unset("user.signingKey");
    let d = &signing.pair.native;
    let before = snapshot(d);
    let other = head_id(d);
    let error = squash(&signing.engine(T0 + 9600), d, None, &Cancel::new()).unwrap_err().to_string();
    let (ours, theirs) = error.split_once("\n\n").expect("two paragraphs");
    for part in
        [&other[..8], "step 3", "nothing was changed", "user.signingKey", "Somebody Else <Somebody.Else@example.com>"]
    {
        assert!(ours.contains(part), "{part}: {error}");
    }
    assert!(theirs.contains("No secret key"), "{error}");
    assert_eq!(snapshot(d), before);
    signing.nothing_left();
    // with the setting it works
    signing.config("user.signingKey", "mine");
    squash(&signing.engine(T0 + 9600), d, None, &Cancel::new()).expect("signed with one key");
}

/// Whether the program finds the author of the commit in its environment, for each action: as with Git. (Git was started with
/// a date without `@` here, and passes that on where it tells nothing itself.)
#[test]
fn the_author_is_told_where_git_tells_it() {
    let authors = |log: &str| -> Vec<String> {
        log.lines().filter_map(|line| line.strip_prefix("AUTHOR ")).map(str::to_string).collect()
    };
    let told = |log: &str| authors(log).iter().map(|author| author.contains(", @")).collect::<Vec<_>>();
    let same = |signing: &Signing, expected: &[bool]| {
        let (ours, theirs) = signing.logs();
        assert_eq!(authors(&ours), authors(&theirs));
        assert_eq!(told(&ours), expected, "{ours}");
    };
    let resolve = |signing: &Signing| {
        signing.pair.both(|d| {
            write(d, "a.txt", "resolved\n");
            git_ok(d, &["add", "a.txt"]);
        });
    };
    // a commit, a clean merge
    let signing = Signing::new("sign_author_merge").stand_in("");
    for_picks(&signing, false);
    signing.stage("one.txt");
    signing.commit_both(T0 + 6200, "a commit");
    assert!(signing.git(T0 + 6210, &MERGE).ok());
    signing.merge(T0 + 6210, &Cancel::new()).unwrap();
    same(&signing, &[true, false]);
    // a merge that stopped
    let signing = Signing::new("sign_author_conflict").stand_in("");
    for_picks(&signing, true);
    assert_eq!(signing.git(T0 + 6220, &MERGE).code, 1);
    signing.merge(T0 + 6220, &Cancel::new()).unwrap_err();
    resolve(&signing);
    signing.commit_the_merge(T0 + 6230);
    same(&signing, &[true]);
    // picks: a clean one, one that stops and is continued, and the clean ones after it
    let signing = Signing::new("sign_author_picks").stand_in("");
    for_picks(&signing, true);
    let names = ["side~3", "side~2", "side~1", "side"];
    assert_eq!(signing.git(T0 + 6240, &[&["cherry-pick", "-x"], &names[..]].concat()).code, 1);
    assert!(!signing.pick(T0 + 6240, &names, &Cancel::new()).unwrap().completed());
    resolve(&signing);
    assert!(signing.git(T0 + 6250, &["-c", "core.editor=true", "cherry-pick", "--continue"]).ok());
    assert!(signing.go_on(T0 + 6250).unwrap().completed());
    same(&signing, &[false, true, false, false]);
    // a squash, for which there is no command of Git: the commit it makes is told, those put on it are not (as in a rebase),
    // though one signer signs all three
    let signing = Signing::new("sign_author_squash").stand_in("");
    for_a_squash(&signing);
    squash(&signing.engine(T0 + 6260), &signing.pair.native, None, &Cancel::new()).unwrap();
    assert_eq!(told(&signing.logs().0), [true, false, false]);
}

/// What ssh-keygen reads and writes is in a folder for this person alone, and gone however the program ends.
#[test]
fn the_folder_for_the_program_is_private_and_does_not_stay() {
    const SCRIPT: &str = r#"#!/bin/sh
for file in "$@"; do :; done
ls -ld "${file%/*}" "${file%/*}"/* >> "$SIGN_LOG"
printf -- '-----BEGIN SSH SIGNATURE-----\nxyz\n-----END SSH SIGNATURE-----\n' > "$file.sig"
case "$SIGN_MODE" in
  fail) exit 1 ;;
  killed) kill -9 $$ ;;
  wait) echo $$ > "$SIGN_LOG.pids"; mv "$SIGN_LOG.pids" "$SIGN_LOG.waiting"; exec sleep 300 ;;
esac
"#;
    let mut signing = Signing::new("sign_folder");
    signing.config("user.signingKey", &signing.public_key());
    let program = signing.sandbox.path("folder signer");
    signing.config("gpg.ssh.program", &program.display().to_string());
    let mut folders = std::collections::BTreeSet::new();
    for (step, mode) in ["", "fail", "killed", "wait", "not started"].into_iter().enumerate() {
        let started = mode != "not started";
        // (that one is found, and the system cannot start it)
        common::write_hook(&program, if started { SCRIPT } else { "#!/no/such/interpreter\n" }).unwrap();
        signing.set("SIGN_MODE", mode);
        signing.stage(&format!("folder{step}.txt"));
        let _ = std::fs::remove_file(signing.log("native"));
        let cancel = Cancel::new();
        let made = std::thread::scope(|scope| {
            let commit = scope.spawn(|| signing.ours(T0 + 6300 + step as i64, "folder", &cancel));
            if mode == "wait" {
                signing.waiting();
                cancel.cancel();
            }
            commit.join().unwrap()
        });
        match (mode, made) {
            ("", made) => drop(made.expect("signed")),
            ("wait", made) => assert!(is_cancelled(&made.unwrap_err()), "{mode}"),
            (_, made) => {
                let error = made.expect_err(mode).to_string();
                assert!(error.contains("failed to write commit object"), "{mode}: {error}");
                assert!(started || error.contains("cannot run"), "{mode}: {error}");
            }
        }
        signing.nothing_left();
        let log = std::fs::read_to_string(signing.log("native")).unwrap_or_default();
        let lines: Vec<&str> = log.lines().collect();
        if !started {
            assert!(lines.is_empty(), "{log}");
            continue;
        }
        assert_eq!(lines.len(), 3, "the folder, the text and the key: {log}");
        assert!(lines[0].starts_with("drwx------"), "{log}");
        assert!(lines[1..].iter().all(|line| line.starts_with("-rw-------")), "{log}");
        assert!(folders.insert(lines[0].split('/').next_back().unwrap().to_string()), "a name was used twice");
    }
    assert!(folders.iter().all(|name| name.len() > 32), "{folders:?}");
}

/// While the program waits another Git works in the repository; the squash is then not made. A Cancel changes nothing.
#[test]
fn a_squash_that_waits_can_be_cancelled_and_sees_a_moved_branch() {
    let signing = Signing::new("sign_squash_cancel").stand_in("wait");
    for_a_squash(&signing);
    let d = &signing.pair.native;
    let before = snapshot(d);
    let cancel = Cancel::new();
    std::thread::scope(|scope| {
        let made = scope.spawn(|| squash(&signing.engine(T0 + 9700), d, None, &cancel));
        let processes = signing.waiting();
        assert_eq!(snapshot(d), before);
        assert!(!signing.logs().0.contains(".lock"));
        cancel.cancel();
        assert!(is_cancelled(&made.join().unwrap().expect_err("cancelled")));
        for pid in processes.split_whitespace() {
            wait_for("the processes to end", || !runs(pid));
        }
    });
    assert_eq!(snapshot(d), before);
    signing.nothing_left();

    let signing = Signing::new("sign_squash_moved").stand_in("gate");
    for_a_squash(&signing);
    let d = &signing.pair.native;
    let after = std::thread::scope(|scope| {
        let _go = signing.goes_at_the_end();
        let made = scope.spawn(|| squash(&signing.engine(T0 + 9700), d, None, &Cancel::new()));
        signing.waiting();
        write(d, "later.txt", "later\n");
        git_ok(d, &["add", "later.txt"]);
        git_dated_ok(d, T0 + 9701, &["-c", "commit.gpgSign=false", "commit", "-q", "-m", "theirs"]);
        let after = snapshot(d);
        signing.go();
        let error = made.join().unwrap().expect_err("moved").to_string();
        assert!(error.contains("changed"), "{error}");
        after
    });
    assert_eq!(snapshot(d), after);
    signing.nothing_left();
}

// ------------------------------------------------------------------------------------------------------ cherry-pick

/// `side` with four commits on `main~1`: the second changes `a.txt`, which `main` changed too when `conflict`.
fn for_picks(signing: &Signing, conflict: bool) {
    signing.config("commit.gpgSign", "false");
    signing.pair.both(|d| {
        let commit = |time: i64, message: &str| {
            git_ok(d, &["add", "."]);
            git_dated_ok(d, T0 + time, &["commit", "-q", "-m", message]);
        };
        if conflict {
            write(d, "a.txt", "main\n");
            commit(400, "main changes a");
        }
        git_ok(d, &["switch", "-q", "-c", "side", "main~1"]);
        for (step, file) in ["p1.txt", "a.txt", "p3.txt", "p4.txt"].iter().enumerate() {
            write(d, file, &format!("side {step}\n"));
            commit(410 + step as i64, &format!("pick {step}\n\nwhy {step}"));
        }
        git_ok(d, &["switch", "-q", "main"]);
    });
    signing.config("commit.gpgSign", "true");
}

fn ids_of(d: &Path, range: &[&str]) -> Vec<String> {
    range.iter().map(|name| git_ok(d, &["rev-parse", name]).trim().to_string()).collect()
}

/// The files of a cherry-pick in progress, as they are.
fn pick_state(d: &Path) -> Vec<(String, String)> {
    ["CHERRY_PICK_HEAD", "MERGE_MSG", "sequencer/head", "sequencer/todo", "sequencer/opts", "sequencer/abort-safety"]
        .iter()
        .map(|name| (name.to_string(), std::fs::read_to_string(git_dir(d).join(name)).unwrap_or("not there".into())))
        .collect()
}

impl Signing {
    fn pick(&self, time: i64, names: &[&str], cancel: &Cancel) -> anyhow::Result<CherryPickResult> {
        self.pick_with(true, time, names, cancel)
    }

    fn pick_with(
        &self,
        record_origin: bool,
        time: i64,
        names: &[&str],
        cancel: &Cancel,
    ) -> anyhow::Result<CherryPickResult> {
        let ids = ids_of(&self.pair.native, names);
        let options = CherryPickOptions { record_origin, ..CherryPickOptions::default() };
        self.engine(time).cherry_pick(&self.pair.location(), &ids, &options, None, cancel)
    }

    fn go_on(&self, time: i64) -> anyhow::Result<CherryPickResult> {
        self.engine(time).continue_cherry_pick(&self.pair.location(), None, &Cancel::new())
    }

    fn same_picks(&self, what: &str) {
        assert_eq!(snapshot(&self.pair.native), snapshot(&self.pair.git), "{what}");
        assert_eq!(pick_state(&self.pair.native), pick_state(&self.pair.git), "{what}");
        self.nothing_left();
    }

    fn signed(&self, revision: &str) -> bool {
        git_ok(&self.pair.native, &["cat-file", "commit", revision]).contains("\ngpgsig")
    }
}

#[test]
fn picks_are_signed_as_git_signs_them() {
    let signing = Signing::new("sign_pick").stand_in("");
    for_picks(&signing, false);
    for (time, names) in [(T0 + 5100, &["side"][..]), (T0 + 5110, &["side~3", "side~2", "side~1"][..])] {
        let theirs = signing.git(time, &[&["cherry-pick", "-x"], names].concat());
        assert!(theirs.ok(), "{}", theirs.text());
        let ours = signing.pick(time, names, &Cancel::new()).unwrap();
        assert!(ours.completed() && ours.created.len() == names.len(), "{ours:?}");
        signing.same_picks("clean picks");
        assert!(signing.signed("HEAD"));
    }
    let (ours, theirs) = signing.logs();
    assert_eq!(ours, theirs);
    assert_eq!(ours.matches("argument sign\n").count(), 4);
    assert!(!ours.contains(".lock"), "{ours}");
    // without a commit nothing is signed, and no program is needed
    signing.config("gpg.ssh.program", "/no/such/program");
    signing.pair.both(|d| git_ok(d, &["reset", "-q", "--hard", "main~1"]));
    let options = CherryPickOptions { no_commit: true, ..CherryPickOptions::default() };
    let ids = ids_of(&signing.pair.native, &["side"]);
    signing.engine(T0).cherry_pick(&signing.pair.location(), &ids, &options, None, &Cancel::new()).unwrap();
    let error = signing.pick(T0, &["side~1"], &Cancel::new()).unwrap_err().to_string();
    assert!(error.contains("cannot run /no/such/program"), "{error}");
}

/// A list that stops at a conflict: `sequencer/opts` says that it signs, and the picks after the resolved one are signed
/// whatever `commit.gpgSign` says by then; the resolved one follows the setting. Both ways round, and with a key.
#[test]
fn a_list_of_picks_goes_on_signing_as_it_began() {
    const NAMES: [&str; 4] = ["side~3", "side~2", "side~1", "side"];
    for (case, at_start, later, key) in [
        ("same", "true", "true", false),
        ("off", "true", "false", false),
        ("on", "false", "true", false),
        ("key", "false", "false", true),
    ] {
        let signing = Signing::new(&format!("sign_list_{case}"));
        for_picks(&signing, true);
        signing.config("commit.gpgSign", at_start);
        let sign = format!("-S{}", signing.key());
        let mut arguments = vec!["cherry-pick"];
        let origin = case != "off";
        if origin {
            arguments.push("-x");
        }
        if key {
            arguments.push(&sign);
            signing.config("user.signingKey", "/no/such/key");
        }
        arguments.extend(NAMES);
        let theirs = signing.git(T0 + 5200, &arguments);
        assert_eq!(theirs.code, 1, "{}", theirs.text());
        if key {
            // (the engine has no `-S`: the same Git starts ours)
            let variables = signing.environment("git", T0 + 5200);
            assert_eq!(git_try_env(&signing.pair.native, &variables, &arguments).code, 1);
        } else {
            let ours = signing.pick_with(origin, T0 + 5200, &NAMES, &Cancel::new()).unwrap();
            assert_eq!(ours.stop, Some(CherryPickStop::Conflicts), "{ours:?}");
        }
        signing.same_picks(case);
        let options = std::fs::read_to_string(git_dir(&signing.pair.native).join("sequencer/opts")).unwrap_or_default();
        assert_eq!(options.contains("gpg-sign"), at_start == "true" || key, "{case}: {options}");
        signing.config("commit.gpgSign", later);
        signing.pair.both(|d| {
            write(d, "a.txt", "resolved\n");
            git_ok(d, &["add", "a.txt"]);
        });
        let theirs = signing.git(T0 + 5210, &["cherry-pick", "--continue"]);
        assert!(theirs.ok(), "{case}: {}", theirs.text());
        let ours = signing.go_on(T0 + 5210).unwrap();
        assert!(ours.completed(), "{case}: {ours:?}");
        signing.same_picks(case);
        assert_eq!(signing.signed("HEAD~2"), later == "true", "{case}: the resolved one");
        assert_eq!((signing.signed("HEAD~1"), signing.signed("HEAD")), (true, true), "{case}: the rest");
    }
}

/// The program fails: the state is Git's (the changes staged, the cherry-pick in progress), and Continue signs again.
#[test]
fn a_pick_that_is_not_signed_stays_in_progress() {
    for names in [&["side"][..], &["side~3", "side~1", "side"][..]] {
        let mut signing = Signing::new(&format!("sign_pick_fail_{}", names.len())).stand_in("fail");
        for_picks(&signing, false);
        let theirs = signing.git(T0 + 5300, &[&["cherry-pick", "-x"], names].concat());
        assert_eq!(theirs.code, 1, "{}", theirs.text());
        let ours = signing.pick(T0 + 5300, names, &Cancel::new()).unwrap();
        assert_eq!(ours.stop, Some(CherryPickStop::Other), "{ours:?}");
        assert!(ours.state.is_some());
        let (first, rest) = ours.message.split_once("\n\n").expect("two paragraphs");
        assert!(first.contains("in progress") && first.contains("Continue"), "{}", ours.message);
        assert!(rest.contains("no key today") && rest.ends_with("error: failed to write commit object"), "{rest}");
        signing.same_picks("not signed");
        assert_eq!(signing.objects(), Vec::<String>::new());
        signing.set("SIGN_MODE", "");
        let theirs = signing.git(T0 + 5310, &["cherry-pick", "--continue"]);
        assert!(theirs.ok(), "{}", theirs.text());
        assert!(signing.go_on(T0 + 5310).unwrap().completed());
        signing.same_picks("signed after all");
    }
}

/// While the program waits, everything Git keeps for a cherry-pick is on disk, the rest of the list too, and no lock: what a
/// kill would leave can be continued or aborted, by Git as well. A Cancel leaves just that.
#[test]
fn a_pick_that_waits_can_be_cancelled_and_loses_nothing() {
    let mut signing = Signing::new("sign_pick_cancel").stand_in("wait");
    for_picks(&signing, false);
    let d = signing.pair.native.clone();
    let names = ["side~3", "side~1", "side"];
    let cancel = Cancel::new();
    std::thread::scope(|scope| {
        let made = scope.spawn(|| signing.pick(T0 + 5400, &names, &cancel));
        let processes = signing.waiting();
        let during = (snapshot(&d), pick_state(&d));
        assert_eq!(during.1.iter().filter(|(_, text)| text == "not there").count(), 0, "{during:?}");
        assert_eq!(during.1[3].1.lines().count(), 3, "{during:?}");
        assert!(git_ok(&d, &["status"]).contains("currently cherry-picking"));
        let state = signing.engine(T0).read_cherry_pick_state(&signing.pair.location()).unwrap();
        assert!(state.is_some(), "another window sees it");
        assert!(!signing.logs().0.contains(".lock"));
        cancel.cancel();
        let ours = made.join().unwrap().unwrap();
        assert!(ours.stop == Some(CherryPickStop::Other) && ours.message.contains("It was cancelled"), "{ours:?}");
        for pid in processes.split_whitespace() {
            wait_for("the processes to end", || !runs(pid));
        }
        assert_eq!((snapshot(&d), pick_state(&d)), during);
    });
    signing.nothing_left();
    assert_eq!(signing.objects(), Vec::<String>::new());
    signing.set("SIGN_MODE", "");
    // Git goes on with it
    let went_on = git_try_env(&d, &signing.environment("native", T0 + 5410), &["cherry-pick", "--continue"]);
    assert!(went_on.ok(), "{}", went_on.text());
    assert_eq!(git_ok(&d, &["rev-list", "--count", "main~3..main"]).trim(), "3");
    assert!((0..3).all(|back| signing.signed(&format!("HEAD~{back}"))));
}

/// The first pick is signed and made, the second is cancelled at the program: Abort goes back to before the first.
#[test]
fn an_abort_after_a_cancelled_second_pick_goes_back_to_the_start() {
    let signing = Signing::new("sign_pick_abort").stand_in("second");
    for_picks(&signing, false);
    let d = signing.pair.native.clone();
    let stand = |d: &Path| snapshot(d).split("-- reflogs").next().unwrap().to_string();
    let (start, files) = (stand(&d), pick_state(&d));
    let cancel = Cancel::new();
    std::thread::scope(|scope| {
        let made = scope.spawn(|| signing.pick(T0 + 5450, &["side~3", "side~1", "side"], &cancel));
        signing.waiting();
        cancel.cancel();
        let ours = made.join().unwrap().unwrap();
        assert_eq!(ours.stop, Some(CherryPickStop::Other), "{ours:?}");
    });
    assert_eq!(git_ok(&d, &["rev-list", "--count", "main~1..main"]).trim(), "1");
    assert!(signing.signed("HEAD") && stand(&d) != start, "the first is there");
    assert_eq!(pick_state(&d)[3].1.lines().count(), 2, "{:?}", pick_state(&d));
    signing.engine(T0 + 5460).abort_cherry_pick(&signing.pair.location(), None, &Cancel::new()).unwrap();
    assert_eq!(stand(&d), start);
    assert_eq!(pick_state(&d), files);
    assert!(!git_dir(&d).join("sequencer").exists());
    assert!(signing.engine(T0).read_cherry_pick_state(&signing.pair.location()).unwrap().is_none());
    signing.nothing_left();
}

/// Somebody else works on while the program waits: the pick is not committed over it.
#[test]
fn a_change_made_while_a_pick_waits_stops_it() {
    type Change = fn(&Path);
    let changes: [(&str, &str, Change); 3] = [
        ("index", "The staged files have changed", |d| {
            write(d, "later.txt", "later\n");
            git_ok(d, &["add", "later.txt"]);
        }),
        ("commit", "The branch or HEAD has moved", |d| {
            git_dated_ok(d, T0 + 5501, &["-c", "commit.gpgSign=false", "commit", "-q", "-m", "theirs"]);
        }),
        ("state", "The cherry-pick in progress has changed", |d| {
            std::fs::remove_file(git_dir(d).join("CHERRY_PICK_HEAD")).unwrap();
        }),
    ];
    for (name, says, change) in changes {
        let signing = Signing::new(&format!("sign_pick_changed_{name}")).stand_in("gate");
        for_picks(&signing, false);
        let d = &signing.pair.native;
        let after = std::thread::scope(|scope| {
            let _go = signing.goes_at_the_end();
            let made = scope.spawn(|| signing.pick(T0 + 5500, &["side"], &Cancel::new()));
            signing.waiting();
            change(d);
            let after = snapshot(d);
            signing.go();
            let ours = made.join().unwrap().unwrap();
            assert!(ours.message.contains(says) && ours.message.contains("not made"), "{name}: {ours:?}");
            assert_eq!(ours.stop, Some(CherryPickStop::Other), "{name}");
            after
        });
        assert_eq!(snapshot(d), after, "{name}");
        assert_eq!(signing.objects(), Vec::<String>::new(), "{name}");
        signing.nothing_left();
    }
}

// ------------------------------------------------------------------------------------------------------------ merge

const MERGE: [&str; 4] = ["merge", "--ff", "--no-edit", "side"];

/// The files of a merge in progress, as they are, and the engine's own note.
fn merge_state(d: &Path) -> Vec<(String, String)> {
    ["MERGE_HEAD", "MERGE_MODE", "MERGE_MSG", "ORIG_HEAD", "sgd-merging"]
        .iter()
        .map(|name| (name.to_string(), std::fs::read_to_string(git_dir(d).join(name)).unwrap_or("not there".into())))
        .collect()
}

impl Signing {
    fn merge(&self, time: i64, cancel: &Cancel) -> anyhow::Result<()> {
        let head = head_id(&self.pair.native);
        self.engine(time).merge_branch(&self.pair.location(), "main", &head, "side", None, cancel)
    }

    fn same_merges(&self, what: &str) {
        assert_eq!(snapshot(&self.pair.native), snapshot(&self.pair.git), "{what}");
        assert_eq!(merge_state(&self.pair.native), merge_state(&self.pair.git), "{what}");
        self.nothing_left();
    }

    /// The merge that is in progress is committed, by both, and signed.
    fn commit_the_merge(&self, time: i64) {
        let theirs = self.git(time, &["commit", "-q", "-m", "the merge"]);
        assert!(theirs.ok(), "{}", theirs.text());
        self.ours(time, "the merge", &Cancel::new()).expect("the merge is committed");
        self.same_merges("the commit of the merge");
        assert!(self.signed("HEAD"));
        assert_eq!(git_ok(&self.pair.native, &["log", "-1", "--format=%P"]).split_whitespace().count(), 2);
    }
}

#[test]
fn a_merge_is_signed_as_git_signs_it() {
    let signing = Signing::new("sign_merge").stand_in("");
    for_picks(&signing, false);
    // the hooks have the message first
    signing.pair.both(|d| {
        let hook = git_dir(d).join("hooks").join("commit-msg");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        common::write_hook(&hook, "#!/bin/sh\nprintf '\\nChecked-by: a hook\\n' >> \"$1\"\n").unwrap();
    });
    let theirs = signing.git(T0 + 6000, &MERGE);
    assert!(theirs.ok(), "{}", theirs.text());
    signing.merge(T0 + 6000, &Cancel::new()).unwrap();
    signing.same_merges("a clean merge");
    assert!(signing.signed("HEAD") && git_ok(&signing.pair.native, &["log", "-1", "--format=%B"]).contains("a hook"));
    let (ours, theirs) = signing.logs();
    assert_eq!(ours, theirs);
    assert!(ours.contains("argument sign\n") && !ours.contains(".lock"), "{ours}");
    let verified = git_try_env(&signing.pair.native, &signing.environment("verify", T0), &["verify-commit", "HEAD"]);
    assert!(verified.ok(), "{}", verified.text());
}

/// A merge that makes no commit needs no program; the commit that ends a conflict does.
#[test]
fn a_merge_without_a_commit_signs_nothing() {
    let signing = Signing::new("sign_merge_conflict");
    for_picks(&signing, true);
    signing.config("gpg.ssh.program", "/no/such/program");
    assert_eq!(signing.git(T0 + 6100, &MERGE).code, 1);
    let error = signing.merge(T0 + 6100, &Cancel::new()).unwrap_err().to_string();
    assert!(error.contains("Automatic merge failed"), "{error}");
    signing.same_merges("a conflict");
    signing.pair.both(|d| {
        write(d, "a.txt", "resolved\n");
        git_ok(d, &["add", "a.txt"]);
    });
    signing.unset("gpg.ssh.program");
    signing.commit_the_merge(T0 + 6110);
    // a fast-forward
    signing.config("gpg.ssh.program", "/no/such/program");
    signing.pair.both(|d| git_ok(d, &["reset", "-q", "--hard", "side~1"]));
    assert!(signing.git(T0 + 6120, &MERGE).ok());
    signing.merge(T0 + 6120, &Cancel::new()).unwrap();
    assert_eq!(head_id(&signing.pair.native), head_id(&signing.pair.git));
    // a clean merge is refused before it changes a file
    signing.pair.both(|d| git_ok(d, &["reset", "-q", "--hard", "side~3"]));
    signing.stage("mine.txt");
    signing.config("commit.gpgSign", "false");
    signing.ours(T0 + 6130, "mine", &Cancel::new()).unwrap();
    signing.config("commit.gpgSign", "true");
    let error = signing.merge(T0 + 6140, &Cancel::new()).unwrap_err().to_string();
    assert!(error.contains("cannot run /no/such/program"), "{error}");
    assert_eq!(git_ok(&signing.pair.native, &["status", "--porcelain"]), "");
    assert_eq!(merge_state(&signing.pair.native)[0].1, "not there");
}

/// The program fails: the merge is in progress as Git leaves it, and the next commit ends it, signed.
#[test]
fn a_merge_that_is_not_signed_stays_in_progress() {
    let mut signing = Signing::new("sign_merge_fail").stand_in("fail");
    for_picks(&signing, false);
    let theirs = signing.git(T0 + 6200, &MERGE);
    assert_eq!(theirs.code, 128, "{}", theirs.text());
    let error = signing.merge(T0 + 6200, &Cancel::new()).unwrap_err().to_string();
    let (first, rest) = error.split_once("\n\n").expect("two paragraphs");
    assert!(first.contains("the merge is in progress") && first.contains("abort"), "{error}");
    assert!(rest.contains("no key today") && rest.ends_with("fatal: failed to write commit object"), "{error}");
    signing.same_merges("not signed");
    assert_eq!(signing.objects(), Vec::<String>::new());
    signing.set("SIGN_MODE", "");
    signing.commit_the_merge(T0 + 6210);
}

/// While the program waits the merge is in progress for everybody, nothing is locked, and this engine's other writes wait
/// their turn. A Cancel leaves it in progress, and says so.
#[test]
fn a_merge_that_waits_can_be_cancelled_and_is_in_progress() {
    let mut signing = Signing::new("sign_merge_cancel").stand_in("wait");
    for_picks(&signing, false);
    let d = signing.pair.native.clone();
    let cancel = Cancel::new();
    std::thread::scope(|scope| {
        let made = scope.spawn(|| signing.merge(T0 + 6300, &cancel));
        let processes = signing.waiting();
        let during = snapshot(&d);
        assert!(git_ok(&d, &["status"]).contains("All conflicts fixed but you are still merging"));
        assert!(!signing.logs().0.contains(".lock"));
        assert!(merge_state(&d).iter().all(|(_, text)| text != "not there"), "{:?}", merge_state(&d));
        cancel.cancel();
        let error = made.join().unwrap().unwrap_err();
        assert!(!is_cancelled(&error), "it is not as if nothing had happened: {error}");
        assert!(merge_cancelled_before_commit(&error) && partial_write(&error).is_some(), "{error}");
        let error = error.to_string();
        assert!(
            error.contains("It was cancelled. The merged files are in place and the merge is in progress."),
            "{error}"
        );
        for pid in processes.split_whitespace() {
            wait_for("the processes to end", || !runs(pid));
        }
        assert_eq!(snapshot(&d), during);
    });
    assert_eq!(merge_state(&d)[4].1, "not there", "the note goes when the merge is on the disk");
    assert_eq!(signing.objects(), Vec::<String>::new());
    signing.nothing_left();
    signing.set("SIGN_MODE", "");
    assert!(signing.git(T0 + 6310, &MERGE).ok());
    signing.ours(T0 + 6310, "the merge", &Cancel::new()).unwrap();
    let tree_and_parents = ["log", "-1", "--format=%T %P"];
    assert_eq!(git_ok(&d, &tree_and_parents), git_ok(&signing.pair.git, &tree_and_parents));
    assert!(signing.signed("HEAD"));
}

/// Somebody else works on while the program waits: the merge is not committed over it.
#[test]
fn a_change_made_while_a_merge_waits_stops_it() {
    type Change = fn(&Path);
    let changes: [(&str, &str, Change); 3] = [
        ("index", "The staged files have changed", |d| {
            write(d, "later.txt", "later\n");
            git_ok(d, &["add", "later.txt"]);
        }),
        ("commit", "The branch or HEAD has moved", |d| {
            git_dated_ok(d, T0 + 6401, &["-c", "commit.gpgSign=false", "commit", "-q", "-m", "theirs"]);
        }),
        ("abort", "The merge in progress has changed", |d| {
            git_ok(d, &["merge", "--abort"]);
        }),
    ];
    for (name, says, change) in changes {
        let mut signing = Signing::new(&format!("sign_merge_changed_{name}")).stand_in("gate");
        for_picks(&signing, false);
        let d = signing.pair.native.clone();
        let after = std::thread::scope(|scope| {
            let _go = signing.goes_at_the_end();
            let made = scope.spawn(|| signing.merge(T0 + 6400, &Cancel::new()));
            signing.waiting();
            change(&d);
            let after = snapshot(&d);
            signing.go();
            let error = made.join().unwrap().unwrap_err().to_string();
            assert!(error.contains(says), "{name}: {error}");
            assert_eq!(error.contains("the merge is in progress"), name == "index", "{name}: {error}");
            after
        });
        assert_eq!(snapshot(&d), after, "{name}");
        assert_eq!(signing.objects(), Vec::<String>::new(), "{name}");
        signing.nothing_left();
        // and nothing stands in the way of the next write
        signing.set("SIGN_MODE", "");
        write(&d, "next.txt", "next\n");
        git_ok(&d, &["add", "next.txt"]);
        signing.ours(T0 + 6410, "next", &Cancel::new()).unwrap_or_else(|error| panic!("{name}: {error:#}"));
        let parents = git_ok(&d, &["log", "-1", "--format=%P"]).split_whitespace().count();
        assert_eq!(parents, if name == "index" { 2 } else { 1 }, "{name}");
    }
}

const CLOSED_APP: &str = "SGD_SIGNING_CLOSED_APP";

/// The application ends while the program waits. Closed: the program ends with it. Killed: nothing can end the program, but
/// the merge is in progress, and the next commit joins the branches.
#[test]
fn an_application_that_ends_while_a_merge_waits_loses_nothing() {
    for how in ["closed", "killed"] {
        let mut signing = Signing::new(&format!("sign_app_{how}")).stand_in("wait");
        for_picks(&signing, false);
        let d = signing.pair.native.clone();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "closed_app_child", "--nocapture"])
            .envs(signing.environment("native", T0 + 6500))
            .env(CLOSED_APP, &d)
            .env("CLOSED_HOW", how)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let processes = signing.waiting();
        if how == "killed" {
            child.kill().unwrap();
        }
        let status = child.wait().unwrap();
        assert_eq!(status.code(), (how == "closed").then_some(7), "{status:?}");
        for pid in processes.split_whitespace() {
            if how == "killed" {
                tool("kill", &["-9", pid]);
            }
            wait_for("the processes to end", || !runs(pid));
        }
        assert!(git_ok(&d, &["status"]).contains("All conflicts fixed but you are still merging"), "{how}");
        signing.set("SIGN_MODE", "");
        signing.ours(T0 + 6510, "the merge", &Cancel::new()).unwrap_or_else(|error| panic!("{how}: {error:#}"));
        assert_eq!(git_ok(&d, &["log", "-1", "--format=%P"]).split_whitespace().count(), 2, "{how}");
        assert_eq!(merge_state(&d)[4].1, "not there", "{how}");
        assert!(signing.signed("HEAD"), "{how}");
    }
}

#[test]
fn closed_app_child() {
    let Some(work) = std::env::var_os(CLOSED_APP).map(PathBuf::from) else { return };
    let closed = std::env::var("CLOSED_HOW").unwrap() == "closed";
    let waiting = PathBuf::from(std::env::var("SIGN_LOG").unwrap()).with_extension("log.waiting");
    std::thread::spawn(move || {
        let head = head_id(&work);
        let git = native_with(&[]);
        let ended = git.merge_branch(&location(&work), "main", &head, "side", None, &Cancel::new());
        eprintln!("the merge ended: {ended:?}");
    });
    wait_for("the program to wait", || waiting.exists());
    if !closed {
        std::thread::sleep(Duration::from_secs(60));
    }
    std::process::exit(7);
}

/// The same with SHA-256 names, whose header is `gpgsig-sha256`.
#[test]
fn with_sha256_names() {
    // (a squash with such names is refused by its name for now)
    common::again_with_sha256_names(&["squash"]);
}

// ---- the passphrase, asked for by the application ---------------------------------------------------------------------

/// This program is its own helper: started by ssh-keygen with the engine's channel it answers before the tests begin, as
/// the application's `main` does.
#[used]
#[cfg_attr(target_os = "linux", unsafe(link_section = ".init_array"))]
#[cfg_attr(target_os = "macos", unsafe(link_section = "__DATA,__mod_init_func"))]
static HELPER: extern "C" fn() = {
    extern "C" fn answer() {
        if let Some(code) = sgd_core::answer_ssh_question() {
            std::process::exit(code);
        }
    }
    answer
};

const PASSPHRASE: &str = "open sesame 5b1e";
const WRONG: &str = "not it 77c0";

/// What the person was asked: the key, and whether it was said that the passphrase before was wrong.
type Asked = Arc<Mutex<Vec<(PathBuf, bool)>>>;

/// Git signs with the key as it is, the engine with a copy of it that has a passphrase: the signatures are the same. The
/// person gives `answers` one after the other, then cancels.
fn locked(name: &str, answers: &[&str]) -> (Signing, Asked) {
    let mut signing = Signing::new(name);
    let key = signing.sandbox.path("my keys").join("locked key").display().to_string();
    std::fs::copy(signing.key(), &key).unwrap();
    tool("ssh-keygen", &["-q", "-p", "-P", "", "-N", PASSPHRASE, "-f", &key]);
    git_ok(&signing.pair.native, &["config", "user.signingKey", &key]);
    for name in ["SSH_ASKPASS", "DISPLAY", "SSH_AUTH_SOCK"] {
        signing.set(name, "");
    }
    let asked = Asked::default();
    signing.person = Some(person(asked.clone(), answers, |_| ()));
    (signing, asked)
}

fn person(asked: Asked, answers: &[&str], meanwhile: impl Fn(usize) + Send + Sync + 'static) -> Person {
    let answers = answers.iter().map(ToString::to_string).collect::<Vec<_>>();
    Arc::new(move |git, question, cancel| {
        let needed =
            question.downcast_ref::<NeedsPassphrase>().unwrap_or_else(|| panic!("not a passphrase: {question:#}"));
        assert_eq!(needed.purpose, SshPurpose::Sign);
        let count = {
            let mut asked = asked.lock().unwrap();
            asked.push((needed.key_path.clone(), needed.rejected));
            asked.len()
        };
        meanwhile(count);
        match answers.get(count - 1) {
            Some(answer) => {
                git.set_signing_passphrase(&needed.key_path, Some(answer));
                true
            }
            None => {
                cancel.cancel();
                false
            }
        }
    })
}

fn rejected(asked: &Asked) -> Vec<bool> {
    asked.lock().unwrap().iter().map(|(_, rejected)| *rejected).collect()
}

/// A wrong passphrase is said and asked for again. Only ssh-keygen starts again: the hooks ran once. The next commit asks
/// again, since the passphrase went with the first.
#[test]
fn a_commit_asks_for_the_passphrase_until_it_is_right() {
    let (signing, asked) = locked("sign_ask_commit", &[WRONG, WRONG, PASSPHRASE, PASSPHRASE]);
    let ran = signing.sandbox.path("hooks ran");
    for hook in ["pre-commit", "commit-msg", "post-commit"] {
        let script = format!("#!/bin/sh\necho {hook} >> '{}'\n", ran.display());
        common::write_hook(signing.pair.native.join(".git/hooks").join(hook), script).unwrap();
    }
    signing.stage("asked.txt");
    assert!(signing.git(T0 + 9100, &["commit", "-q", "-m", "asked"]).ok());
    let git = signing.engine(T0 + 9100);
    let make = |message: &str| {
        let request = CommitRequest { message: message.into(), default_identity: None };
        commit(&git, &signing.pair.location(), &request, &Cancel::new()).expect("signed").id
    };
    assert_eq!(make("asked"), head_id(&signing.pair.git));
    let key = signing.sandbox.path("my keys").join("locked key");
    assert!(asked.lock().unwrap().iter().all(|(path, _)| *path == key), "{asked:?}");
    assert_eq!(rejected(&asked), [false, true, true]);
    assert_eq!(std::fs::read_to_string(&ran).unwrap(), "pre-commit\ncommit-msg\npost-commit\n");
    signing.nothing_left();
    // the same engine, the next operation
    signing.stage("asked again.txt");
    make("asked again");
    assert_eq!(rejected(&asked)[3..], [false], "asked again, and not told that something was wrong");
}

/// Cancel in the dialog is the Cancel of the operation: nothing has changed, and no error holds what was typed.
#[test]
fn a_cancel_at_the_passphrase_changes_nothing() {
    let (signing, asked) = locked("sign_ask_cancel", &[WRONG]);
    signing.stage("cancelled.txt");
    let d = &signing.pair.native;
    let before = snapshot(d);
    let cancel = Cancel::new();
    let error = signing.ours(T0 + 9110, "cancelled", &cancel).unwrap_err();
    assert!(is_cancelled(&error) && cancel.is_cancelled(), "{error:#}");
    assert!(!format!("{error:#} {error:?}").contains(WRONG));
    assert_eq!(rejected(&asked), [false, true]);
    assert_eq!((snapshot(d), signing.objects()), (before, Vec::new()));
    signing.nothing_left();
}

/// While the person is asked nothing is locked, and what they stage meanwhile is not committed over.
#[test]
fn a_change_made_while_the_person_is_asked_stops_the_commit() {
    let (mut signing, asked) = locked("sign_ask_changed", &[PASSPHRASE]);
    let d = signing.pair.native.clone();
    signing.stage("first.txt");
    let head = head_id(&d);
    signing.person = Some(person(asked.clone(), &[PASSPHRASE], {
        let d = d.clone();
        move |_| {
            write(&d, "later.txt", "later\n");
            git_ok(&d, &["add", "later.txt"]);
        }
    }));
    let error = signing.ours(T0 + 9120, "changed", &Cancel::new()).unwrap_err().to_string();
    assert!(error.contains("The staged files have changed"), "{error}");
    assert_eq!((head_id(&d), rejected(&asked)), (head, vec![false]));
    assert_eq!(signing.objects(), Vec::<String>::new());
}

/// A squash signs three commits here and asks once.
#[test]
fn a_squash_asks_for_the_passphrase_once() {
    let (signing, asked) = locked("sign_ask_squash", &[WRONG, PASSPHRASE]);
    for_a_squash(&signing);
    let d = &signing.pair.native;
    squash(&signing.engine(T0 + 9500), d, None, &Cancel::new()).expect("the squash");
    assert_eq!(rejected(&asked), [false, true]);
    for id in git_ok(d, &["rev-list", "-3", "HEAD"]).lines() {
        assert!(git_try(d, &["verify-commit", id]).ok(), "{id}");
    }
    signing.nothing_left();
}

/// A cancelled one has changed nothing.
#[test]
fn a_squash_cancelled_at_the_passphrase_changes_nothing() {
    let (signing, asked) = locked("sign_ask_squash_cancel", &[]);
    for_a_squash(&signing);
    let d = &signing.pair.native;
    let before = snapshot(d);
    let error = squash(&signing.engine(T0 + 9500), d, None, &Cancel::new()).unwrap_err();
    assert!(is_cancelled(&error), "{error:#}");
    assert_eq!((snapshot(d), rejected(&asked)), (before, vec![false]));
}

/// The merge that Git makes, after a wrong passphrase. A cancelled one is in progress, as after any Cancel.
#[test]
fn a_merge_asks_for_the_passphrase() {
    let (signing, asked) = locked("sign_ask_merge", &[WRONG, PASSPHRASE]);
    for_picks(&signing, false);
    assert!(signing.git(T0 + 6700, &MERGE).ok());
    signing.merge(T0 + 6700, &Cancel::new()).expect("our merge");
    // (their settings name different key files)
    assert_eq!(head_id(&signing.pair.native), head_id(&signing.pair.git));
    assert_eq!(merge_state(&signing.pair.native), merge_state(&signing.pair.git));
    assert_eq!(git_ok(&signing.pair.native, &["status", "--porcelain"]), "");
    signing.nothing_left();
    assert_eq!(rejected(&asked), [false, true]);

    let (signing, _) = locked("sign_ask_merge_cancel", &[]);
    for_picks(&signing, false);
    let error = signing.merge(T0 + 6710, &Cancel::new()).unwrap_err().to_string();
    assert!(error.contains("It was cancelled. The merged files are in place and the merge is in progress."), "{error}");
    assert_eq!(merge_state(&signing.pair.native)[4].1, "not there");
    signing.nothing_left();
}

/// Three picks, asked once. A cancelled one is in progress, and Continue asks again.
#[test]
fn picks_ask_for_the_passphrase_once() {
    let names = ["side~3", "side~1", "side"];
    let (signing, asked) = locked("sign_ask_pick", &[PASSPHRASE]);
    for_picks(&signing, false);
    let ours = signing.pick(T0 + 5700, &names, &Cancel::new()).unwrap();
    assert!(ours.stop.is_none(), "{ours:?}");
    assert_eq!(rejected(&asked), [false]);
    assert!(["HEAD", "HEAD~1", "HEAD~2"].iter().all(|revision| signing.signed(revision)));
    signing.nothing_left();

    let (mut signing, asked) = locked("sign_ask_pick_cancel", &[]);
    for_picks(&signing, false);
    let ours = signing.pick(T0 + 5710, &names, &Cancel::new()).unwrap();
    assert!(ours.stop == Some(CherryPickStop::Other) && ours.message.contains("It was cancelled"), "{ours:?}");
    // (the first of them was the question that was cancelled)
    signing.person = Some(person(asked.clone(), &["", PASSPHRASE], |_| ()));
    let ours = signing.go_on(T0 + 5720).unwrap();
    assert!(ours.stop.is_none(), "{ours:?}");
    assert_eq!(rejected(&asked), [false, false], "one for the pick, one for Continue");
    assert!(["HEAD", "HEAD~1", "HEAD~2"].iter().all(|revision| signing.signed(revision)));
}

/// The person's own `SSH_ASKPASS` is asked, not the application.
#[test]
fn the_persons_own_helper_comes_first() {
    let (mut signing, asked) = locked("sign_ask_own", &[]);
    let ask = signing.sandbox.path("ask");
    common::write_hook(&ask, format!("#!/bin/sh\necho '{PASSPHRASE}'\n")).unwrap();
    signing.set("SSH_ASKPASS", &ask.display().to_string());
    signing.set("SSH_ASKPASS_REQUIRE", "force");
    signing.stage("own.txt");
    signing.ours(T0 + 9130, "own", &Cancel::new()).expect("signed");
    assert_eq!(rejected(&asked), Vec::<bool>::new());
}

/// Any other question of the program (the PIN of a security key; here from a stand-in) comes in its own words.
#[test]
fn another_question_is_asked_in_the_programs_words() {
    let (mut signing, _) = locked("sign_ask_pin", &[]);
    let program = signing.sandbox.path("with a pin");
    let script = format!(
        "#!/bin/sh\npin=$(\"$SSH_ASKPASS\" 'Enter PIN for ED25519-SK key /k: ')\n[ \"$pin\" = 1234 ] || exit 1\n\
         shift 6\nexec ssh-keygen -Y sign -n git -f '{}' \"$@\"\n",
        signing.key()
    );
    common::write_hook(&program, script).unwrap();
    signing.config("gpg.ssh.program", &program.display().to_string());
    signing.person = Some(Arc::new(|git, question, _| {
        let question = question.downcast_ref::<SshQuestion>().expect("another question");
        assert_eq!(question.text.trim(), "Enter PIN for ED25519-SK key /k:");
        git.answer_ssh_question_with(question, "1234");
        true
    }));
    signing.stage("pin.txt");
    signing.ours(T0 + 9140, "pin", &Cancel::new()).expect("signed");
    assert!(signing.signed("HEAD"));
}
