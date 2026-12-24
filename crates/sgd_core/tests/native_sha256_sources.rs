//! A SHA-256 repository as the source of a clone, a fetch and a pull: a folder, and Git's own server on 127.0.0.1. Git
//! exchanges nothing between the two object formats, except that a clone takes the format of its source. A refusal is one
//! sentence, and nothing is changed or left behind.

mod common;
#[path = "common/formats.rs"]
mod formats;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git, Progress};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

const SIGN_IN: &str = "Y2Fyb2w6Zm9ybWF0LXNlY3JldC1mb3ItdGVzdHM=";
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

fn serve(root: &Path, options: &[&str]) -> Server {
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
        .args(options)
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

/// What a clone is, apart from the bytes of its packs: the configuration in its order, HEAD, the references, the lines of
/// the reflogs without the time, the index, the files, and the names in `.git`.
fn shape(clone: &Path) -> Vec<String> {
    let git = |args: &[&str]| run(clone, args);
    let folder = clone.join(".git");
    let mut kept = names(&folder);
    // (where Git leaves its templates and the engine an object folder's own files is the same for each format)
    kept.retain(|name| !["branches", "description", "hooks", "info", "packed-refs"].contains(&name.as_str()));
    let logs = if folder.join("logs").exists() {
        git(&["log", "-g", "--all", "--format=%gD %H %gs", "--date=format:"])
    } else {
        "none".to_string()
    };
    // (libgit2 writes the lines of `[core]` in an order of its own, for each format)
    let mut config: Vec<String> = git(&["config", "--local", "--list"]).lines().map(String::from).collect();
    let core = config.iter().take_while(|line| line.starts_with("core.")).count();
    config[..core].sort();
    vec![
        config.join("\n"),
        git(&["rev-parse", "--show-object-format"]),
        std::fs::read_to_string(folder.join("HEAD")).unwrap(),
        git(&["for-each-ref", "--format=%(refname) %(objectname) %(symref)"]),
        logs,
        git(&["ls-files", "--stage"]),
        git(&["status", "--porcelain"]),
        kept.join(" "),
        names(clone).join(" "),
    ]
}

/// Clones `source` with Git and with the engine, below `place`, and compares.
fn clone_as_git(git: &Git, place: &Path, source: &str, options: &[&str]) {
    let (theirs, ours) = (place.join("theirs"), place.join("ours"));
    for folder in [&theirs, &ours] {
        let _ = std::fs::remove_dir_all(folder);
    }
    run(place, &[options, &["clone", "--quiet", source, "theirs"]].concat());
    git.clone_repository(source, &ours, &Cancel::new(), None).unwrap_or_else(|error| panic!("{source}: {error:#}"));
    assert_eq!(shape(&ours), shape(&theirs), "{source}");
    run(&ours, &["fsck", "--strict"]);
    let mut left = names(place);
    left.retain(|name| !["ours", "theirs"].contains(&name.as_str()));
    assert!(left.is_empty(), "{source}: {left:?}");
}

#[test]
fn a_clone_of_a_folder_has_the_format_of_the_folder() {
    let sandbox = Sandbox::new("sources_folder");
    let git = common::native([]);
    let source = repository(&sandbox, "source", "sha256");
    run(&source, &["tag", "-a", "-m", "one", "v1"]);
    run(&source, &["branch", "topic/größe"]);
    run(&source, &["worktree", "add", "--quiet", "--detach", &text(&sandbox.path(&["linked ü"]))]);
    run(&sandbox.root, &["clone", "--quiet", "--bare", &text(&source), "bare.git"]);
    run(&sandbox.root, &["clone", "--quiet", "--separate-git-dir=apart", &text(&source), "separate"]);
    repository(&sandbox, "plain", "sha1");
    for format in ["sha1", "sha256"] {
        run(&sandbox.root, &["init", "--quiet", &format!("--object-format={format}"), &format!("empty-{format}")]);
    }
    let place = sandbox.path(&["place"]);
    std::fs::create_dir_all(&place).unwrap();
    for name in ["source", "bare.git", "separate", "linked ü", "source/.git", "plain", "empty-sha256", "empty-sha1"] {
        clone_as_git(&git, &place, &text(&sandbox.root.join(name)), &[]);
    }
    clone_as_git(&git, &place, &format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, text(&source)), &[]);

    // one whose format cannot be read fails, and leaves nothing
    std::fs::write(source.join(".git").join("config"), "[broken\n").unwrap();
    git.clone_repository(&text(&source), &place.join("new"), &Cancel::new(), None).unwrap_err();
    assert_eq!(names(&place), ["ours", "theirs"]);
}

/// The lines of one of the server's logs since the last call.
fn taken(log: &Path, suffix: &str) -> Vec<String> {
    let file = PathBuf::from(format!("{}{suffix}", text(log)));
    let lines = std::fs::read_to_string(&file).unwrap_or_default().lines().map(String::from).collect();
    let _ = std::fs::remove_file(&file);
    lines
}

