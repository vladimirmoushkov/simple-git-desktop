//! R3: text from a server that is not UTF-8. git2 turned reference names, symbolic reference targets and the reasons of a
//! push refusal into `&str` with `unwrap()`, inside callbacks libgit2 runs on its own threads, so one such name ended the
//! app. `third_party/git2` no longer panics. The fixture server is Git's own `http-backend` with same-length byte
//! substitutions in every response (`http_backend_server.py --rewrite-hex`), so every length field stays right.
//! Same rules as `native_g2.rs`: gated by `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, every engine call under `no_launch`.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, count_launches, init, run_git, serial};
use sgd_core::{Cancel, Git};
use std::path::{Path, PathBuf};

macro_rules! gated {
    () => {
        if !harness::enabled() {
            println!("SKIPPED: set {} = 1 to run the transport tests", harness::GATE);
            return;
        }
        let _serial = serial();
    };
}

fn engine() -> Git {
    init();
    harness::git(harness::engine_variables())
}

fn no_launch<T>(body: impl FnOnce() -> T) -> T {
    let attempts = Git::cli_attempts_total();
    let (value, launched) = count_launches(body);
    assert_eq!(launched, 0, "the engine started a process");
    assert_eq!(Git::cli_attempts_total(), attempts, "the engine tried the command line");
    value
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `--rewrite-hex` arguments that turn the ASCII name `from` into `to` (the same number of bytes).
fn rewrite(from: &[u8], to: &[u8]) -> [String; 2] {
    assert_eq!(from.len(), to.len());
    ["--rewrite-hex".to_string(), format!("{}:{}", hex(from), hex(to))]
}

/// A bare repository whose branches are `trunk1` (HEAD) and `feature`, on a server that shows them as `trunk\xe9` and
/// `featu\xe9e`.
struct Served {
    _server: harness::Server,
    port: u16,
    bare: PathBuf,
}

fn serve(name: &str, scratch: &Scratch, extra: &[String]) -> Served {
    let mut args: Vec<String> = Vec::new();
    args.extend(rewrite(b"trunk1", b"trunk\xe9"));
    args.extend(rewrite(b"feature", b"featu\xe9e"));
    args.extend(extra.iter().cloned());
    let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
    let server = harness::backend(name, &borrowed);
    let bare = server.bare(name);
    let seed = scratch.work(&format!("seed-{name}"));
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main:trunk1", "main:feature"]);
    run_git(&bare, &["symbolic-ref", "HEAD", "refs/heads/trunk1"]);
    let port = server.port;
    Served { _server: server, port, bare }
}

/// A server whose default branch is `main` and which also has a branch the server shows as `featu\xe9e`.
fn serve_one_bad_branch(name: &str, scratch: &Scratch) -> Served {
    let args = rewrite(b"feature", b"featu\xe9e");
    let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
    let server = harness::backend(name, &borrowed);
    let bare = server.bare(name);
    let seed = scratch.work(&format!("seed-{name}"));
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main:main", "main:feature"]);
    run_git(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let port = server.port;
    Served { _server: server, port, bare }
}

fn address(served: &Served, name: &str) -> String {
    format!("http://127.0.0.1:{}/{name}.git", served.port)
}

fn remote_of(work: &Path, url: &str) {
    run_git(work, &["remote", "add", "origin", url]);
}

/// The names of `RemoteHead` and its symbolic target, read by "Test connection": a name that is not UTF-8 ended the app
/// (`RemoteHead::name`, `symref_target`).
#[test]
fn a_reference_name_that_is_not_utf8_does_not_end_test_connection() {
    gated!();
    let scratch = Scratch::new("r3_check");
    let served = serve("r3-check", &scratch, &[]);
    let git = engine();
    let work = scratch.work("work");
    remote_of(&work, &address(&served, "r3-check"));
    let location = git.open(&work).unwrap();
    let outcome = no_launch(|| git.check_remote(&location, "origin", &Cancel::new(), None));
    assert!(outcome.is_ok(), "{:#}", outcome.unwrap_err());
}

/// A fetch of such a server: no crash. The reference with a name that is not text is left out and named in the notice
/// with replacement characters; the ordinary branch of the same server is fetched.
#[test]
fn a_fetch_from_a_server_with_non_utf8_branch_names_leaves_those_out_and_says_so() {
    gated!();
    let scratch = Scratch::new("r3_fetch");
    let served = serve("r3-fetch", &scratch, &[]);
    run_git(&served.bare, &["branch", "plain", "feature"]);
    let git = engine();
    let work = scratch.work("work");
    remote_of(&work, &address(&served, "r3-fetch"));
    let location = git.open(&work).unwrap();
    let details = std::sync::Mutex::new(Vec::new());
    let progress = |report: sgd_core::Progress| {
        if let Some(detail) = report.detail {
            details.lock().unwrap().push(detail);
        }
    };
    // the lines the operation's result carries: what the app shows beside "Fetch completed"
    let said = no_launch(|| git.fetch_noticing(&location, Some(&progress), &Cancel::new(), None)).unwrap();
    let said = said.join("\n");
    assert!(said.contains("2 references were not fetched") && said.contains("refs/heads/featu\u{fffd}e"), "{said}");
    assert_eq!(
        run_git(&work, &["for-each-ref", "--format=%(refname)", "refs/remotes"]),
        "refs/remotes/origin/plain",
        "only the reference whose name is text is written"
    );
    let notices = details.into_inner().unwrap().join("\n");
    assert!(notices.contains("2 references were not fetched"), "{notices}");
    assert!(notices.contains("refs/heads/featu\u{fffd}e") && notices.contains("refs/heads/trunk\u{fffd}"), "{notices}");
    run_git(&work, &["fsck", "--no-dangling"]);
}

/// A clone follows HEAD's symbolic target, which is not UTF-8 here: no crash, the references that are not text are left out
/// and no half-made folder is left behind (the default branch itself is the one left out: `..._checks_nothing_out` below).
#[test]
fn a_clone_from_a_server_with_a_non_utf8_head_target_goes_on() {
    gated!();
    let scratch = Scratch::new("r3_clone");
    let served = serve("r3-clone", &scratch, &[]);
    let git = engine();
    let target = scratch.path("clone");
    no_launch(|| git.clone_repository(&address(&served, "r3-clone"), &target, &Cancel::new(), None))
        .unwrap_or_else(|error| panic!("the clone failed: {error:#}"));
    run_git(&target, &["fsck", "--no-dangling"]);
    assert!(leftovers(&target).is_empty(), "{:?}", leftovers(&target));
}

/// A push the server refuses with a reason that is not UTF-8 (`pre-receive hook declined` as the server prints it):
/// the refusal is always shown, with the replacement character where the byte was.
#[test]
fn a_push_refusal_that_is_not_utf8_is_always_shown() {
    gated!();
    let scratch = Scratch::new("r3_push");
    let args = rewrite(b"hook declined", b"hook decl\xe9ned");
    let server = harness::backend("r3-push", &[args[0].as_str(), args[1].as_str()]);
    let bare = server.bare("r3-push");
    let seed = scratch.work("seed");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    harness::write_hook(&bare, "pre-receive", "#!/bin/sh\nexit 1\n");
    let git = engine();
    let target = scratch.path("clone");
    let url = format!("http://127.0.0.1:{}/r3-push.git", server.port);
    let location = no_launch(|| git.clone_repository(&url, &target, &Cancel::new(), None)).unwrap();
    harness::commit(&target, "pushed.txt", "p\n", "to push");
    run_git(&target, &["branch", "--set-upstream-to=origin/main"]);
    let error = no_launch(|| git.push(&location, "main", None, None)).unwrap_err();
    let text = format!("{error:#}");
    assert!(text.contains("remote rejected"), "{text}");
    assert!(text.contains("decl\u{fffd}ned"), "the reason is not shown with a replacement character: {text}");
    assert_eq!(
        run_git(&bare, &["rev-parse", "main"]),
        run_git(&seed, &["rev-parse", "main"]),
        "the refused push changed the server"
    );
}

/// R3 (b): a clone of a server with one branch whose name is not text. Git's own clone succeeds; ours failed with libgit2's
/// "invalid path for filesystem" and the name of its private staging folder. Now the branch is left out, the clone works,
/// the notice names the branch, and nothing shows the staging folder.
#[test]
fn a_clone_leaves_out_a_branch_whose_name_is_not_text_and_says_so() {
    gated!();
    let scratch = Scratch::new("r3_clone_branch");
    let served = serve_one_bad_branch("r3-clone-branch", &scratch);
    let git = engine();
    let target = scratch.path("clone");
    let (location, notes) = no_launch(|| {
        git.clone_repository_noticing(&address(&served, "r3-clone-branch"), &target, None, &Cancel::new(), None)
    })
    .unwrap_or_else(|error| panic!("the clone failed: {error:#}"));
    let _ = location;
    assert_eq!(run_git(&target, &["symbolic-ref", "--short", "HEAD"]), "main");
    // `refs/remotes/origin/HEAD` is there as in Git's clone
    assert_eq!(
        run_git(&target, &["for-each-ref", "--format=%(refname)", "refs/remotes"]),
        "refs/remotes/origin/HEAD\nrefs/remotes/origin/main"
    );
    let text = notes.join("\n");
    assert!(text.contains("1 reference was not fetched") && text.contains("refs/heads/featu\u{fffd}e"), "{text}");
    assert!(!text.contains(".sgd-"), "{text}");
    assert!(
        target.join("README.md").exists() || std::fs::read_dir(&target).unwrap().count() > 1,
        "nothing checked out"
    );
    run_git(&target, &["fsck", "--no-dangling"]);
    assert!(leftovers(&target).is_empty(), "{:?}", leftovers(&target));
}

/// The default branch itself is not text: it cannot be written, so it is left out like any other, the clone is made and
/// the notice says that no branch is checked out. Neither message shows the staging folder.
#[test]
fn a_clone_whose_default_branch_is_not_text_says_so_and_checks_nothing_out() {
    gated!();
    let scratch = Scratch::new("r3_clone_head");
    let served = serve("r3-clone-head", &scratch, &[]);
    let git = engine();
    let target = scratch.path("clone");
    let outcome = no_launch(|| {
        git.clone_repository_noticing(&address(&served, "r3-clone-head"), &target, None, &Cancel::new(), None)
    });
    let (_, notes) = outcome.unwrap_or_else(|error| panic!("the clone failed: {error:#}"));
    let text = notes.join("\n");
    assert!(text.contains("not fetched") && text.contains("trunk\u{fffd}"), "{text}");
    assert!(!text.contains(".sgd-"), "{text}");
    assert!(leftovers(&target).is_empty());
}

/// The names beside `target` that are the clone's private staging folders.
fn leftovers(target: &Path) -> Vec<String> {
    let parent = target.parent().unwrap();
    std::fs::read_dir(parent)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| name.starts_with(".sgd-"))
        .collect()
}

const CHILD: &str = "SGD_NONUTF8_CHECKOUT_CHILD";

/// R3 (c): a tree with a file name that is not UTF-8. git2's `bytes2path` (Windows) panicked on such a path, in the
/// checkout callbacks, which ends the process; it no longer does (`third_party/git2/PATCHED.md`). libgit2 stats the file
/// before any callback sees its name and refuses, so the panic cannot be reached by a clone: what is checked is that the
/// clone ends with an error that names the file (no staging folder in it), in a child process of this binary so that a
/// crash would fail this test instead of ending the binary.
#[test]
fn a_clone_of_a_tree_with_a_file_name_that_is_not_text_does_not_end_the_program() {
    gated!();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "the_checkout_of_a_file_name_that_is_not_text", "--nocapture", "--test-threads=1"])
        .env(CHILD, "1")
        .output()
        .expect("start the child");
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "the child ended with {:?}\n{text}", output.status.code());
    assert!(text.contains("checkout probe done"), "the child did not get to its end\n{text}");
}

