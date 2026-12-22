//! Mirror rules: a `url.<base>.insteadOf` whose result matches its own pattern again. Git applies a rule once, so the
//! mirror is what it contacts; libgit2 would apply it a second time to an address it is given. Twins against the command
//! Git on folders and on a smart-HTTP server on 127.0.0.1. No name is looked up and no other server is contacted:
//! `host.invalid` only ever appears as a path below the loopback address.

mod common;

use common::{Sandbox, run, run_with};
use sgd_core::{Cancel, Git};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// The one global configuration of this binary, written before the first engine (libgit2's search paths are
/// process-wide), and the folders its rules name.
struct Rules {
    file: PathBuf,
    /// `url.<fetch>/mirror/.insteadOf = <fetch>/`
    fetch: PathBuf,
    /// `url.<push>/mirror/.pushInsteadOf = <push>/`
    push: PathBuf,
    /// `url.http://127.0.0.1:<port>/.insteadOf = http://`, the server's folder and its request log
    port: u16,
    served: PathBuf,
    log: PathBuf,
}

const USER: &str = "carol";
const PASSWORD: &str = "mirror-secret-for-tests";

/// The server, stopped with the process (its standard input closes).
static SERVER: OnceLock<std::sync::Mutex<Child>> = OnceLock::new();

fn rules() -> &'static Rules {
    static RULES: OnceLock<Rules> = OnceLock::new();
    RULES.get_or_init(|| {
        common::git_executable(); // the shared test environment is in place first
        let sandbox = Sandbox::new("mirror_rules_global");
        let root = sandbox.root.parent().expect("the test root").join(format!("mirror-{}", std::process::id()));
        let (fetch, push, served) = (root.join("fetch"), root.join("push"), root.join("served"));
        for folder in [&fetch.join("mirror"), &push.join("mirror"), &served] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let log = root.join("requests.log");
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/native_transport/http_backend_server.py");
        let python = std::env::var("SGD_TEST_PYTHON")
            .unwrap_or_else(|_| if cfg!(windows) { "python".into() } else { "python3".into() });
        let mut server = Command::new(python)
            .arg("-I")
            .arg(script)
            .arg("--git")
            .arg(common::git_executable())
            .args(["--user", USER, "--password", PASSWORD])
            .arg("--root")
            .arg(&served)
            .arg("--log")
            .arg(&log)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("the HTTP server (needs Python 3)");
        let mut line = String::new();
        BufReader::new(server.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let port: u16 = line.trim().strip_prefix("READY ").and_then(|port| port.parse().ok()).expect("the port");
        let _ = SERVER.set(std::sync::Mutex::new(server));
        let file = root.join("mirror.gitconfig");
        let (f, p) = (url(&fetch), url(&push));
        std::fs::write(
            &file,
            format!(
                "[url \"{f}/mirror/\"]\n\tinsteadOf = {f}/\n[url \"{p}/mirror/\"]\n\tpushInsteadOf = {p}/\n\
                 [url \"http://127.0.0.1:{port}/\"]\n\tinsteadOf = http://\n[protocol \"file\"]\n\tallow = always\n"
            ),
        )
        .unwrap();
        Rules { file, fetch, push, port, served, log }
    })
}

fn native() -> Git {
    let file = text(&rules().file);
    common::native(vec![("GIT_CONFIG_GLOBAL".to_string(), file)])
}

/// The command Git with the same global file.
fn git(directory: &Path, args: &[&str]) -> String {
    let file = text(&rules().file);
    run_with(&[("GIT_CONFIG_GLOBAL", file.as_str())], directory, args)
}

/// A bare repository at `target` whose `main` has one commit holding `name`; returns the commit.
fn bare(sandbox: &Sandbox, target: &Path, name: &str) -> String {
    let start = sandbox.init(&format!("start-{name}"));
    sandbox.write(&start, "a.txt", &format!("{name}\n"));
    sandbox.commit(&start, name);
    run(&sandbox.root, &["clone", "--quiet", "--bare", &text(&start), &text(target)]);
    run(&start, &["rev-parse", "HEAD"]).trim().to_string()
}

/// Adds a commit to `main` of the bare repository `target`.
fn advance(sandbox: &Sandbox, target: &Path, folder: &str) -> String {
    let work = sandbox.path(&[folder]);
    run(&sandbox.root, &["clone", "--quiet", &text(target), &text(&work)]);
    sandbox.write(&work, "b.txt", &format!("{folder}\n"));
    sandbox.commit(&work, folder);
    run(&work, &["push", "--quiet", "origin", "main"]);
    run(&work, &["rev-parse", "HEAD"]).trim().to_string()
}