/// The format comes with the server's first answer. The clone goes on with the same connection and the same sign-in: the
/// requests are those of a clone with SHA-1 names.
#[test]
fn a_clone_from_a_server_has_the_format_of_the_server() {
    let sandbox = Sandbox::new("sources_server");
    let log = sandbox.path(&["log"]);
    for (name, format) in [("sha256", "sha256"), ("sha1", "sha1")] {
        let source = repository(&sandbox, &format!("source-{name}"), format);
        run(&sandbox.root, &["clone", "--quiet", "--bare", &text(&source), &format!("served/{name}.git")]);
        let empty = format!("served/empty-{name}.git");
        run(&sandbox.root, &["init", "--quiet", "--bare", &format!("--object-format={format}"), &empty]);
    }
    let served = sandbox.root.join("served");
    let server = serve(&served, &["--log", &text(&log)]);
    let address = format!("http://127.0.0.1:{}", server.port);
    let git = common::native([]);
    git.set_session_credential(&address, USER, PASSWORD);
    let place = sandbox.path(&["place"]);
    std::fs::create_dir_all(&place).unwrap();
    let sign_in = format!("http.extraHeader=Authorization: Basic {SIGN_IN}");
    let mut asked = Vec::new();
    for name in ["sha256", "sha1", "empty-sha256", "empty-sha1"] {
        clone_as_git(&git, &place, &format!("{address}/{name}.git"), &["-c", &sign_in]);
        // the engine alone, counted
        taken(&log, "");
        taken(&log, ".connections");
        let copy = place.join("ours");
        std::fs::remove_dir_all(&copy).unwrap();
        git.clone_repository(&format!("{address}/{name}.git"), &copy, &Cancel::new(), None).unwrap();
        let requests: Vec<String> = taken(&log, "").iter().map(|line| line.replace(name, "NAME")).collect();
        let connections = taken(&log, ".connections").len();
        assert_eq!(connections, 1, "{name}: {requests:?}");
        assert!(requests.iter().filter(|line| line.starts_with("GET")).count() <= 2, "{name}: {requests:?}");
        assert!(requests.iter().filter(|line| line.ends_with(" 401 anon")).count() <= 1, "{name}: {requests:?}");
        assert_eq!(requests.iter().any(|line| line.starts_with("POST")), !name.starts_with("empty"), "{requests:?}");
        asked.push(requests);
    }
    assert_eq!(asked[0], asked[1], "with SHA-256 names and with SHA-1 names");
    assert_eq!(asked[2], asked[3], "empty, with SHA-256 names and with SHA-1 names");

    // a clone that fails or is cancelled once the format is known leaves nothing
    for folder in ["ours", "theirs"] {
        std::fs::remove_dir_all(place.join(folder)).unwrap();
    }
    std::fs::create_dir_all(place.join("empty")).unwrap();
    let nothing_left = |what: &str| {
        assert!(taken(&log, "").iter().any(|line| line.starts_with("POST")), "{what}: it ended before the format");
        assert_eq!(names(&place), ["empty"], "{what}");
        assert!(names(&place.join("empty")).is_empty(), "{what}");
    };
    taken(&log, "");
    for target in ["new", "empty"] {
        let cancel = Cancel::new();
        let progress = |progress: Progress| {
            if progress.phase == "Receiving objects" {
                cancel.cancel();
            }
        };
        let source = format!("{address}/sha256.git");
        let answer = git.clone_repository_noticing(&source, &place.join(target), Some(&progress), &cancel, None);
        assert!(cancel.is_cancelled() && answer.is_err());
        nothing_left("cancelled");
    }
    let blob = run(&served.join("sha256.git"), &["rev-parse", "main:a.txt"]);
    let object = served.join("sha256.git").join("objects").join(&blob[..2]).join(blob[2..].trim());
    std::fs::remove_file(object).unwrap();
    for target in ["new", "empty"] {
        let source = format!("{address}/sha256.git");
        let error = git.clone_repository(&source, &place.join(target), &Cancel::new(), None).unwrap_err().to_string();
        assert!(!error.contains(PASSWORD), "{error}");
        nothing_left("failed");
    }
}

/// A server from before Git had two formats names none: that is SHA-1.
#[test]
fn a_server_that_names_no_format_has_sha1() {
    let sandbox = Sandbox::new("sources_no_format");
    let source = repository(&sandbox, "source", "sha1");
    run(&sandbox.root, &["clone", "--quiet", "--bare", &text(&source), "served/team.git"]);
    let hex = |text: &str| text.bytes().map(|byte| format!("{byte:02x}")).collect::<String>();
    let hidden = format!("{}:{}", hex("object-format="), hex("object-nothing"));
    let server = serve(&sandbox.root.join("served"), &["--rewrite-hex", &hidden]);
    let address = format!("http://127.0.0.1:{}", server.port);
    let git = common::native([]);
    git.set_session_credential(&address, USER, PASSWORD);
    let place = sandbox.path(&["place"]);
    std::fs::create_dir_all(&place).unwrap();
    let sign_in = format!("http.extraHeader=Authorization: Basic {SIGN_IN}");
    clone_as_git(&git, &place, &format!("{address}/team.git"), &["-c", &sign_in]);
}