/// The child of the test above: the clone ends with an error that names the file, or succeeds; it does not abort.
#[test]
fn the_checkout_of_a_file_name_that_is_not_text() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let scratch = Scratch::new("r3_file");
    let server = harness::backend("r3-file", &[]);
    let bare = server.bare("r3-file");
    {
        let repo = git2::Repository::open_bare(&bare).unwrap();
        let blob = repo.blob(b"content\n").unwrap();
        let mut builder = repo.treebuilder(None).unwrap();
        builder.insert("ok.txt", blob, 0o100644).unwrap();
        builder.insert(&b"bad\xe9.txt"[..], blob, 0o100644).unwrap();
        let tree = repo.find_tree(builder.write().unwrap()).unwrap();
        let signature = git2::Signature::now("Ann", "ann@example.com").unwrap();
        repo.commit(Some("refs/heads/main"), &signature, &signature, "two files", &tree, &[]).unwrap();
        repo.set_head("refs/heads/main").unwrap();
    }
    let git = engine();
    let target = scratch.path("clone");
    let outcome =
        git.clone_repository(&format!("http://127.0.0.1:{}/r3-file.git", server.port), &target, &Cancel::new(), None);
    match &outcome {
        Ok(_) => println!("the clone worked"),
        Err(error) => {
            let text = format!("{error:#}");
            println!("the clone failed: {text}");
            assert!(text.contains("bad"), "the message does not name the file: {text}");
            assert!(!text.contains(".sgd-"), "{text}");
        }
    }
    println!("checkout probe done");
}