fn refs(repository: &Path) -> String {
    run(repository, &["for-each-ref"])
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// A rule's folder as an address. (`git clone` applies no rule to a plain path where nothing is.)
fn url(folder: &Path) -> String {
    let path = text(folder);
    if path.starts_with('/') { format!("file://{path}") } else { format!("file:///{path}") }
}

/// A case's own repository name below a rule's folder: the address as the settings write it, and the mirror's folder.
fn place(root: &Path, name: &str) -> (String, PathBuf) {
    (format!("{}/{name}", url(root)), root.join("mirror").join(name))
}

#[test]
fn clone_fetch_and_test_connection_reach_the_mirror_git_reaches() {
    let built_in = native();
    let sandbox = Sandbox::new("mirror_fetch");
    let (written, mirror) = place(&rules().fetch, "fetch.git");
    bare(&sandbox, &mirror, "one");
    let (theirs, ours) = (sandbox.path(&["theirs"]), sandbox.path(&["ours"]));
    git(&sandbox.root, &["clone", "--quiet", &written, &text(&theirs)]);
    built_in.clone_repository(&written, &ours, &Cancel::new(), None).unwrap();
    assert_eq!(refs(&ours), refs(&theirs));
    for side in [&theirs, &ours] {
        assert_eq!(run(side, &["config", "--local", "remote.origin.url"]).trim(), written);
    }

    let next = advance(&sandbox, &mirror, "next");
    git(&theirs, &["fetch", "--quiet", "origin"]);
    let location = built_in.open(&ours).unwrap();
    built_in.check_remote(&location, "origin", &Cancel::new(), None).unwrap();
    built_in.check_remote(&location, &written, &Cancel::new(), None).unwrap();
    built_in.fetch(&location, &Cancel::new(), None).unwrap();
    assert_eq!(refs(&ours), refs(&theirs));
    assert_eq!(run(&ours, &["rev-parse", "origin/main"]).trim(), next);
    assert_eq!(read(&ours.join(".git/FETCH_HEAD")), read(&theirs.join(".git/FETCH_HEAD")));
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
}

#[test]
fn a_push_reaches_the_mirror_of_an_insteadof_and_of_a_pushinsteadof_rule() {
    let built_in = native();
    for (rule, root) in [("insteadof", &rules().fetch), ("pushinsteadof", &rules().push)] {
        let sandbox = Sandbox::new("mirror_push");
        let mut found = Vec::new();
        for side in ["theirs", "ours"] {
            let (written, mirror) = place(root, &format!("{rule}-{side}.git"));
            let start = bare(&sandbox, &mirror, &format!("{rule}-{side}"));
            // a pushInsteadOf rule fetches from the address as written
            if rule == "pushinsteadof" {
                let plain = root.join(format!("{rule}-{side}.git"));
                run(&sandbox.root, &["clone", "--quiet", "--bare", &text(&mirror), &text(&plain)]);
            }
            let work = sandbox.path(&[side]);
            git(&sandbox.root, &["clone", "--quiet", &written, &text(&work)]);
            sandbox.write(&work, "c.txt", "c\n");
            let commit = sandbox.commit(&work, "pushed");
            if side == "theirs" {
                git(&work, &["push", "--quiet", "origin", "main"]);
            } else {
                built_in.push(&built_in.open(&work).unwrap(), "main", None, None).unwrap();
            }
            let at = |repository: &Path| run(repository, &["rev-parse", "main"]).trim().to_string();
            let plain = root.join(format!("{rule}-{side}.git"));
            let untouched = if rule == "pushinsteadof" { at(&plain) == start } else { true };
            found.push((at(&mirror) == commit, untouched, run(&work, &["rev-parse", "origin/main"]).trim() == commit));
        }
        assert_eq!(found, [(true, true, true), (true, true, true)], "{rule}");
    }
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
}

#[test]
fn submodules_are_cloned_and_updated_from_the_mirror() {
    let built_in = native();
    let sandbox = Sandbox::new("mirror_submodule");
    let (written, mirror) = place(&rules().fetch, "lib.git");
    bare(&sandbox, &mirror, "lib");
    let outer = sandbox.init("outer");
    sandbox.write(&outer, "o.txt", "o\n");
    sandbox.commit(&outer, "outer");
    git(&outer, &["submodule", "add", "--quiet", &written, "lib"]);
    sandbox.commit(&outer, "the submodule");
    let (theirs, ours) = (sandbox.path(&["theirs"]), sandbox.path(&["ours"]));
    for side in [&theirs, &ours] {
        run(&sandbox.root, &["clone", "--quiet", &text(&outer), &text(side)]);
    }
    let same = |what: &str| {
        for args in [&["rev-parse", "HEAD"][..], &["config", "--local", "remote.origin.url"], &["for-each-ref"]] {
            assert_eq!(run(&ours.join("lib"), args), run(&theirs.join("lib"), args), "{what}: {args:?}");
        }
    };
    git(&theirs, &["submodule", "update", "--quiet", "--init", "--", "lib"]);
    let location = built_in.open(&ours).unwrap();
    built_in.initialize_submodules(&location, &["lib".to_string()], None, &Cancel::new()).unwrap();
    same("clone");

    // a commit the submodule does not have yet: update fetches it
    let next = advance(&sandbox, &mirror, "next");
    for side in [&theirs, &ours] {
        run(side, &["update-index", "--cacheinfo", &format!("160000,{next},lib")]);
    }
    git(&theirs, &["submodule", "update", "--quiet", "--", "lib"]);
    built_in.check_out_recorded_submodules(&location, &["lib".to_string()], None, &Cancel::new()).unwrap();
    assert_eq!(run(&ours.join("lib"), &["rev-parse", "HEAD"]).trim(), next);
    same("update");

    // and `submodule add`
    let added = sandbox.init("adds");
    sandbox.write(&added, "o.txt", "o\n");
    sandbox.commit(&added, "outer");
    built_in.add_submodule(&built_in.open(&added).unwrap(), &written, "lib", None, None, &Cancel::new()).unwrap();
    assert_eq!(run(&added.join("lib"), &["rev-parse", "HEAD"]).trim(), next);
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
}

/// The sign-in, `http.<url>.*` and the proxy are looked up for the address contacted, never for the one written.
#[test]
fn over_http_the_settings_and_the_sign_in_are_those_of_the_address_contacted() {
    let built_in = native();
    let rules = rules();
    let sandbox = Sandbox::new("mirror_http");
    let served = rules.served.join("host.invalid").join("team.git");
    bare(&sandbox, &served, "served");
    run(&served, &["config", "http.receivepack", "true"]);
    let written = "http://host.invalid/team.git";
    let contacted = format!("http://127.0.0.1:{}", rules.port);
    built_in.set_session_credential(&contacted, USER, PASSWORD);
    // the oracle signs in with a header of its own
    let header = "http.extraHeader=Authorization: Basic Y2Fyb2w6bWlycm9yLXNlY3JldC1mb3ItdGVzdHM=";
    let requests = |from: usize| {
        read(&rules.log).lines().skip(from).filter(|line| line.contains(" 200 ")).map(String::from).collect::<Vec<_>>()
    };

    let (theirs, ours) = (sandbox.path(&["theirs"]), sandbox.path(&["ours"]));
    git(&sandbox.root, &["-c", header, "clone", "--quiet", written, &text(&theirs)]);
    built_in.clone_repository(written, &ours, &Cancel::new(), None).unwrap();
    assert_eq!(run(&ours, &["rev-parse", "HEAD"]), run(&theirs, &["rev-parse", "HEAD"]));
    assert_eq!(run(&ours, &["config", "--local", "remote.origin.url"]).trim(), written);

    // a proxy and headers set for the written address are not for this connection: a proxy nobody listens at
    for side in [&theirs, &ours] {
        run(side, &["config", "http.http://host.invalid/.proxy", "http://127.0.0.1:9"]);
        run(side, &["config", "http.http://host.invalid/.extraHeader", "Authorization: Basic d3Jvbmc6d3Jvbmc="]);
    }
    let before = read(&rules.log).lines().count();
    sandbox.write(&ours, "c.txt", "c\n");
    let commit = sandbox.commit(&ours, "pushed");
    let location = built_in.open(&ours).unwrap();
    built_in.check_remote(&location, "origin", &Cancel::new(), None).unwrap();
    built_in.fetch(&location, &Cancel::new(), None).unwrap();
    built_in.push(&location, "main", None, None).unwrap();
    assert_eq!(run(&served, &["rev-parse", "main"]).trim(), commit);
    git(&theirs, &["-c", header, "fetch", "--quiet", "origin"]);
    let asked = requests(before);
    assert!(!asked.is_empty() && asked.iter().all(|line| line.contains("/host.invalid/team.git/")), "{asked:?}");

    // a proxy set for the address contacted is the one used: nothing reaches the server
    run(&ours, &["config", &format!("http.{contacted}/.proxy"), "http://127.0.0.1:9"]);
    let before = read(&rules.log).lines().count();
    let refused = built_in.fetch(&location, &Cancel::new(), None);
    assert!(refused.is_err() && requests(before).is_empty(), "{refused:?}");
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
}
