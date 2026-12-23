//! A SHA-256 repository as the source of a clone, a fetch and a pull: a folder, and Git's own server on 127.0.0.1. Git
//! exchanges nothing between the two object formats. The refusal is one sentence, and nothing is changed or left behind.

mod common;
#[path = "common/formats.rs"]
mod formats;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

const REFUSAL: &str = "The remote repository uses SHA-256 object names.";
const USER: &str = "carol";
const PASSWORD: &str = "format-secret-for-tests";

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Git's `http-backend` for the repositories below a folder; it stops when its standard input closes.
struct Server {
    process: Child,
    port: u16,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn serve(root: &Path) -> Server {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/native_transport/http_backend_server.py");
    let python = std::env::var("SGD_TEST_PYTHON")
        .unwrap_or_else(|_| if cfg!(windows) { "python".into() } else { "python3".into() });
    let mut process = Command::new(python)
        .arg("-I")
        .arg(script)
        .arg("--git")
        .arg(common::git_executable())
        .args(["--user", USER, "--password", PASSWORD])
        .arg("--root")
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("the HTTP server (needs Python 3)");
    let mut line = String::new();
    BufReader::new(process.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let port = line.trim().strip_prefix("READY ").and_then(|port| port.parse().ok()).expect("the port");
    Server { process, port }
}

/// A repository with one commit on main.
fn repository(sandbox: &Sandbox, name: &str, format: &str) -> PathBuf {
    let path = sandbox.path(&[name]);
    std::fs::create_dir_all(&path).unwrap();
    run(&path, &["init", "--quiet", "--initial-branch=main", &format!("--object-format={format}")]);
    sandbox.write(&path, "a.txt", "a\n");
    sandbox.commit(&path, "Start");
    path
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> =
        std::fs::read_dir(folder).unwrap().map(|entry| text(Path::new(&entry.unwrap().file_name()))).collect();
    names.sort();
    names
}

/// Clones into a folder that is not there and into an empty one; both are as they were afterwards.
fn clone_is_refused(git: &Git, place: &Path, source: &str) {
    let (new, empty) = (place.join("new"), place.join("empty"));
    std::fs::create_dir_all(&empty).unwrap();
    for target in [&new, &empty] {
        let error = git.clone_repository(source, target, &Cancel::new(), None).expect_err(source).to_string();
        assert!(error.contains(REFUSAL) && !error.contains(PASSWORD), "{source}: {error}");
        assert_eq!(names(place), ["empty"], "{source}");
        assert!(names(&empty).is_empty(), "{source}: {:?}", names(&empty));
    }
}

#[test]
fn a_clone_of_a_sha256_folder_is_refused_before_anything_is_made() {
    let sandbox = Sandbox::new("sources_folder");
    let git = common::native([]);
    let source = repository(&sandbox, "source", "sha256");
    run(&source, &["worktree", "add", "--quiet", "--detach", &text(&sandbox.path(&["linked ü"]))]);
    run(&sandbox.root, &["clone", "--quiet", "--bare", &text(&source), "bare.git"]);
    run(&sandbox.root, &["clone", "--quiet", "--separate-git-dir=apart", &text(&source), "separate"]);
    let place = sandbox.path(&["place"]);
    std::fs::create_dir_all(&place).unwrap();
    for name in ["source", "linked ü", "bare.git", "separate", "source/.git"] {
        clone_is_refused(&git, &place, &text(&sandbox.root.join(name)));
        clone_is_refused(&git, &place, &format!("../{name}"));
        // no staging folder was tried: there is no folder to put it in
        let nowhere = sandbox.path(&["no", "folder"]);
        let error = git.clone_repository(&text(&sandbox.root.join(name)), &nowhere, &Cancel::new(), None).unwrap_err();
        assert!(error.to_string().contains(REFUSAL), "{name}: {error}");
        assert!(!sandbox.root.join("no").exists());
    }
    clone_is_refused(&git, &place, &format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, text(&source)));

    // a SHA-1 source is cloned, and one whose format cannot be read fails in its own words
    let plain = repository(&sandbox, "plain", "sha1");
    git.clone_repository(&text(&plain), &sandbox.path(&["copy"]), &Cancel::new(), None).unwrap();
    std::fs::write(source.join(".git").join("config"), "[broken\n").unwrap();
    let error = git.clone_repository(&text(&source), &place.join("new"), &Cancel::new(), None).unwrap_err();
    assert!(!error.to_string().contains(REFUSAL), "{error}");
    assert_eq!(names(&place), ["empty"]);
}

#[test]
fn a_clone_from_a_server_with_sha256_leaves_nothing() {
    let sandbox = Sandbox::new("sources_server");
    let git = common::native([]);
    let source = repository(&sandbox, "source", "sha256");
    run(&sandbox.root, &["clone", "--quiet", "--bare", &text(&source), "served/team.git"]);
    let server = serve(&sandbox.root.join("served"));
    let address = format!("http://127.0.0.1:{}", server.port);
    git.set_session_credential(&address, USER, PASSWORD);
    let place = sandbox.path(&["place"]);
    std::fs::create_dir_all(&place).unwrap();
    clone_is_refused(&git, &place, &format!("{address}/team.git"));

    // as a submodule of a SHA-1 repository: refused by name, and its clone is taken back
    let checkout = repository(&sandbox, "checkout", "sha1");
    let location = git.open(&checkout).unwrap();
    let before = formats::snapshot(&checkout);
    let error = git
        .add_submodule(&location, &format!("{address}/team.git"), "library", None, None, &Cancel::new())
        .unwrap_err()
        .to_string();
    assert!(error.contains("SHA-256") && !error.contains(PASSWORD), "{error}");
    let after = formats::snapshot(&checkout);
    // (a folder's own time changes: the submodule's clone was in `.git` for a moment)
    let kept = |taken: &std::collections::BTreeMap<PathBuf, (std::time::SystemTime, Option<Vec<u8>>)>,
                file: &PathBuf| {
        taken.get(file).map(|(time, bytes)| (bytes.is_some().then_some(*time), bytes.clone()))
    };
    let changed: Vec<_> = after.keys().chain(before.keys()).filter(|f| kept(&after, f) != kept(&before, f)).collect();
    assert!(changed.is_empty(), "{changed:?}");

    // any other failure keeps its words
    let error = git
        .clone_repository(&format!("{address}/missing.git"), &place.join("new"), &Cancel::new(), None)
        .unwrap_err()
        .to_string();
    assert!(!error.contains(REFUSAL), "{error}");
    assert_eq!(names(&place), ["empty"]);
}

/// Git refuses the same transfers ("mismatched algorithms").
#[test]
fn a_sha1_repository_takes_nothing_from_a_sha256_remote_and_gives_it_nothing() {
    let sandbox = Sandbox::new("sources_fetch");
    let source = repository(&sandbox, "source", "sha256");
    run(&sandbox.root, &["clone", "--quiet", "--bare", &text(&source), "served/team.git"]);
    let served = sandbox.root.join("served").join("team.git");
    run(&served, &["config", "http.receivepack", "true"]);
    let server = serve(&sandbox.root.join("served"));
    let checkout = repository(&sandbox, "checkout", "sha1");
    let earlier = run(&checkout, &["rev-parse", "HEAD"]);
    run(&checkout, &["remote", "add", "origin", &text(&served)]);
    run(&checkout, &["config", "branch.main.remote", "origin"]);
    run(&checkout, &["config", "branch.main.merge", "refs/heads/main"]);
    run(&checkout, &["update-ref", "refs/remotes/origin/main", earlier.trim()]);
    let fetched = format!("{}\t\tbranch 'main' of earlier\n", earlier.trim());
    std::fs::write(checkout.join(".git").join("FETCH_HEAD"), fetched).unwrap();
    let with_a_password = format!("http://{USER}:{PASSWORD}@127.0.0.1:{}/team.git", server.port);
    for address in [text(&served), with_a_password] {
        run(&checkout, &["remote", "set-url", "origin", &address]);
        for args in [["fetch", "origin"].as_slice(), &["push", "origin", "main"]] {
            // no helper and no prompt: after a sign-in from the address Git hands it to the helpers, and macOS's
            // keychain helper waits for a person who is not there
            let mut git = common::command();
            git.args(["-c", "credential.helper="]).args(args).current_dir(&checkout);
            let theirs = git.env("GIT_TERMINAL_PROMPT", "0").env("GCM_INTERACTIVE", "never").output().unwrap();
            assert!(!theirs.status.success(), "Git took {args:?}");
        }
        std::fs::write(
            checkout.join(".git").join("FETCH_HEAD"),
            format!("{}\t\tbranch 'main' of earlier\n", earlier.trim()),
        )
        .unwrap();
        let git = common::native([]);
        let location = git.open(&checkout).unwrap();
        let before = formats::snapshot(&sandbox.root);
        for (name, answer) in [
            ("fetch", git.fetch(&location, &Cancel::new(), None)),
            ("pull", git.pull(&location, None)),
            ("check_remote", git.check_remote(&location, "origin", &Cancel::new(), None)),
            ("push", git.push(&location, "main", None, None)),
        ] {
            let error = answer.expect_err(name).to_string();
            assert!(!error.contains(PASSWORD), "{name}: {error}");
            if matches!(name, "fetch" | "pull") {
                assert!(error.contains(REFUSAL), "{name}: {error}");
            } else if name == "push" && address.starts_with("http") {
                assert!(error.contains(REFUSAL.trim_end_matches('.')) && error.contains("can't push"), "{error}");
            } else {
                assert!(error.to_lowercase().replace('-', "").contains("sha256"), "{name}: {error}");
            }
            let after = formats::snapshot(&sandbox.root);
            assert!(before == after, "{name} changed something");
        }
    }
}