/// A server with a branch whose name is not text and a tag on a commit no branch reaches (NEW 2 of the fourth recheck): the
/// clone has `refs/remotes/origin/HEAD` and that tag, and downloads the pack once (it was downloaded twice: the first
/// try, libgit2's clone, failed after the transfer, and the fallback fetched again; and the tag was missing).
#[test]
fn a_clone_by_the_fetch_route_has_origin_head_and_every_tag_and_downloads_once() {
    gated!();
    let scratch = Scratch::new("r3_clone_tags");
    let args = rewrite(b"feature", b"featu\xe9e");
    let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
    let server = harness::backend("r3-clone-tags", &borrowed);
    let bare = server.bare("r3-clone-tags");
    let seed = scratch.work("seed");
    run_git(&seed, &["checkout", "--quiet", "--detach"]);
    harness::commit(&seed, "lonely.txt", "only a tag reaches this\n", "lonely");
    run_git(&seed, &["tag", "lonely"]);
    run_git(&seed, &["tag", "-a", "-m", "annotated", "noted"]);
    run_git(&seed, &["checkout", "--quiet", "main"]);
    run_git(
        &seed,
        &[
            "push",
            "--quiet",
            bare.to_str().unwrap(),
            "main:main",
            "main:feature",
            "refs/tags/lonely",
            "refs/tags/noted",
        ],
    );
    run_git(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let git = engine();
    let target = scratch.path("clone");
    let address = format!("http://127.0.0.1:{}/r3-clone-tags.git", server.port);
    let (_, notes) = no_launch(|| git.clone_repository_noticing(&address, &target, None, &Cancel::new(), None))
        .unwrap_or_else(|error| panic!("the clone failed: {error:#}"));
    assert!(notes.join("\n").contains("refs/heads/featu\u{fffd}e"), "{notes:?}");
    assert_eq!(run_git(&target, &["symbolic-ref", "refs/remotes/origin/HEAD"]), "refs/remotes/origin/main");
    assert_eq!(
        run_git(&target, &["tag", "--list"]).lines().collect::<Vec<_>>(),
        ["lonely", "noted"],
        "a tag is missing"
    );
    assert_eq!(run_git(&target, &["rev-parse", "lonely"]), run_git(&seed, &["rev-parse", "lonely"]));
    run_git(&target, &["fsck", "--no-dangling"]);
    let posts =
        server.header_log().iter().filter(|line| line.starts_with("POST ") && line.contains("git-upload-pack")).count();
    assert_eq!(posts, 1, "the pack was asked for {posts} times: {:?}", server.header_log());
}
