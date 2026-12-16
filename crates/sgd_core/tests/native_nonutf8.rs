//! R3: text from a server that is not UTF-8. git2 turned reference names, symbolic reference targets and the reasons of a
//! push refusal into `&str` with `unwrap()`, inside callbacks libgit2 runs on its own threads, so one such name ended the
//! app. `third_party/git2` no longer panics. The fixture server is Git's own `http-backend` with same-length byte
//! substitutions in every response (`http_backend_server.py --rewrite-hex`), so every length field stays right.
//! Same rules as `native_g2.rs`: gated by `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, every engine call under `no_launch`.
#![cfg(windows)]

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
    Git::native(harness::engine_variables())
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
    no_launch(|| git.fetch_with_progress(&location, Some(&progress), &Cancel::new(), None)).unwrap();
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

/// A clone follows HEAD's symbolic target, which is not UTF-8 here: no crash, and no half-made folder.
#[test]
fn a_clone_from_a_server_with_a_non_utf8_head_target_goes_on() {
    gated!();
    let scratch = Scratch::new("r3_clone");
    let served = serve("r3-clone", &scratch, &[]);
    let git = engine();
    let target = scratch.path("clone");
    let outcome = no_launch(|| git.clone_repository(&address(&served, "r3-clone"), &target, &Cancel::new(), None));
    match outcome {
        Ok(_) => {
            run_git(&target, &["fsck", "--no-dangling"]);
        }
        Err(error) => {
            assert!(!format!("{error:#}").is_empty());
            assert!(!target.exists(), "a half-made clone is left behind");
        }
    }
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
    std::fs::write(bare.join("hooks").join("pre-receive"), "#!/bin/sh\nexit 1\n").unwrap();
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