/// git2's `set_empty_object_format`: a repository with an object or a reference stays as it is.
#[test]
fn only_an_empty_repository_takes_another_format() {
    use git2::{ObjectFormat, Repository, RepositoryInitOptions};
    let sandbox = Sandbox::new("sources_empty_only");
    let make = |name: &str, format| {
        Repository::init_opts(sandbox.path(&[name]), RepositoryInitOptions::new().object_format(format)).unwrap()
    };
    let refused = |what: &str, repo: &Repository, format| {
        let (before, was) = (formats::snapshot(repo.path()), repo.object_format());
        repo.set_empty_object_format(format).expect_err(what);
        assert_eq!(repo.object_format(), was, "{what}");
        assert!(formats::snapshot(repo.path()) == before, "{what}: something changed");
    };
    let object = make("object", ObjectFormat::Sha1);
    let blob = object.blob(b"one").unwrap();
    refused("an object and no reference", &object, ObjectFormat::Sha256);
    let reference = make("reference", ObjectFormat::Sha1);
    reference.reference_symbolic("refs/remotes/origin/HEAD", "refs/remotes/origin/main", false, "").unwrap();
    refused("a reference and no object", &reference, ObjectFormat::Sha256);
    object.reference("refs/tags/one", blob, false, "").unwrap();
    refused("both", &object, ObjectFormat::Sha256);
    refused("back to SHA-1", &make("back", ObjectFormat::Sha256), ObjectFormat::Sha1);

    let empty = make("empty", ObjectFormat::Sha1);
    empty.set_empty_object_format(ObjectFormat::Sha1).unwrap();
    assert!(!std::fs::read_to_string(empty.path().join("config")).unwrap().contains("extensions"));
    empty.set_empty_object_format(ObjectFormat::Sha256).unwrap();
    let id = empty.blob(b"one").unwrap().to_string();
    assert_eq!(run(empty.workdir().unwrap(), &["cat-file", "-p", &id]), "one");
    assert_eq!(Repository::open(empty.path()).unwrap().object_format(), ObjectFormat::Sha256);
}

#[test]
fn a_repository_with_sha256_names_is_no_submodule_of_one_with_sha1_names() {
    let sandbox = Sandbox::new("sources_submodule");
    let git = common::native([]);
    let source = repository(&sandbox, "source", "sha256");
    run(&sandbox.root, &["clone", "--quiet", "--bare", &text(&source), "served/team.git"]);
    let server = serve(&sandbox.root.join("served"), &[]);
    let address = format!("http://127.0.0.1:{}", server.port);
    git.set_session_credential(&address, USER, PASSWORD);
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
    let place = sandbox.path(&["place"]);
    std::fs::create_dir_all(&place).unwrap();
    let missing = format!("{address}/missing.git");
    let error = git.clone_repository(&missing, &place.join("new"), &Cancel::new(), None).unwrap_err().to_string();
    assert!(!error.contains("SHA-256"), "{error}");
    assert!(names(&place).is_empty());
}

/// Git refuses the same transfers ("mismatched algorithms").
#[test]
fn repositories_of_the_two_formats_exchange_nothing() {
    for (here, there) in [("sha1", "sha256"), ("sha256", "sha1")] {
        nothing_is_exchanged(here, there);
    }
}

fn nothing_is_exchanged(here: &str, there: &str) {
    let digits = there.trim_start_matches("sha");
    let refusal = format!("The remote repository uses SHA-{digits} object names");
    let sandbox = Sandbox::new(&format!("sources_fetch_{here}"));
    let source = repository(&sandbox, "source", there);
    run(&sandbox.root, &["clone", "--quiet", "--bare", &text(&source), "served/team.git"]);
    let served = sandbox.root.join("served").join("team.git");
    run(&served, &["config", "http.receivepack", "true"]);
    let server = serve(&sandbox.root.join("served"), &[]);
    let checkout = repository(&sandbox, "checkout", here);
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
                assert!(error.contains(&refusal), "{name}: {error}");
            } else if name == "push" && address.starts_with("http") {
                assert!(error.contains(&refusal) && error.contains("can't push"), "{error}");
            } else {
                assert!(error.to_lowercase().replace('-', "").contains(there), "{name}: {error}");
            }
            let after = formats::snapshot(&sandbox.root);
            assert!(before == after, "{name} changed something");
        }
    }
}
