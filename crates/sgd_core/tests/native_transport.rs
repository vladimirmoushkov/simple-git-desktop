//! The built-in network engine (`Git::native`) over real transports: libgit2's own HTTP, HTTPS (WinHTTP on Windows,
//! SecureTransport on macOS, OpenSSL on Linux) and SSH (libssh2), against disposable servers on 127.0.0.1 and the
//! installed Git as the oracle. Every operation of the engine runs inside `no_launch`: it must start no process (Windows
//! job-object count).
//!
//! The servers are the harness side (`native_transport/*.py`: Git's `http-backend` behind a small HTTP server with
//! optional TLS and Basic authentication, a paramiko SSH server, a logging proxy). They listen on 127.0.0.1 only and end
//! with this test binary. Nothing here touches the owner's Git configuration, credential stores, SSH keys, agent or
//! known_hosts: HOME and libgit2's search paths point into a private temporary folder, `SSH_AUTH_SOCK` is removed, sign-ins
//! come from a fake `CredentialStore`, and the test CAs are never added to any store (a test either trusts a certificate
//! through `Git::trust_certificate` or shows that it is refused).
//!
//! Opt-in: set `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1` (needs Python 3 with paramiko, OpenSSH's ssh-keygen, openssl and
//! Git); without it every test prints a skip and returns. Run it on its own:
//! `cargo test -p sgd_core --test native_transport`.
//!
//! The launch counter of the harness is a job object on Windows, reads `/proc` on Linux and watches for forks on macOS
//! (`harness.rs`). The SSH tests need paramiko, and the ones with an SSH agent are for Windows (the test agent speaks over a
//! named pipe).
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

#[path = "native_transport/harness.rs"]
mod harness;

use base64::Engine as _;
use harness::{PASSPHRASE, PASSWORD, Scratch, USER, commit, commit_bulk, count_launches, init, run_git, serial};
use sgd_core::{
    Cancel, CredentialStore, Git, GitAuthentication, GitAuthenticationKind, Progress, RemoteRewrite, SignInReason,
    StoredCredential, host_key_changed, is_cancelled, needs_passphrase, needs_sign_in, network_refused,
    unknown_host_key, untrusted_certificate,
};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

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

/// Runs the engine's `body`: no process may start meanwhile.
fn no_launch<T>(body: impl FnOnce() -> T) -> T {
    let (value, launched) = count_launches(body);
    assert_eq!(launched, 0, "the engine started a process");
    value
}

fn refs(dir: &Path) -> String {
    run_git(dir, &["for-each-ref", "--format=%(refname) %(objectname)"])
}

fn rev(dir: &Path, name: &str) -> String {
    run_git(dir, &["rev-parse", name])
}

fn packs(dir: &Path) -> Vec<String> {
    let pack = if dir.join(".git").exists() {
        dir.join(".git").join("objects").join("pack")
    } else {
        dir.join("objects").join("pack")
    };
    let mut names: Vec<String> = std::fs::read_dir(pack)
        .map(|entries| entries.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect())
        .unwrap_or_default();
    names.sort();
    names
}

/// A bare repository on `server` holding `main` with two commits and a tag; returns (bare path, seed checkout).
fn seeded(server: &harness::Server, scratch: &Scratch, name: &str) -> (PathBuf, PathBuf) {
    let bare = server.bare(name);
    let seed = scratch.work(&format!("seed-{name}"));
    commit(&seed, "b.txt", "b\n", "two");
    run_git(&seed, &["tag", "-a", "-m", "release", "v1"]);
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main", "--tags"]);
    (bare, seed)
}

fn url(server: &harness::Server, scheme: &str, host: &str, name: &str) -> String {
    format!("{scheme}://{host}:{}/{name}.git", server.port)
}

#[derive(Debug, Default)]
struct FakeStore {
    entries: Mutex<Vec<(String, StoredCredential)>>,
    asked: Mutex<Vec<String>>,
}

impl FakeStore {
    fn with(service: &str, username: &str, secret: &str) -> Arc<FakeStore> {
        let store = FakeStore::default();
        store.entries.lock().unwrap().push((
            service.to_string(),
            StoredCredential { username: username.to_string(), secret: secret.to_string() },
        ));
        Arc::new(store)
    }
}

impl CredentialStore for FakeStore {
    fn find(&self, service: &str) -> Result<Option<StoredCredential>, String> {
        self.asked.lock().unwrap().push(service.to_string());
        Ok(self.entries.lock().unwrap().iter().find(|(known, _)| known == service).map(|(_, c)| c.clone()))
    }

    fn names(&self, prefix: &str) -> Result<Vec<(String, String)>, String> {
        let entries = self.entries.lock().unwrap();
        let fitting = entries.iter().filter(|(known, _)| known.starts_with(prefix));
        Ok(fitting.map(|(known, c)| (known.clone(), c.username.clone())).collect())
    }

    fn read(&self, service: &str, username: &str) -> Result<Option<StoredCredential>, String> {
        let entries = self.entries.lock().unwrap();
        Ok(entries.iter().find(|(known, c)| known == service && c.username == username).map(|(_, c)| c.clone()))
    }
}

fn authorised_requests(server: &harness::Server) -> usize {
    server.log_lines().iter().filter(|line| line.ends_with(" 401 auth")).count()
}

// ---- HTTP ---------------------------------------------------------------------------------------------------------

/// The counter is not trusted unseen: a program that has ended by the time it is read is counted, and nothing is not.
#[test]
fn the_launch_counter_sees_a_start() {
    gated!();
    let git = &init().git;
    let ((), started) = count_launches(|| {
        let status = std::process::Command::new(git).arg("--version").stdout(std::process::Stdio::null()).status();
        assert!(status.unwrap().success());
    });
    assert!(started > 0, "the counter did not see a program that was started");
    assert_eq!(count_launches(|| ()).1, 0, "the counter counts without a start");
}

#[test]
fn http_clone_fetch_and_push_start_no_process_and_match_git() {
    gated!();
    let scratch = Scratch::new("http_basics");
    let servers = &init().servers;
    let (bare, seed) = seeded(&servers.http, &scratch, "a");
    let address = url(&servers.http, "http", "127.0.0.1", "a");
    let git = engine();

    let clone = scratch.path("clone");
    let oracle = scratch.path("oracle");
    run_git(&scratch.dir, &["clone", "--quiet", &address, oracle.to_str().unwrap()]);
    let seen = Cell::new(false);
    let progress = |report: Progress| {
        if report.phase == "Receiving objects" {
            seen.set(true);
        }
    };
    let location =
        no_launch(|| git.clone_repository_with_progress(&address, &clone, Some(&progress), &Cancel::new(), None))
            .unwrap();
    assert!(seen.get(), "no transfer progress");
    assert_eq!(refs(&clone), refs(&oracle));
    assert_eq!(run_git(&clone, &["remote", "get-url", "origin"]), address);

    // the remote moves (tag, branch, commit); fetch gives what Git gives
    commit(&seed, "c.txt", "c\n", "three");
    run_git(&seed, &["tag", "-a", "-m", "next", "v2"]);
    run_git(&seed, &["branch", "topic"]);
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main", "topic", "--tags"]);
    run_git(&oracle, &["fetch", "--quiet", "--atomic"]);
    no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap();
    assert_eq!(refs(&clone), refs(&oracle));

    // push a fast-forward and a new branch, with the upstream set
    run_git(&clone, &["switch", "--quiet", "-c", "feature"]);
    commit(&clone, "d.txt", "d\n", "four");
    no_launch(|| git.push(&location, "feature", Some("origin"), None)).unwrap();
    assert_eq!(rev(&bare, "feature"), rev(&clone, "feature"));
    assert_eq!(run_git(&clone, &["config", "branch.feature.remote"]), "origin");
    assert_eq!(rev(&clone, "origin/feature"), rev(&clone, "feature"));

    // a second push of a non-fast-forward is refused and changes nothing
    run_git(&clone, &["reset", "--quiet", "--hard", "HEAD~1"]);
    commit(&clone, "e.txt", "e\n", "other four");
    let before = refs(&bare);
    let error = no_launch(|| git.push(&location, "feature", None, None)).unwrap_err();
    assert!(error.to_string().contains("non-fast-forward"), "{error}");
    assert_eq!(refs(&bare), before);
}

/// The requests that ask what a repository holds (the header log has no query: count around a push only).
fn listings(server: &harness::Server, name: &str) -> usize {
    let start = format!("GET /{name}.git/info/refs ");
    server.header_log().iter().filter(|line| line.starts_with(&start)).count()
}

/// The list the tags are chosen from is read on the connection the push then uses, with all that a push sends: here a
/// sign-in that is only a header of the person's own.
#[test]
fn http_push_with_follow_tags_asks_for_the_list_once_with_the_persons_headers() {
    gated!();
    let scratch = Scratch::new("http_follow_tags");
    let servers = &init().servers;
    let (bare, _) = seeded(&servers.http_auth, &scratch, "follow");
    let address = url(&servers.http_auth, "http", "127.0.0.1", "follow");
    let git = engine();
    let service = format!("http://127.0.0.1:{}", servers.http_auth.port);
    git.set_credential_store(FakeStore::with(&service, USER, PASSWORD));
    let clone = scratch.path("clone");
    let location = no_launch(|| git.clone_repository(&address, &clone, &Cancel::new(), None)).unwrap();
    // no saved sign-in from here on
    let git = engine();
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("{USER}:{PASSWORD}"));
    run_git(&clone, &["config", "http.extraHeader", &format!("Authorization: Basic {basic}")]);
    run_git(&clone, &["config", "push.followTags", "true"]);
    commit(&clone, "f.txt", "f\n", "followed");
    run_git(&clone, &["tag", "-a", "-m", "followed", "followed"]);
    run_git(&clone, &["tag", "light"]);
    let before = listings(&servers.http_auth, "follow");
    no_launch(|| git.push(&location, "main", None, None)).unwrap();
    assert_eq!(listings(&servers.http_auth, "follow") - before, 1);
    assert_eq!(rev(&bare, "main"), rev(&clone, "main"));
    assert_eq!(rev(&bare, "refs/tags/followed"), rev(&clone, "refs/tags/followed"));
    assert!(!refs(&bare).contains("refs/tags/light"));
}

/// A server that takes a part of a push: the remote-tracking branch moves as Git moves it, and the error says what went.
#[test]
fn http_a_push_the_server_takes_only_partly_is_left_and_told_as_it_is() {
    gated!();
    let scratch = Scratch::new("http_follow_tags_partly");
    let servers = &init().servers;
    for (refused, said) in [("refs/tags/*", "main was pushed."), ("refs/heads/*", "1 tag was pushed: followed.")] {
        let side = |name: &str| {
            let name = format!("{name}-{}", refused.split('/').nth(1).unwrap());
            let (bare, _) = seeded(&servers.http, &scratch, &name);
            let work = scratch.path(&name);
            run_git(&scratch.dir, &["clone", "--quiet", &url(&servers.http, "http", "127.0.0.1", &name), &name]);
            run_git(&work, &["config", "push.followTags", "true"]);
            commit(&work, "f.txt", "f\n", "followed");
            run_git(&work, &["tag", "-a", "-m", "followed", "followed"]);
            harness::write_hook(&bare, "update", &format!("#!/bin/sh\ncase \"$1\" in {refused}) exit 1 ;; esac\n"));
            (bare, work)
        };
        let (their_bare, theirs) = side("theirs");
        let (our_bare, ours) = side("ours");
        let output = harness::oracle_command(&theirs).args(["push", "origin", "main"]).output().unwrap();
        assert!(!output.status.success(), "{refused}: Git's push succeeded");
        let git = engine();
        let location = git.open(&ours).unwrap();
        let error = no_launch(|| git.push(&location, "main", None, None)).unwrap_err();
        assert!(format!("{error:#}").contains(said), "{refused}: {error:#}");
        let state = |bare: &Path, work: &Path| {
            (
                rev(bare, "main") == rev(work, "main"),
                rev(work, "refs/remotes/origin/main") == rev(work, "main"),
                refs(bare).contains("refs/tags/followed"),
            )
        };
        assert_eq!(state(&our_bare, &ours), state(&their_bare, &theirs), "{refused}");
    }
}

/// Over SSH too: one start of receive-pack for the list and the push.
#[test]
fn ssh_push_with_follow_tags_runs_receive_pack_once() {
    gated!();
    if !reset_ssh() {
        return;
    }
    let scratch = Scratch::new("ssh_follow_tags");
    let server = &init().servers.ssh_ed25519;
    let (bare, _) = seeded(server, &scratch, "follow");
    let address = ssh_address(server, "follow");
    let keys = &init().servers.keys;
    let profile = key_profile(&keys.ed25519);
    let git = engine();
    let target = scratch.path("clone");
    let error = no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), Some(&profile))).unwrap_err();
    git.trust_host_key(unknown_host_key(&error).unwrap()).unwrap();
    let location = no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), Some(&profile))).unwrap();
    run_git(&target, &["config", "push.followTags", "true"]);
    commit(&target, "s.txt", "s\n", "over ssh");
    run_git(&target, &["tag", "-a", "-m", "followed", "followed"]);
    let runs = || server.log_lines().iter().filter(|line| line.starts_with("exec git-receive-pack")).count();
    let before = runs();
    no_launch(|| git.push(&location, "main", None, Some(&profiles(&keys.ed25519)))).unwrap();
    assert_eq!(runs() - before, 1);
    assert_eq!(rev(&bare, "refs/tags/followed"), rev(&target, "refs/tags/followed"));
}

#[test]
fn http_follows_a_relative_redirect_of_the_first_request() {
    gated!();
    let scratch = Scratch::new("http_redirect");
    let servers = &init().servers;
    let (_, _) = seeded(&servers.http_redirect, &scratch, "a");
    let git = engine();
    let clone = scratch.path("clone");
    let address = format!("http://127.0.0.1:{}/moved/a.git", servers.http_redirect.port);
    let location = no_launch(|| git.clone_repository(&address, &clone, &Cancel::new(), None)).unwrap();
    assert!(clone.join("b.txt").is_file());
    let log = servers.http_redirect.log_lines().join("\n");
    assert!(log.contains("/moved/a.git/info/refs"), "{log}");
    assert!(log.contains("301 -> /a.git/info/refs"), "the redirect was not relative: {log}");
    no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap();
}

#[test]
fn a_rejected_saved_password_is_not_sent_again_in_the_session_and_stays_saved() {
    gated!();
    let scratch = Scratch::new("http_rejected");
    let servers = &init().servers;
    let (_bare, _) = seeded(&servers.http_auth, &scratch, "a");
    let address = url(&servers.http_auth, "http", "127.0.0.1", "a");
    let service = format!("http://127.0.0.1:{}", servers.http_auth.port);
    let store = FakeStore::with(&service, USER, "not-the-password");
    let git = engine();
    git.set_credential_store(store.clone());
    let target = scratch.path("clone");
    let before = authorised_requests(&servers.http_auth);
    let error = no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), None)).unwrap_err();
    assert_eq!(needs_sign_in(&error).map(|n| n.reason), Some(SignInReason::Rejected), "{error:#}");
    let first = authorised_requests(&servers.http_auth) - before;
    assert!((1..=2).contains(&first), "{first} requests carried the wrong password");

    // the same session again: the password the server refused is not sent again, and it is still saved
    let error = no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), None)).unwrap_err();
    assert!(needs_sign_in(&error).is_some(), "{error:#}");
    assert_eq!(authorised_requests(&servers.http_auth) - before, first, "the rejected password was sent again");
    assert_eq!(store.entries.lock().unwrap().len(), 1, "a rejected password is removed only when the person says so");
    assert_eq!(git.rejected_sign_ins(), vec![(service.clone(), USER.to_string())]);

    // the person lets the engine try it again: it is sent again
    git.forget_rejection(&address, USER);
    let _ = no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), None));
    assert!(authorised_requests(&servers.http_auth) - before > first, "the password was not tried after forgetting");
}

#[test]
fn http_basic_authentication_uses_the_saved_sign_in_and_asks_at_most_twice() {
    gated!();
    let scratch = Scratch::new("http_auth");
    let servers = &init().servers;
    let (bare, _) = seeded(&servers.http_auth, &scratch, "a");
    let address = url(&servers.http_auth, "http", "127.0.0.1", "a");
    let service = format!("http://127.0.0.1:{}", servers.http_auth.port);

    // nothing saved: a typed error that names the server, and nothing is created
    let git = engine();
    git.set_credential_store(Arc::new(FakeStore::default()));
    let target = scratch.path("clone");
    let error = no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), None)).unwrap_err();
    let needed = needs_sign_in(&error).unwrap_or_else(|| panic!("not a sign-in error: {error:#}"));
    assert_eq!(needed.reason, SignInReason::NothingStored);
    assert_eq!(needed.host, "127.0.0.1");
    assert!(!target.exists());

    // a wrong saved password: sent once or twice, then the typed error says it was rejected
    let before = authorised_requests(&servers.http_auth);
    let wrong = engine();
    wrong.set_credential_store(FakeStore::with(&service, USER, "not-the-password"));
    let error = no_launch(|| wrong.clone_repository(&address, &target, &Cancel::new(), None)).unwrap_err();
    assert_eq!(needs_sign_in(&error).map(|n| n.reason), Some(SignInReason::Rejected), "{error:#}");
    let attempts = authorised_requests(&servers.http_auth) - before;
    assert!((1..=2).contains(&attempts), "{attempts} rejected sign-ins were sent");
    assert!(!target.exists());

    // the right one works, for clone, fetch and push; nothing in the URL or the config carries the password
    let right = engine();
    right.set_credential_store(FakeStore::with(&service, USER, PASSWORD));
    let location = no_launch(|| right.clone_repository(&address, &target, &Cancel::new(), None)).unwrap();
    assert!(!run_git(&target, &["config", "--local", "--list"]).contains(PASSWORD));
    commit(&target, "p.txt", "p\n", "pushed");
    no_launch(|| right.push(&location, "main", None, None)).unwrap();
    assert_eq!(rev(&bare, "main"), rev(&target, "main"));
    no_launch(|| right.fetch(&location, &Cancel::new(), None)).unwrap();

    // a sign-in given for this session is tried first
    let session = engine();
    session.set_credential_store(Arc::new(FakeStore::default()));
    session.set_session_credential(&service, USER, PASSWORD);
    no_launch(|| session.fetch(&location, &Cancel::new(), None)).unwrap();
}

/// An entry whose name only ends in this server's name belongs to the server it starts with.
#[test]
fn a_saved_entry_with_a_path_is_no_sign_in_of_the_server() {
    gated!();
    let scratch = Scratch::new("http_entry_with_path");
    let servers = &init().servers;
    let (_bare, _) = seeded(&servers.http_auth, &scratch, "a");
    let address = url(&servers.http_auth, "http", "127.0.0.1", "a");
    let other = format!("http://corp.example/x@127.0.0.1:{}", servers.http_auth.port);
    let git = engine();
    git.set_credential_store(FakeStore::with(&other, USER, PASSWORD));
    let before = authorised_requests(&servers.http_auth);
    let error = no_launch(|| git.clone_repository(&address, &scratch.path("clone"), &Cancel::new(), None)).unwrap_err();
    assert_eq!(needs_sign_in(&error).map(|n| n.reason), Some(SignInReason::NothingStored), "{error:#}");
    assert_eq!(authorised_requests(&servers.http_auth), before, "a sign-in was sent");
}

/// An account name with an at sign: escaped in the address, as it is in the store (or escaped there too).
#[test]
fn an_account_with_an_at_sign_is_found() {
    gated!();
    let scratch = Scratch::new("http_at_sign");
    let user = "bob@corp.example";
    let server = harness::start_http_with(&scratch.path("server"), &["--user", user, "--password", PASSWORD]);
    let (bare, seed) = seeded(&server, &scratch, "a");
    for (number, saved_as) in ["bob@corp.example", "bob%40corp.example"].into_iter().enumerate() {
        let service = format!("http://{saved_as}@127.0.0.1:{}", server.port);
        for address in [
            format!("http://127.0.0.1:{}/a.git", server.port),
            format!("http://bob%40corp.example@127.0.0.1:{}/a.git", server.port),
        ] {
            let git = engine();
            git.set_credential_store(FakeStore::with(&service, user, PASSWORD));
            let target = scratch.path(&format!("clone-{number}-{}", usize::from(address.contains('@'))));
            let location = no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), None))
                .unwrap_or_else(|error| panic!("saved as {saved_as}, {address}: {error:#}"));
            commit(&seed, &format!("{number}-{}.txt", usize::from(address.contains('@'))), "x\n", "more");
            run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
            no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap();
            assert_eq!(rev(&target, "origin/main"), rev(&seed, "main"));
        }
    }
}

/// The GitHub accounts are the entries of github.com itself: not of a server whose name starts like it, and not of an
/// entry with a path.
#[test]
fn the_github_list_has_only_github() {
    gated!();
    let store = FakeStore::default();
    for (service, user) in [
        ("https://github.com", "ann"),
        ("https://bob@github.com", "bob"),
        ("https://github.com.other.example", "eve"),
        ("https://github.com/org/repo", "pat"),
        ("https://corp.example/x@github.com", "pat"),
    ] {
        let credential = StoredCredential { username: user.to_string(), secret: PASSWORD.to_string() };
        store.entries.lock().unwrap().push((service.to_string(), credential));
    }
    let git = engine();
    git.set_credential_store(Arc::new(store));
    assert_eq!(no_launch(|| git.list_github_accounts(&Cancel::new())).unwrap(), ["ann", "bob"]);
}

/// A 403 or a 404 is told in words that say whether a sign-in went with the request: clone, fetch and "Check
/// connection" alike.
#[test]
fn http_a_403_or_404_says_whether_a_sign_in_was_sent() {
    gated!();
    let scratch = Scratch::new("http_plain_status");
    let not_there = |host: &str| {
        format!(
            "{host} says there is no repository at this address (HTTP 404). Some servers answer this too when a \
             repository is private. Check the address."
        )
    };
    let header = base64::engine::general_purpose::STANDARD.encode(format!("{USER}:{PASSWORD}"));
    let added = " The Authorization header of http.extraHeader was sent.";
    for status in ["404", "403"] {
        for sign_in in ["none", "saved", "header"] {
            let mut options = vec!["--plain-status", status];
            // a server that asks first is one that gets a sign-in
            if sign_in == "saved" {
                options.extend(["--user", USER, "--password", PASSWORD]);
            }
            let server = harness::start_http_with(&scratch.path(&format!("server-{status}-{sign_in}")), &options);
            let address = format!("http://127.0.0.1:{}/a.git", server.port);
            // (the messages name the host, as the others of a connection do)
            let host = "127.0.0.1";
            let said = match (status, sign_in) {
                ("404", "saved") => format!(
                    "{host} says there is no repository at this address, or that {USER} may not see it (HTTP 404)."
                ),
                ("403", "saved") => format!("{host} does not let {USER} use this repository (HTTP 403)."),
                ("404", _) => not_there(host),
                _ => format!("{host} refuses access without asking for a sign-in (HTTP 403)."),
            };
            let said =
                format!("fatal: unable to access '{address}': {said}{}", if sign_in == "header" { added } else { "" });
            let work = scratch.work(&format!("work-{status}-{sign_in}"));
            run_git(&work, &["remote", "add", "origin", &address]);
            if sign_in == "header" {
                run_git(&work, &["config", "http.extraHeader", &format!("Authorization: Basic {header}")]);
            }
            let git = engine();
            git.set_credential_store(if sign_in == "saved" {
                FakeStore::with(&format!("http://127.0.0.1:{}", server.port), USER, PASSWORD)
            } else {
                Arc::new(FakeStore::default())
            });
            let location = git.open(&work).unwrap();
            let check = no_launch(|| git.check_remote(&location, "origin", &Cancel::new(), None)).unwrap_err();
            assert_eq!(check.to_string(), said, "check {status} {sign_in}");
            assert!(needs_sign_in(&check).is_none(), "{status} {sign_in}");
            let fetch = no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_err();
            assert_eq!(fetch.to_string(), said, "fetch {status} {sign_in}");
            // (a clone reads no repository's settings: the header is the server's in the person's own)
            if sign_in != "header" {
                let target = scratch.path(&format!("clone-{status}-{sign_in}"));
                let clone = no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), None)).unwrap_err();
                if sign_in == "saved" {
                    // a clone of the person's own asks for another account, and says this when they give none
                    let need = needs_sign_in(&clone).unwrap_or_else(|| panic!("clone {status}: {clone:#}"));
                    assert_eq!(need.failure.as_deref(), Some(said.as_str()), "clone {status}");
                } else {
                    assert_eq!(clone.to_string(), said, "clone {status} {sign_in}");
                }
                assert!(!target.exists());
            }
        }
    }
}

/// "Test connection" in Repository settings: the engine connects, reads the references and sends nothing else. The
/// address may be one that is not saved as a remote; sign-ins, rejections and Cancel are the ones of any operation.
#[test]
fn test_connection_reads_the_references_with_the_engine_and_sends_nothing_else() {
    gated!();
    let scratch = Scratch::new("check_remote");
    let servers = &init().servers;
    let server = &servers.http_auth;
    let (bare, _) = seeded(server, &scratch, "a");
    let address = url(server, "http", "127.0.0.1", "a");
    let service = format!("http://127.0.0.1:{}", server.port);
    let work = scratch.work("work");
    let git = engine();
    let location = git.open(&work).unwrap();
    let state = |dir: &Path| (run_git(dir, &["for-each-ref"]), run_git(dir, &["remote"]), packs(dir));
    let before_state = state(&work);

    // an address that is no saved remote; nothing stored: a typed question, and nothing was created
    git.set_credential_store(Arc::new(FakeStore::default()));
    let error = no_launch(|| git.check_remote(&location, &address, &Cancel::new(), None)).unwrap_err();
    assert_eq!(needs_sign_in(&error).map(|n| n.reason), Some(SignInReason::NothingStored), "{error:#}");

    // a wrong saved password is a rejection, not a success
    let wrong = engine();
    wrong.set_credential_store(FakeStore::with(&service, USER, "not-the-password"));
    let error = no_launch(|| wrong.check_remote(&location, &address, &Cancel::new(), None)).unwrap_err();
    assert_eq!(needs_sign_in(&error).map(|n| n.reason), Some(SignInReason::Rejected), "{error:#}");

    // the right one connects; the server saw reference advertisements only (no upload-pack request)
    let right = engine();
    right.set_credential_store(FakeStore::with(&service, USER, PASSWORD));
    let seen = server.log_lines().len();
    no_launch(|| right.check_remote(&location, &address, &Cancel::new(), None)).unwrap();
    let requests: Vec<String> = server.log_lines().into_iter().skip(seen).collect();
    assert!(!requests.is_empty());
    for line in &requests {
        assert!(line.starts_with("GET ") && line.contains("/a.git/info/refs"), "something else was sent: {requests:?}");
    }

    // a saved remote is checked by name, with its own address
    run_git(&work, &["remote", "add", "origin", &address]);
    let seen = server.log_lines().len();
    no_launch(|| right.check_remote(&location, "origin", &Cancel::new(), None)).unwrap();
    assert!(server.log_lines().iter().skip(seen).all(|line| line.starts_with("GET ")));
    run_git(&work, &["remote", "remove", "origin"]);

    // a name that is neither a remote nor an address is Git's own "not a repository"
    let error = no_launch(|| right.check_remote(&location, "nothing", &Cancel::new(), None)).unwrap_err();
    assert!(format!("{error:#}").contains("does not appear to be a git repository"), "{error:#}");

    // Cancel
    let cancel = Cancel::new();
    cancel.cancel();
    let error = no_launch(|| right.check_remote(&location, &address, &cancel, None)).unwrap_err();
    assert!(is_cancelled(&error), "{error:#}");

    // nothing was written: no reference, no remote, no pack, and the server's repository is as it was
    assert_eq!(state(&work), before_state);
    assert_eq!(rev(&bare, "main").len(), harness::id_digits());
}

#[test]
fn http_through_a_proxy_uses_the_proxy() {
    gated!();
    let scratch = Scratch::new("http_proxy");
    let servers = &init().servers;
    let (_, _) = seeded(&servers.http, &scratch, "a");
    let git = engine();
    let clone = scratch.path("clone");
    let direct = url(&servers.http, "http", "127.0.0.1", "a");
    let location = no_launch(|| git.clone_repository(&direct, &clone, &Cancel::new(), None)).unwrap();
    // `git.example.test` exists only in the proxy's map: reaching the server proves the proxy was used
    let named = url(&servers.http, "http", "git.example.test", "a");
    run_git(&clone, &["remote", "set-url", "origin", &named]);
    run_git(&clone, &["config", "http.proxy", &format!("http://127.0.0.1:{}", servers.proxy.port)]);
    let before = servers.proxy.log_lines().len();
    no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap();
    let log = servers.proxy.log_lines();
    assert!(log.len() > before && log.iter().skip(before).any(|l| l.contains("git.example.test")), "{log:?}");
}

/// Fetches through the proxy `proxy` (the clone's `http.proxy`, as typed) of a clone whose remote is `git.example.test`.
fn fetch_through(proxy_url: &str, scratch: &Scratch) -> anyhow::Result<()> {
    let servers = &init().servers;
    let (_, _) = seeded(&servers.http, scratch, "a");
    let git = engine();
    let clone = scratch.path("clone");
    let direct = url(&servers.http, "http", "127.0.0.1", "a");
    let location = no_launch(|| git.clone_repository(&direct, &clone, &Cancel::new(), None)).unwrap();
    let named = url(&servers.http, "http", "git.example.test", "a");
    run_git(&clone, &["remote", "set-url", "origin", &named]);
    run_git(&clone, &["config", "http.proxy", proxy_url]);
    no_launch(|| git.fetch(&location, &Cancel::new(), None))
}

/// A proxy that wants Negotiate or NTLM must not be answered with the Windows account the program runs as: WinHTTP's
/// automatic sign-in is off, so the proxy sees a request without any `Proxy-Authorization` and the fetch fails.
#[test]
fn a_proxy_that_asks_for_negotiate_never_gets_the_windows_account() {
    gated!();
    let scratch = Scratch::new("proxy_negotiate");
    let proxy = harness::proxy("negotiate", &["--auth", "negotiate"]);
    let outcome = fetch_through(&format!("http://127.0.0.1:{}", proxy.port), &scratch);
    let log = proxy.log_lines();
    let error = outcome.expect_err("the proxy was never signed in to");
    assert!(log.iter().any(|line| line == "REPLY 407"), "the proxy was not asked: {log:?}");
    assert!(!log.iter().any(|line| line.starts_with("AUTH ")), "a Proxy-Authorization was sent on its own: {log:?}");
    assert!(!log.iter().any(|line| line.starts_with("CONNECT") && !line.contains("git.example.test")), "{log:?}");
    let said = format!("{error:#}");
    assert!(said.contains("407") || said.to_lowercase().contains("proxy"), "{said}");
}

/// The credentials typed in the proxy's address are sent as Basic, and the fetch goes through.
#[test]
fn a_proxy_that_asks_for_basic_gets_the_sign_in_of_its_address() {
    gated!();
    let scratch = Scratch::new("proxy_basic");
    let proxy = harness::proxy("basic", &["--auth", "basic:carol:proxy-secret-for-tests"]);
    let address = format!("http://carol:proxy-secret-for-tests@127.0.0.1:{}", proxy.port);
    fetch_through(&address, &scratch).unwrap_or_else(|error| panic!("{error:#}\n{:?}", proxy.log_lines()));
    let log = proxy.log_lines();
    assert!(log.iter().any(|line| line == "AUTH Basic"), "{log:?}");
    assert!(log.iter().any(|line| line.contains("git.example.test")), "{log:?}");
    // a wrong password is refused, not retried with anything else
    let scratch = Scratch::new("proxy_basic_wrong");
    let wrong = format!("http://carol:not-the-password@127.0.0.1:{}", proxy.port);
    let before = proxy.log_lines().len();
    fetch_through(&wrong, &scratch).expect_err("a wrong proxy password is refused");
    let log = proxy.log_lines();
    assert!(
        log.iter()
            .skip(before)
            .all(|line| !line.starts_with("GET http://git.example.test/") || line.contains("info/refs")),
        "{log:?}"
    );
}

#[test]
fn a_force_with_lease_refuses_a_remote_a_second_actor_moved() {
    gated!();
    let scratch = Scratch::new("http_lease");
    let servers = &init().servers;
    let (bare, _) = seeded(&servers.http, &scratch, "a");
    let address = url(&servers.http, "http", "127.0.0.1", "a");
    let git = engine();
    let clone = scratch.path("clone");
    let location = no_launch(|| git.clone_repository(&address, &clone, &Cancel::new(), None)).unwrap();
    let expected = rev(&clone, "origin/main");
    run_git(&clone, &["commit", "--quiet", "--amend", "-m", "two, amended"]);
    let rewrite = RemoteRewrite {
        branch: "main".into(),
        local_commit: rev(&clone, "HEAD"),
        remote: "origin".into(),
        remote_ref: "refs/heads/main".into(),
        expected_remote_commit: expected,
        push_url: address.clone(),
    };

    // the second actor pushes first (to the same bare repository, by path)
    let other = scratch.path("other");
    run_git(&scratch.dir, &["clone", "--quiet", bare.to_str().unwrap(), other.to_str().unwrap()]);
    let theirs = commit(&other, "theirs.txt", "t\n", "theirs");
    run_git(&other, &["push", "--quiet", "origin", "main"]);
    let error = no_launch(|| git.rewrite_remote(&location, &rewrite, None, &Cancel::new(), None)).unwrap_err();
    assert!(error.to_string().contains("stale info"), "{error}");
    assert_eq!(rev(&bare, "main"), theirs, "the remote was replaced");

    // an up-to-date lease replaces the branch
    no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap();
    let rewrite = RemoteRewrite { expected_remote_commit: theirs, ..rewrite };
    no_launch(|| git.rewrite_remote(&location, &rewrite, None, &Cancel::new(), None)).unwrap();
    assert_eq!(rev(&bare, "main"), rewrite.local_commit);
    assert_eq!(rev(&clone, "origin/main"), rewrite.local_commit);
}

#[test]
fn a_fetch_cancelled_during_the_pack_leaves_no_reference_and_no_pack() {
    gated!();
    let scratch = Scratch::new("http_cancel");
    let servers = &init().servers;
    let (bare, seed) = seeded(&servers.http, &scratch, "a");
    let address = url(&servers.http, "http", "127.0.0.1", "a");
    let git = engine();
    let clone = scratch.path("clone");
    let location = no_launch(|| git.clone_repository(&address, &clone, &Cancel::new(), None)).unwrap();
    let refs_before = refs(&clone);
    let packs_before = packs(&clone);
    commit_bulk(&seed, "bulk", 24, 400_000, "bulk");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);

    let cancel = Cancel::new();
    let stop = cancel.clone();
    let seen = Cell::new(false);
    let progress = |report: Progress| {
        if report.phase == "Receiving objects" {
            seen.set(true);
            stop.cancel();
        }
    };
    let error = no_launch(|| git.fetch_with_progress(&location, Some(&progress), &cancel, None)).unwrap_err();
    assert!(seen.get(), "no pack progress");
    assert!(is_cancelled(&error), "{error:#}");
    assert_eq!(refs(&clone), refs_before);
    assert_eq!(packs(&clone), packs_before);
    no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap();
    assert_eq!(rev(&clone, "origin/main"), rev(&seed, "main"));
}

/// A request is sent as it is written: its head and its body are two writes, and the second one does not wait for the
/// server's acknowledgement of the first (libgit2 patch 23). Asked of the engine's own socket while it waits for an answer.
#[cfg(unix)]
#[test]
fn a_connection_sends_small_requests_at_once() {
    use std::io::{Read, Write};
    use std::os::fd::FromRawFd;
    gated!();
    let scratch = Scratch::new("http_at_once");
    for address in ["127.0.0.1:0", "[::1]:0"] {
        let listener = match std::net::TcpListener::bind(address) {
            Ok(listener) => listener,
            Err(error) if address.starts_with('[') => {
                println!("no IPv6 here: {error}");
                continue;
            }
            Err(error) => panic!("{error}"),
        };
        let here = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut connection, client) = listener.accept().unwrap();
            assert!(connection.read(&mut [0; 4096]).unwrap() > 0, "a request");
            let set = (3..4096).find_map(|number| {
                // SAFETY: the number may be any file of this process, or none. It is only asked for its addresses and the
                // option, and never closed here.
                let socket = std::mem::ManuallyDrop::new(unsafe { std::net::TcpStream::from_raw_fd(number) });
                (socket.local_addr().ok()? == client && socket.peer_addr().ok()? == here)
                    .then(|| socket.nodelay().unwrap())
            });
            connection.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            set
        });
        let into = scratch.path(if here.is_ipv6() { "six" } else { "four" });
        engine().clone_repository(&format!("http://{here}/a.git"), &into, &Cancel::new(), None).unwrap_err();
        assert_eq!(server.join().unwrap(), Some(true), "{here}");
    }
}

/// What is in a folder of references that cannot be opened is not told to the server: more can come, and the fetch goes on,
/// as Git's does.
#[cfg(unix)]
#[test]
fn a_fetch_goes_on_beside_a_folder_of_references_that_cannot_be_opened() {
    use std::os::unix::fs::PermissionsExt;
    gated!();
    let scratch = Scratch::new("http_shut_folder");
    let servers = &init().servers;
    let (bare, seed) = seeded(&servers.http, &scratch, "shut");
    let address = url(&servers.http, "http", "127.0.0.1", "shut");
    let git = engine();
    let clone = scratch.path("clone");
    let location = no_launch(|| git.clone_repository(&address, &clone, &Cancel::new(), None)).unwrap();
    run_git(&clone, &["branch", "shut/in"]);
    commit(&seed, "new.txt", "new\n", "new");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let folder = clone.join(".git/refs/heads/shut");
    let mode = |mode| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
    mode(0);
    let is_shut = std::fs::read_dir(&folder).is_err();
    let done = no_launch(|| git.fetch(&location, &Cancel::new(), None));
    mode(0o700);
    println!("the folder is shut: {is_shut}, the fetch: {done:?}");
    done.unwrap();
    assert_eq!(rev(&clone, "origin/main"), rev(&seed, "main"));
}

/// The server is told the newest commits first, whatever the order of the names, and a commit several references are at
/// once (libgit2 patch 21 sorts them at once; it put them in their places one by one).
#[test]
fn a_fetch_tells_the_server_its_newest_commits_first() {
    gated!();
    let scratch = Scratch::new("http_haves");
    let servers = &init().servers;
    let (bare, seed) = seeded(&servers.http, &scratch, "haves");
    let address = url(&servers.http, "http", "127.0.0.1", "haves");
    let git = engine();
    let clone = scratch.path("clone");
    let location = no_launch(|| git.clone_repository(&address, &clone, &Cancel::new(), None)).unwrap();
    // branches the server does not know, dated in another order than their names; two have one date, two one commit
    let tree = run_git(&clone, &["rev-parse", "HEAD^{tree}"]);
    let mut made = Vec::new();
    for (name, seconds) in [("a", 300), ("b", 500), ("c", 100), ("d", 500), ("e", 400)] {
        let date = format!("{} +0000", 4_000_000_000_u64 + seconds);
        let output = harness::oracle_command(&clone)
            .args(["commit-tree", "-p", "HEAD", "-m", name, tree.trim()])
            .env("GIT_COMMITTER_DATE", &date)
            .output()
            .unwrap();
        let id = String::from_utf8(output.stdout).unwrap().trim().to_string();
        run_git(&clone, &["update-ref", &format!("refs/heads/{name}"), &id]);
        made.push(id);
    }
    run_git(&clone, &["tag", "same", "a"]);
    commit(&seed, "new.txt", "new\n", "new");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let before = servers.http.haves().len();
    no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap();
    assert_eq!(rev(&clone, "origin/main"), rev(&seed, "main"));
    let said = servers.http.haves()[before].clone();
    let told: Vec<&str> = said.split(' ').collect();
    let wanted: Vec<&str> = [1, 3, 4, 0, 2].iter().map(|&n| made[n].as_str()).collect();
    assert_eq!(told[..5], wanted, "{said}");
    assert_eq!(told.len(), told.iter().collect::<std::collections::HashSet<_>>().len(), "each once: {said}");
}

#[test]
fn settings_that_cannot_be_honoured_are_refused_by_name_before_any_connection() {
    gated!();
    let scratch = Scratch::new("refusals");
    let servers = &init().servers;
    let (_, _) = seeded(&servers.http, &scratch, "a");
    let address = url(&servers.http, "http", "127.0.0.1", "a");
    let git = engine();
    let clone = scratch.path("clone");
    let location = no_launch(|| git.clone_repository(&address, &clone, &Cancel::new(), None)).unwrap();
    let requests = servers.http.header_log().len();
    for (key, value) in [
        ("http.sslVerify", "false"),
        ("http.sslCert", "client.pem"),
        ("http.sslKey", "client.key"),
        ("http.sslCAInfo", "ca.pem"),
        ("http.sslCAPath", "authorities"),
    ] {
        run_git(&clone, &["config", key, value]);
        let error = no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_err();
        let refusal = network_refused(&error).unwrap_or_else(|| panic!("{key}: not refused: {error:#}"));
        assert!(refusal.setting.eq_ignore_ascii_case(key), "{key}: {}", refusal.setting);
        run_git(&clone, &["config", "--unset", key]);
    }
    assert_eq!(servers.http.header_log().len(), requests, "a refused setting still connected");
}

// ---- HTTPS --------------------------------------------------------------------------------------------------------

#[test]
fn https_refuses_an_untrusted_certificate_and_accepts_one_the_person_trusted() {
    gated!();
    let scratch = Scratch::new("https");
    let servers = &init().servers;
    let (bare, _) = seeded(&servers.https_auth, &scratch, "a");
    let address = url(&servers.https_auth, "https", "localhost", "a");
    let service = format!("https://localhost:{}", servers.https_auth.port);
    let target = scratch.path("clone");

    let git = engine();
    git.set_credential_store(FakeStore::with(&service, USER, PASSWORD));
    let error = no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), None)).unwrap_err();
    let untrusted = untrusted_certificate(&error).unwrap_or_else(|| panic!("not a certificate error: {error:#}"));
    assert!(!untrusted.der.is_empty() && untrusted.fingerprint.starts_with("SHA256:"), "{untrusted:?}");
    assert!(!target.exists());
    let der = untrusted.der.clone();
    let untrusted = untrusted.clone();

    // trusting another certificate changes nothing
    let other = std::fs::read(&servers.other_ca_der).unwrap();
    git.trust_certificate(&untrusted.host, untrusted.port, &other);
    let error = no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), None)).unwrap_err();
    assert!(untrusted_certificate(&error).is_some(), "{error:#}");

    // the certificate the person decided to trust works, for this Git only
    git.trust_certificate(&untrusted.host, untrusted.port, &der);
    let location = no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), None)).unwrap();
    assert!(target.join("b.txt").is_file());
    commit(&target, "s.txt", "s\n", "secure");
    no_launch(|| git.push(&location, "main", None, None)).unwrap();
    assert_eq!(rev(&bare, "main"), rev(&target, "main"));
    let fresh = engine();
    fresh.set_credential_store(FakeStore::with(&service, USER, PASSWORD));
    let error = no_launch(|| fresh.fetch(&location, &Cancel::new(), None)).unwrap_err();
    assert!(untrusted_certificate(&error).is_some(), "{error:#}");
}

/// A certificate that is made for signing in, not for a server: it is refused, and named to the person. Where they accept it,
/// Windows refuses it still (patch 152 of libgit2). Neither way the server gets a request.
#[test]
fn a_certificate_that_is_not_accepted_is_told_with_its_reason() {
    gated!();
    let (cert, key) = harness::certificate_for_clients("for-clients");
    let server =
        harness::backend("for-clients", &["--tls-cert", cert.to_str().unwrap(), "--tls-key", key.to_str().unwrap()]);
    let scratch = Scratch::new("for_clients");
    let (_, seed) = seeded(&server, &scratch, "a");
    let address = url(&server, "https", "127.0.0.1", "a");
    commit(&seed, "s.txt", "s\n", "to push");
    run_git(&seed, &["remote", "add", "origin", &address]);
    let requests = || server.log_lines().len();
    for accepted in [false, true] {
        for what in ["clone", "fetch", "push"] {
            let git = engine();
            if accepted {
                git.trust_certificate("127.0.0.1", server.port, &harness::der_of(&cert));
            }
            let (before, at) = (requests(), git.open(&seed).unwrap());
            let ended = no_launch(|| match what {
                "clone" => git
                    .clone_repository(&address, &scratch.path(&format!("copy-{accepted}")), &Cancel::new(), None)
                    .map(drop),
                "fetch" => git.fetch(&at, &Cancel::new(), None).map(drop),
                _ => git.push(&at, "main", Some("origin"), None).map(drop),
            });
            println!(
                "EVIDENCE|a certificate for clients|{what}, accepted {accepted}|{ended:?}|{} requests",
                requests() - before
            );
            match ended {
                Ok(()) => assert!(accepted && !cfg!(windows) && requests() > before, "{what}, accepted {accepted}"),
                Err(error) => {
                    let said = format!("{error:#}");
                    assert_eq!(requests(), before, "{what}, accepted {accepted}: {said}");
                    if accepted {
                        assert!(cfg!(windows) && said.contains("not meant for a server"), "{what}: {said}");
                    } else {
                        assert!(untrusted_certificate(&error).is_some(), "{what}: {said}");
                    }
                }
            }
        }
    }
}

// ---- https through a proxy -----------------------------------------------------------------------------------------

/// The HTTPS server under a name only the proxy knows, an engine that trusts its certificate there and has the server's
/// sign-in, and a repository with that remote.
fn behind_a_proxy(scratch: &Scratch, more: &[(&str, &str)]) -> (Git, String, PathBuf) {
    let servers = &init().servers;
    let (_, _) = seeded(&servers.https_auth, scratch, "a");
    let mut variables = harness::engine_variables();
    variables.extend(more.iter().map(|(name, value)| (name.to_string(), value.to_string())));
    let git = harness::git(variables);
    let port = servers.https_auth.port;
    let certificate = harness::der_of(&init().root.join("tls").join("cert.pem"));
    for host in ["git.example.test", "127.0.0.1"] {
        git.trust_certificate(host, port, &certificate);
        git.set_session_credential(&format!("https://{host}:{port}/a.git"), USER, PASSWORD);
    }
    let address = url(&servers.https_auth, "https", "git.example.test", "a");
    let work = scratch.work("behind");
    run_git(&work, &["remote", "add", "origin", &address]);
    (git, address, work)
}

#[test]
fn https_through_a_proxy_connects_through_it() {
    gated!();
    let scratch = Scratch::new("https_proxy");
    let proxy = harness::proxy("https", &[]);
    let at = format!("http://127.0.0.1:{}", proxy.port);
    let (git, address, work) = behind_a_proxy(&scratch, &[("https_proxy", &at)]);
    let location = git.open(&work).unwrap();
    let cancel = Cancel::new();
    let count = || proxy.log_lines().iter().filter(|line| line.starts_with("CONNECT git.example.test:")).count();
    no_launch(|| git.fetch(&location, &cancel, None)).unwrap_or_else(|e| panic!("{e:#}\n{:?}", proxy.log_lines()));
    assert!(count() > 0, "{:?}", proxy.log_lines());
    let before = count();
    no_launch(|| git.check_remote(&location, "origin", &cancel, None)).unwrap();
    assert!(count() > before);
    let before = count();
    let target = scratch.path("cloned");
    no_launch(|| git.clone_repository(&address, &target, &cancel, None)).unwrap();
    assert!(count() > before && target.join("a.txt").is_file());
    let before = count();
    run_git(&work, &["checkout", "--quiet", "-b", "pushed"]);
    no_launch(|| git.push(&location, "pushed", Some("origin"), None)).unwrap();
    assert!(count() > before);
}

/// The sign-in of the proxy's address goes to the proxy, on its question; a wrong one ends there.
#[test]
fn a_proxy_for_https_that_asks_for_basic_gets_the_sign_in_of_its_address() {
    gated!();
    for (password, works) in [("proxy-secret-for-tests", true), ("not-the-password", false)] {
        let scratch = Scratch::new("https_proxy_basic");
        let proxy = harness::proxy("https-basic", &["--auth", "basic:carol:proxy-secret-for-tests"]);
        let at = format!("http://carol:{password}@127.0.0.1:{}", proxy.port);
        let (git, _, work) = behind_a_proxy(&scratch, &[("https_proxy", &at)]);
        let requests = || init().servers.https_auth.log_lines().len();
        let before = requests();
        let location = git.open(&work).unwrap();
        let outcome = no_launch(|| git.fetch(&location, &Cancel::new(), None));
        assert_eq!(outcome.is_ok(), works, "{outcome:?}\n{:?}", proxy.log_lines());
        assert_eq!(requests() > before, works, "what reached the server");
        if let Err(error) = outcome {
            assert!(needs_sign_in(&error).is_none(), "the server's sign-in is not the proxy's: {error:#}");
            let said = format!("{error:#}");
            assert!(said.contains("407") || said.to_lowercase().contains("proxy"), "{said}");
            assert!(!said.contains(password), "{said}");
        }
    }
}

#[test]
fn https_with_no_proxy_goes_to_the_server() {
    gated!();
    let scratch = Scratch::new("https_no_proxy");
    let proxy = harness::proxy("https-none", &[]);
    let at = format!("http://127.0.0.1:{}", proxy.port);
    let (git, address, work) = behind_a_proxy(&scratch, &[("https_proxy", &at), ("no_proxy", "127.0.0.1")]);
    run_git(&work, &["remote", "set-url", "origin", &address.replace("git.example.test", "127.0.0.1")]);
    let location = git.open(&work).unwrap();
    no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap();
    assert!(proxy.log_lines().is_empty(), "{:?}", proxy.log_lines());
}

/// A redirect between http and https cannot pass a proxy by: https to http is not followed (so the refusal for http
/// cannot be reached from behind), and http to https is refused by the proxy's setting when only https has a proxy.
#[test]
fn a_redirect_between_http_and_https_does_not_pass_the_proxy_by() {
    gated!();
    let (cert, key, der) = harness::certificate("proxy-redirect");
    let plain = harness::fixture("proxy-redirect-target", &["--mode", "redirect", "--to", "/nowhere"]);
    let proxy = harness::proxy("redirect", &[]);
    let at = format!("http://127.0.0.1:{}", proxy.port);
    let requests = |server: &harness::Server| server.log_lines().len();

    // https, behind the proxy, to http
    let target = format!("http://127.0.0.1:{}/a.git/info/refs?service=git-upload-pack", plain.port);
    let secure = harness::fixture(
        "proxy-redirect-https",
        &["--mode", "redirect", "--to", &target, "--cert", cert.to_str().unwrap(), "--key", key.to_str().unwrap()],
    );
    let scratch = Scratch::new("proxy_redirect");
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", &format!("https://127.0.0.1:{}/a.git", secure.port)]);
    let mut variables = harness::engine_variables();
    variables.push(("all_proxy".to_string(), at.clone()));
    let git = harness::git(variables);
    git.trust_certificate("127.0.0.1", secure.port, &std::fs::read(&der).unwrap());
    let location = git.open(&work).unwrap();
    let error = no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_err();
    if cfg!(windows) {
        // Windows passes a proxy by for a server on this computer, so the engine refuses before it sends anything
        let refusal = network_refused(&error).unwrap_or_else(|| panic!("{error:#}"));
        assert_eq!(refusal.setting, "all_proxy", "{refusal}");
        assert_eq!((requests(&secure), requests(&proxy)), (0, 0));
    } else {
        assert!(sgd_core::redirect_refused(&error).is_some(), "{error:#}");
        assert!(proxy.log_lines().iter().any(|line| line.starts_with("CONNECT ")), "{:?}", proxy.log_lines());
    }
    assert_eq!(requests(&plain), 0, "{:?}", plain.log_lines());
    assert!(!proxy.log_lines().iter().any(|line| line.starts_with("GET ")), "{:?}", proxy.log_lines());

    // http, with a proxy for https only, to https
    let target = format!("https://127.0.0.1:{}/a.git/info/refs?service=git-upload-pack", secure.port);
    let first = harness::fixture("proxy-redirect-http", &["--mode", "redirect", "--to", &target]);
    run_git(&work, &["remote", "set-url", "origin", &format!("http://127.0.0.1:{}/a.git", first.port)]);
    let mut variables = harness::engine_variables();
    variables.push(("https_proxy".to_string(), at));
    let git = harness::git(variables);
    git.trust_certificate("127.0.0.1", secure.port, &std::fs::read(&der).unwrap());
    let (at_https, at_proxy) = (requests(&secure), requests(&proxy));
    let error = no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_err();
    let refusal = network_refused(&error).unwrap_or_else(|| panic!("{error:#}"));
    assert_eq!(refusal.setting, "https_proxy", "{refusal}");
    assert_eq!((requests(&secure), requests(&proxy)), (at_https, at_proxy));
    assert_eq!(requests(&first), 1, "{:?}", first.log_lines());
}

// ---- SSH ----------------------------------------------------------------------------------------------------------

fn known_hosts() -> PathBuf {
    let directory = init().root.join("home").join(".ssh");
    std::fs::create_dir_all(&directory).unwrap();
    directory.join("known_hosts")
}

fn ssh_config() -> PathBuf {
    init().root.join("home").join(".ssh").join("config")
}

/// Starts an SSH test: false (and a message) when a Pageant window exists. libssh2 asks Pageant before anything else, and
/// the engine now asks the agent for the key of a key file, so such a test could reach the owner's agent.
fn reset_ssh() -> bool {
    if harness::pageant_is_running() {
        println!("SKIPPED: a Pageant window exists, and an SSH test could reach it");
        return false;
    }
    let _ = std::fs::remove_file(known_hosts());
    let _ = std::fs::remove_file(ssh_config());
    true
}

fn key_profile(key: &Path) -> GitAuthentication {
    GitAuthentication {
        kind: GitAuthenticationKind::OpenSshKey,
        client_path: None,
        key_path: Some(key.to_string_lossy().into_owned()),
    }
}

fn host_line(server: &harness::Server, other: bool) -> String {
    let public = init().servers.host_public_key(other);
    let mut fields = public.split_whitespace();
    let (kind, key) = (fields.next().unwrap(), fields.next().unwrap());
    format!("[127.0.0.1]:{} {kind} {key}", server.port)
}

fn ssh_address(server: &harness::Server, name: &str) -> String {
    format!("ssh://git@127.0.0.1:{}/{name}.git", server.port)
}

fn profiles(key: &Path) -> std::collections::HashMap<String, GitAuthentication> {
    std::collections::HashMap::from([("origin".to_string(), key_profile(key))])
}

fn auth_lines(server: &harness::Server) -> usize {
    server.log_lines().iter().filter(|l| l.starts_with("auth ")).count()
}

#[test]
fn ssh_asks_before_trusting_a_new_host_key_and_never_writes_known_hosts_by_itself() {
    gated!();
    if !reset_ssh() {
        return;
    }
    let scratch = Scratch::new("ssh_unknown");
    let servers = &init().servers;
    let (bare, _) = seeded(&servers.ssh_ed25519, &scratch, "a");
    let address = ssh_address(&servers.ssh_ed25519, "a");
    let profile = key_profile(&servers.keys.ed25519);
    let git = engine();
    let target = scratch.path("clone");

    let before = auth_lines(&servers.ssh_ed25519);
    let error = no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), Some(&profile))).unwrap_err();
    let unknown = unknown_host_key(&error).unwrap_or_else(|| panic!("not an unknown-host error: {error:#}")).clone();
    assert_eq!((unknown.host.as_str(), unknown.port), ("127.0.0.1", servers.ssh_ed25519.port));
    assert!(unknown.fingerprint.starts_with("SHA256:"), "{unknown:?}");
    assert!(!known_hosts().exists(), "known_hosts was written without an explicit call");
    assert!(!target.exists());
    assert_eq!(auth_lines(&servers.ssh_ed25519), before, "credentials were offered to a host nobody trusted");

    git.trust_host_key(&unknown).unwrap();
    let location = no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), Some(&profile))).unwrap();
    assert!(target.join("b.txt").is_file());
    assert!(auth_lines(&servers.ssh_ed25519) > before, "no sign-in was logged");
    assert!(
        std::fs::read_to_string(known_hosts()).unwrap().contains(&format!("[127.0.0.1]:{}", servers.ssh_ed25519.port))
    );

    commit(&target, "s.txt", "s\n", "over ssh");
    let by_profile = profiles(&servers.keys.ed25519);
    no_launch(|| git.push(&location, "main", None, Some(&by_profile))).unwrap();
    assert_eq!(rev(&bare, "main"), rev(&target, "main"));
    no_launch(|| git.fetch(&location, &Cancel::new(), Some(&by_profile))).unwrap();
}

/// N4 of the recheck. With `HostKeyAlias` OpenSSH looks the alias up as it is, without a port, whatever the port is. The
/// engine looked up `[alias]:port`, so a known key looked unknown (and a changed or revoked one was offered for trust).
#[test]
fn a_host_key_alias_is_looked_up_without_the_port() {
    gated!();
    if !reset_ssh() {
        return;
    }
    let scratch = Scratch::new("ssh_alias");
    let servers = &init().servers;
    let (_, _) = seeded(&servers.ssh_ed25519, &scratch, "a");
    let address = ssh_address(&servers.ssh_ed25519, "a");
    let profile = key_profile(&servers.keys.ed25519);
    let git = engine();
    let target = scratch.path("clone");
    std::fs::write(ssh_config(), "Host 127.0.0.1\n  HostKeyAlias aliased.example\n").unwrap();
    let public = servers.host_public_key(false);
    let mut fields = public.split_whitespace();
    let (kind, key) = (fields.next().unwrap(), fields.next().unwrap());

    // known under the alias as OpenSSH writes it: the connection goes on
    std::fs::write(known_hosts(), format!("aliased.example {kind} {key}\n")).unwrap();
    no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), Some(&profile))).unwrap();
    assert!(target.join("b.txt").is_file());

    // a different key under the alias is a changed key (not an unknown one that could be trusted)
    let other = servers.host_public_key(true);
    let mut fields = other.split_whitespace();
    let (kind, key) = (fields.next().unwrap(), fields.next().unwrap());
    std::fs::write(known_hosts(), format!("aliased.example {kind} {key}\n")).unwrap();
    let again = scratch.path("clone-again");
    let error = no_launch(|| git.clone_repository(&address, &again, &Cancel::new(), Some(&profile))).unwrap_err();
    assert!(host_key_changed(&error).is_some(), "not a changed-key error: {error:#}");
    // the test agent of a later test starts from the dead pipe again
    let _ = reset_ssh();
}

#[test]
fn ssh_refuses_a_changed_or_revoked_host_key() {
    gated!();
    if !reset_ssh() {
        return;
    }
    let scratch = Scratch::new("ssh_changed");
    let servers = &init().servers;
    let (_, _) = seeded(&servers.ssh_ed25519, &scratch, "a");
    let address = ssh_address(&servers.ssh_ed25519, "a");
    let profile = key_profile(&servers.keys.ed25519);
    let git = engine();
    let target = scratch.path("clone");
    let before = auth_lines(&servers.ssh_ed25519);

    // known_hosts holds a different key for this host and port
    std::fs::write(known_hosts(), format!("{}\n", host_line(&servers.ssh_ed25519, true))).unwrap();
    let error = no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), Some(&profile))).unwrap_err();
    let changed = host_key_changed(&error).unwrap_or_else(|| panic!("not a changed-key error: {error:#}"));
    assert!(!changed.revoked);
    assert!(!target.exists());

    // the right key, marked revoked
    std::fs::write(known_hosts(), format!("@revoked {}\n", host_line(&servers.ssh_ed25519, false))).unwrap();
    let error = no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), Some(&profile))).unwrap_err();
    assert!(host_key_changed(&error).is_some_and(|c| c.revoked), "{error:#}");
    assert_eq!(auth_lines(&servers.ssh_ed25519), before, "a refused host still saw sign-in attempts");

    // and with the right key trusted it works
    std::fs::write(known_hosts(), format!("{}\n", host_line(&servers.ssh_ed25519, false))).unwrap();
    no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), Some(&profile))).unwrap();
}

#[test]
fn ssh_key_passphrases_are_asked_for_and_checked() {
    gated!();
    if !reset_ssh() {
        return;
    }
    let scratch = Scratch::new("ssh_passphrase");
    let servers = &init().servers;
    let (_, _) = seeded(&servers.ssh_ed25519, &scratch, "a");
    let address = ssh_address(&servers.ssh_ed25519, "a");
    let key = servers.keys.encrypted.clone();
    let profile = key_profile(&key);
    std::fs::write(known_hosts(), format!("{}\n", host_line(&servers.ssh_ed25519, false))).unwrap();
    let git = engine();
    let target = scratch.path("clone");

    let error = no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), Some(&profile))).unwrap_err();
    let needed = needs_passphrase(&error).unwrap_or_else(|| panic!("not a passphrase error: {error:#}"));
    assert_eq!((needed.key_path.as_path(), needed.rejected), (key.as_path(), false));

    git.set_ssh_passphrase(&key, Some("not-the-passphrase"));
    let error = no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), Some(&profile))).unwrap_err();
    assert!(needs_passphrase(&error).is_some_and(|n| n.rejected), "{error:#}");
    assert!(!target.exists());

    git.set_ssh_passphrase(&key, Some(PASSPHRASE));
    no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), Some(&profile))).unwrap();
    assert!(target.join("b.txt").is_file());
}

#[test]
fn ssh_with_a_key_the_server_does_not_know_fails_after_a_bounded_number_of_tries() {
    gated!();
    if !reset_ssh() {
        return;
    }
    let scratch = Scratch::new("ssh_stranger");
    let servers = &init().servers;
    let (_, _) = seeded(&servers.ssh_ed25519, &scratch, "a");
    let address = ssh_address(&servers.ssh_ed25519, "a");
    std::fs::write(known_hosts(), format!("{}\n", host_line(&servers.ssh_ed25519, false))).unwrap();
    let profile = key_profile(&servers.keys.stranger);
    let git = engine();
    let target = scratch.path("clone");
    let before = auth_lines(&servers.ssh_ed25519);
    let error = no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), Some(&profile))).unwrap_err();
    assert!(needs_passphrase(&error).is_none() && unknown_host_key(&error).is_none(), "{error:#}");
    assert!(!is_cancelled(&error));
    let tries = auth_lines(&servers.ssh_ed25519) - before;
    assert!((1..=3).contains(&tries), "{tries} sign-in attempts");
    assert!(!target.exists());
}

#[test]
fn without_an_ssh_program_ssh_config_settings_that_need_one_are_refused_before_connecting() {
    gated!();
    if !reset_ssh() {
        return;
    }
    let scratch = Scratch::new("ssh_config");
    let servers = &init().servers;
    let (_, _) = seeded(&servers.ssh_ed25519, &scratch, "a");
    let address = ssh_address(&servers.ssh_ed25519, "a");
    std::fs::write(known_hosts(), format!("{}\n", host_line(&servers.ssh_ed25519, false))).unwrap();
    let profile = key_profile(&servers.keys.ed25519);
    let git = engine();
    let connections = servers.ssh_ed25519.log_lines().len();
    // (with one, it makes the connection: native_ssh_program.rs)
    let empty = init().root.join("empty").display().to_string();
    // (on Windows the system's own is looked for below `SystemRoot`, too, and would be started)
    let nowhere = ["PATH", "SystemRoot"].map(|name| (name.to_string(), empty.clone()));
    let without_ssh = Git::native(harness::engine_variables().into_iter().chain(nowhere));
    for (text, name) in [
        ("Host *\n  ProxyCommand nc %h %p\n", "ProxyCommand"),
        ("Host *\n  ProxyJump bastion.example.test\n", "ProxyJump"),
        ("Match exec \"true\"\n  User x\n", "Match exec"),
    ] {
        std::fs::write(ssh_config(), text).unwrap();
        let error = no_launch(|| {
            without_ssh.clone_repository(&address, &scratch.path("clone"), &Cancel::new(), Some(&profile))
        })
        .unwrap_err();
        let refusal = network_refused(&error).unwrap_or_else(|| panic!("{name}: not refused: {error:#}"));
        assert!(
            refusal.setting.to_ascii_lowercase().contains(&name.to_ascii_lowercase()),
            "{name}: {}",
            refusal.setting
        );
    }
    assert_eq!(servers.ssh_ed25519.log_lines().len(), connections, "a refused setting still connected");

    // a Host block the engine does understand: a host alias, a port, a user and the key from the config
    std::fs::write(
        ssh_config(),
        format!(
            "Host work\n  HostName 127.0.0.1\n  Port {}\n  User git\n  IdentityFile {}\n  IdentitiesOnly yes\n",
            servers.ssh_ed25519.port,
            servers.keys.ed25519.display()
        ),
    )
    .unwrap();
    let target = scratch.path("through-config");
    no_launch(|| git.clone_repository("ssh://work/a.git", &target, &Cancel::new(), None))
        .unwrap_or_else(|e| panic!("{e:#}"));
    assert!(target.join("b.txt").is_file());
}

// ---- a clone of a repository with a detached HEAD ----------------------------------------------------------------

/// `seeded`, with HEAD at a commit of its own that no branch or tag leads to. The server takes no request for an object that
/// it doesn't list. Returns the bare repository and the commit.
fn detached(server: &harness::Server, scratch: &Scratch, name: &str) -> (PathBuf, String) {
    let (bare, seed) = seeded(server, scratch, name);
    commit(&seed, "b.txt", "alone\n", "alone");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "HEAD:refs/heads/other"]);
    let alone = rev(&seed, "HEAD");
    run_git(&bare, &["update-ref", "--no-deref", "HEAD", &alone]);
    run_git(&bare, &["update-ref", "-d", "refs/heads/other"]);
    for name in ["allowTipSHA1InWant", "allowReachableSHA1InWant", "allowAnySHA1InWant"] {
        run_git(&bare, &["config", &format!("uploadpack.{name}"), "false"]);
    }
    (bare, alone)
}

fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let to = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_folder(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}

/// The repository `name` of the HTTP server through a folder, HTTP and SSH: (the way, the address, the sign-in profile). `None` when no SSH test can run here.
fn three_ways(name: &str) -> Option<[(&'static str, String, Option<GitAuthentication>); 3]> {
    if !reset_ssh() {
        return None;
    }
    let servers = &init().servers;
    copy_folder(&servers.http.root.join(format!("{name}.git")), &servers.ssh_ed25519.bare(name));
    std::fs::write(known_hosts(), format!("{}\n", host_line(&servers.ssh_ed25519, false))).unwrap();
    let folder = servers.http.root.join(format!("{name}.git")).to_str().unwrap().to_string();
    let profile = key_profile(&servers.keys.ed25519);
    Some([
        ("folder", folder, None),
        ("http", url(&servers.http, "http", "127.0.0.1", name), None),
        ("ssh", ssh_address(&servers.ssh_ed25519, name), Some(profile)),
    ])
}

#[test]
fn a_clone_of_a_detached_head_brings_its_commit() {
    gated!();
    let scratch = Scratch::new("clone_detached");
    let servers = &init().servers;
    let (bare, alone) = detached(&servers.http, &scratch, "a");
    let Some(ways) = three_ways("a") else { return };
    let look = |at: &Path| {
        let head = std::fs::read_to_string(at.join(".git").join("HEAD")).unwrap();
        (head, refs(at), std::fs::read_to_string(at.join("b.txt")).unwrap())
    };
    let theirs = scratch.path("git");
    let from = bare.to_str().unwrap();
    run_git(&scratch.dir, &["clone", "--quiet", "--no-local", from, theirs.to_str().unwrap()]);
    assert_eq!(look(&theirs).0.trim(), alone);
    let mut failures = Vec::new();
    for (way, address, profile) in &ways {
        let ours = scratch.path(way);
        match no_launch(|| engine().clone_repository(address, &ours, &Cancel::new(), profile.as_ref())) {
            Ok(_) => {
                assert_eq!(look(&ours), look(&theirs), "{way}");
                run_git(&ours, &["fsck", "--strict"]);
            }
            Err(error) => failures.push(format!("{way}: {error:#}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The repository has only the newest commit, and the branch that is pushed merges one that began at an older one. Git's
/// `receive-pack` finds that out for a push over HTTP or SSH; for a folder the engine does (`native_push_into_folder`).
#[test]
fn a_push_into_a_shallow_repository_that_would_break_it_is_rejected() {
    gated!();
    let scratch = Scratch::new("push_shallow");
    let servers = &init().servers;
    let (bare, seed) = seeded(&servers.http, &scratch, "whole");
    let shallow = servers.http.bare("cut");
    std::fs::remove_dir_all(&shallow).unwrap();
    let from = format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, bare.display()).replace('\\', "/");
    run_git(&scratch.dir, &["clone", "--quiet", "--bare", "--depth=1", &from, shallow.to_str().unwrap()]);
    run_git(&shallow, &["config", "http.receivepack", "true"]);
    let tip = rev(&shallow, "main");
    run_git(&seed, &["checkout", "--quiet", "-b", "side", "main~1"]);
    commit(&seed, "side.txt", "side\n", "side");
    run_git(&seed, &["checkout", "--quiet", "main"]);
    run_git(&seed, &["merge", "--quiet", "--no-ff", "-m", "merge", "side"]);
    let Some(ways) = three_ways("cut") else { return };
    for (way, address, profile) in &ways {
        run_git(&seed, &["remote", "add", way, address]);
        let git = engine();
        let profiles = profile.iter().map(|profile| (way.to_string(), profile.clone())).collect();
        let error = git.push(&git.open(&seed).unwrap(), "main", Some(way), Some(&profiles)).unwrap_err();
        println!("EVIDENCE|{way}: {error:#}");
        assert!(format!("{error:#}").contains("missing necessary objects"), "{way}: {error:#}");
        let at = if *way == "ssh" { servers.ssh_ed25519.root.join("cut.git") } else { shallow.clone() };
        assert_eq!(rev(&at, "main"), tip, "{way}");
        run_git(&at, &["fsck", "--strict"]);
    }
    // A known difference: Git can clone from there over the network, the engine refuses it by name.
    let to = scratch.path("clone");
    let error = engine().clone_repository(&ways[1].1, &to, &Cancel::new(), None).map(|_| ()).unwrap_err();
    assert!(format!("{error:#}").contains("the remote repository is shallow"), "{error:#}");
    assert!(!to.exists());
    // One commit on what it has goes, and so does a new branch.
    run_git(&seed, &["reset", "--quiet", "--hard", &tip]);
    for (way, address, profile) in &ways {
        let git = engine();
        let at = if *way == "ssh" { servers.ssh_ed25519.root.join("cut.git") } else { shallow.clone() };
        let profiles = profile.iter().map(|profile| (way.to_string(), profile.clone())).collect();
        commit(&seed, "more.txt", address, way);
        let branch = format!("zz-{way}");
        run_git(&seed, &["branch", &branch]);
        let opened = git.open(&seed).unwrap();
        for name in ["main", &branch] {
            git.push(&opened, name, Some(way), Some(&profiles)).unwrap_or_else(|error| panic!("{way}: {error:#}"));
            assert_eq!(rev(&at, name), rev(&seed, "main"), "{way}");
            assert_eq!(rev(&seed, &format!("refs/remotes/{way}/{name}")), rev(&seed, "main"), "{way}");
        }
        // (the push has made this remote the upstream, and the next one would follow it)
        run_git(&seed, &["branch", "--unset-upstream", "main"]);
        run_git(&at, &["fsck", "--strict"]);
    }
}

/// A HEAD whose commit is missing, damaged or without its files, and a file HEAD that is no HEAD: Git's clone is refused and
/// leaves nothing, though the server's branch is whole. So is ours.
#[test]
fn a_clone_beside_a_broken_detached_head_is_refused_and_leaves_nothing() {
    gated!();
    let scratch = Scratch::new("clone_broken_head");
    let servers = &init().servers;
    let mut failures = Vec::new();
    for case in ["missing", "damaged", "no-files", "no-head"] {
        let (bare, alone) = detached(&servers.http, &scratch, case);
        let object = |id: &str| bare.join("objects").join(&id[..2]).join(&id[2..]);
        let clear = |file: &Path| {
            let mut access = std::fs::metadata(file).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            access.set_readonly(false);
            std::fs::set_permissions(file, access).unwrap();
            std::fs::remove_file(file).unwrap();
        };
        match case {
            "missing" => clear(&object(&alone)),
            "damaged" => {
                clear(&object(&alone));
                std::fs::write(object(&alone), "not an object").unwrap();
            }
            "no-files" => clear(&object(&rev(&bare, "HEAD^{tree}"))),
            _ => std::fs::write(bare.join("HEAD"), "garbage\n").unwrap(),
        }
        let Some(ways) = three_ways(case) else { return };
        let theirs = scratch.path(&format!("git-{case}"));
        let args = ["clone", "--quiet", "--no-local", &ways[0].1, theirs.to_str().unwrap()];
        let git = std::process::Command::new(&init().git).args(args).output().unwrap();
        assert!(!git.status.success() && !theirs.exists(), "{case}: Git clones it");
        for (way, address, profile) in &ways {
            let ours = scratch.path(&format!("{way}-{case}"));
            match no_launch(|| engine().clone_repository(address, &ours, &Cancel::new(), profile.as_ref())) {
                Ok(_) => failures.push(format!("{case}, {way}: cloned")),
                Err(error) => println!("{case}, {way}: {error:#}"),
            }
            if ours.exists() {
                failures.push(format!("{case}, {way}: something is left"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// ---- the SSH agent: the key a public key file names ---------------------------------------------------------------
//
// The agent is a test agent of this run on a pipe of its own (`harness::start_agent`), never the owner's: with a Pageant
// window or without a pipe the test says so and ends. The SSH server logs the fingerprint of every key it is offered, and
// the tests compare exactly that list.

/// The fingerprints the server was offered since `since` log lines, in order, and whether the last one was accepted.
#[cfg(windows)]
fn offered_since(server: &harness::Server, since: usize) -> Vec<String> {
    server
        .log_lines()
        .iter()
        .skip(since)
        .filter(|line| line.starts_with("auth "))
        .filter_map(|line| line.split_whitespace().last().map(str::to_string))
        .collect::<Vec<_>>()
        .into_iter()
        .fold(Vec::new(), |mut keys, key| {
            // a key the server accepts is logged twice: the query of libssh2 (no signature) and the signed request
            if keys.last() != Some(&key) {
                keys.push(key);
            }
            keys
        })
}

/// One clone over SSH with `config` as the ssh_config of the run; returns the engine's result and what was offered.
#[cfg(windows)]
fn clone_with_config(
    scratch: &Scratch,
    server: &harness::Server,
    config: &str,
    name: &str,
) -> (anyhow::Result<()>, Vec<String>) {
    std::fs::write(ssh_config(), config).unwrap();
    std::fs::write(known_hosts(), format!("{}\n", host_line(server, false))).unwrap();
    let git = engine();
    let before = server.log_lines().len();
    let target = scratch.path(name);
    let result = no_launch(|| git.clone_repository(&ssh_address(server, "a"), &target, &Cancel::new(), None));
    let offered = offered_since(server, before);
    if result.is_ok() {
        assert!(target.join("b.txt").is_file());
    }
    (result.map(|_| ()), offered)
}

#[cfg(windows)]
fn identity(key: &Path, only: bool) -> String {
    format!(
        "Host 127.0.0.1\n  IdentityFile {}\n{}",
        pub_only(key).display(),
        if only { "  IdentitiesOnly yes\n" } else { "" }
    )
}

/// A copy of the public file of `key` with no private file beside it (the private half is in the agent only).
#[cfg(windows)]
fn pub_only(key: &Path) -> PathBuf {
    let name = key.file_name().unwrap().to_string_lossy().into_owned();
    let directory = init().root.join("keys").join("public-only");
    std::fs::create_dir_all(&directory).unwrap();
    let copy = directory.join(format!("{name}.pub"));
    let mut source = key.as_os_str().to_os_string();
    source.push(".pub");
    std::fs::copy(source, &copy).unwrap();
    copy
}

#[cfg(windows)]
#[test]
fn the_agent_key_a_public_key_file_names_is_the_only_one_offered() {
    gated!();
    if !reset_ssh() {
        return;
    }
    let scratch = Scratch::new("ssh_agent_one");
    let servers = &init().servers;
    let _ = seeded(&servers.ssh_ed25519, &scratch, "a");
    let (wanted, other) = (&servers.keys.ed25519, &servers.keys.stranger);
    let extra = harness::make_key("agent-extra");
    let Some(agent) = harness::start_agent(&[other, &extra, wanted], None) else { return };
    let (result, offered) = clone_with_config(&scratch, &servers.ssh_ed25519, &identity(wanted, true), "one");
    result.unwrap_or_else(|e| panic!("{e:#}"));
    assert_eq!(offered, vec![harness::fingerprint(wanted)], "one key of three");
    let signed: Vec<String> = agent.log_lines().into_iter().filter(|line| line.starts_with("sign ")).collect();
    assert_eq!(signed, vec![format!("sign {}", harness::fingerprint(wanted))], "{signed:?}");
}

#[cfg(windows)]
#[test]
fn identity_files_that_name_agent_keys_are_offered_in_the_order_of_their_lines() {
    gated!();
    if !reset_ssh() {
        return;
    }
    let scratch = Scratch::new("ssh_agent_order");
    let servers = &init().servers;
    let _ = seeded(&servers.ssh_ed25519, &scratch, "a");
    let (wanted, other) = (&servers.keys.ed25519, &servers.keys.stranger);
    let extra = harness::make_key("agent-extra");
    let Some(_agent) = harness::start_agent(&[wanted, &extra, other], None) else { return };
    let config = format!(
        "Host 127.0.0.1\n  IdentityFile {}\n  IdentityFile {}\n  IdentitiesOnly yes\n",
        pub_only(other).display(),
        pub_only(wanted).display()
    );
    let (result, offered) = clone_with_config(&scratch, &servers.ssh_ed25519, &config, "order");
    result.unwrap_or_else(|e| panic!("{e:#}"));
    assert_eq!(
        offered,
        vec![harness::fingerprint(other), harness::fingerprint(wanted)],
        "the file order, not the agent's"
    );
}

#[cfg(windows)]
#[test]
fn without_identities_only_the_matching_key_comes_first_and_then_the_rest_of_the_agent() {
    gated!();
    if !reset_ssh() {
        return;
    }
    let scratch = Scratch::new("ssh_agent_loose");
    let servers = &init().servers;
    let _ = seeded(&servers.ssh_ed25519, &scratch, "a");
    let (wanted, other) = (&servers.keys.ed25519, &servers.keys.stranger);
    let extra = harness::make_key("agent-extra");
    let Some(_agent) = harness::start_agent(&[&extra, wanted, other], None) else { return };
    // the file names a key the server refuses: the agent's others follow, and one of them gets in
    let (result, offered) = clone_with_config(&scratch, &servers.ssh_ed25519, &identity(other, false), "loose");
    result.unwrap_or_else(|e| panic!("{e:#}\n{}", servers.ssh_ed25519.debug_log()));
    assert_eq!(
        offered,
        vec![harness::fingerprint(other), harness::fingerprint(&extra), harness::fingerprint(wanted)],
        "the matching key first, then the agent in its own order until a key gets in"
    );
}

#[cfg(windows)]
#[test]
fn a_key_the_agent_does_not_hold_offers_nothing_and_names_the_file() {
    gated!();
    if !reset_ssh() {
        return;
    }
    let scratch = Scratch::new("ssh_agent_none");
    let servers = &init().servers;
    let _ = seeded(&servers.ssh_ed25519, &scratch, "a");
    let missing = harness::make_key("agent-missing");
    // only the public file is left: a private file beside it would be used as the key file
    std::fs::remove_file(&missing).unwrap();
    let Some(_agent) = harness::start_agent(&[&servers.keys.ed25519, &servers.keys.stranger], None) else { return };
    let (result, offered) = clone_with_config(&scratch, &servers.ssh_ed25519, &identity(&missing, true), "none");
    let error = result.unwrap_err();
    assert!(offered.is_empty(), "something was offered: {offered:?}");
    let refusal = network_refused(&error).unwrap_or_else(|| panic!("not refused by name: {error:#}"));
    assert!(refusal.message.contains("agent-missing.pub"), "{}", refusal.message);
    assert!(!scratch.path("none").exists());
}

#[cfg(windows)]
#[test]
fn a_matching_key_the_server_refuses_is_the_only_one_tried() {
    gated!();
    if !reset_ssh() {
        return;
    }
    let scratch = Scratch::new("ssh_agent_refused");
    let servers = &init().servers;
    let _ = seeded(&servers.ssh_ed25519, &scratch, "a");
    let other = &servers.keys.stranger;
    let Some(_agent) = harness::start_agent(&[&servers.keys.ed25519, other], None) else { return };
    let (result, offered) = clone_with_config(&scratch, &servers.ssh_ed25519, &identity(other, true), "refused");
    let error = result.unwrap_err();
    assert_eq!(offered, vec![harness::fingerprint(other)], "{error:#}");
    assert!(!scratch.path("refused").exists());
}

#[cfg(windows)]
#[test]
fn the_agent_key_of_a_key_file_is_tried_before_the_passphrase_is_asked() {
    gated!();
    if !reset_ssh() {
        return;
    }
    let scratch = Scratch::new("ssh_agent_first");
    let servers = &init().servers;
    let _ = seeded(&servers.ssh_ed25519, &scratch, "a");
    let encrypted = &servers.keys.encrypted;
    let Some(agent) = harness::start_agent(&[encrypted], Some(PASSPHRASE)) else { return };
    for (only, name) in [(true, "first-only"), (false, "first-loose")] {
        // the file has a passphrase the engine does not know, and the agent holds the key unlocked
        let config = format!(
            "Host 127.0.0.1\n  IdentityFile {}\n{}",
            encrypted.display(),
            if only { "  IdentitiesOnly yes\n" } else { "" }
        );
        let (result, offered) = clone_with_config(&scratch, &servers.ssh_ed25519, &config, name);
        result.unwrap_or_else(|e| panic!("{name}: {e:#}\n{:?}", agent.log_lines()));
        assert_eq!(offered, vec![harness::fingerprint(encrypted)], "{name}: the key was offered once");
    }
    assert!(agent.log_lines().iter().any(|line| line.starts_with("sign ")));
}

#[cfg(windows)]
#[test]
fn an_agent_that_cannot_list_its_keys_does_not_stop_the_key_file() {
    gated!();
    if !reset_ssh() {
        return;
    }
    let scratch = Scratch::new("ssh_agent_nolist");
    let servers = &init().servers;
    let _ = seeded(&servers.ssh_ed25519, &scratch, "a");
    let wanted = &servers.keys.ed25519;
    let Some(agent) = harness::start_agent_with(&[wanted], None, &["--fail-list"]) else { return };
    for (only, name) in [(true, "nolist-only"), (false, "nolist-loose")] {
        let config = format!(
            "Host 127.0.0.1\n  IdentityFile {}\n{}",
            wanted.display(),
            if only { "  IdentitiesOnly yes\n" } else { "" }
        );
        let (result, offered) = clone_with_config(&scratch, &servers.ssh_ed25519, &config, name);
        result.unwrap_or_else(|e| panic!("{name}: {e:#}\n{:?}", agent.log_lines()));
        assert_eq!(offered, vec![harness::fingerprint(wanted)], "{name}: the key file was used");
    }
    assert!(agent.log_lines().iter().any(|line| line == "list"), "the agent was never asked");
}

#[cfg(windows)]
#[test]
fn a_key_file_whose_key_is_not_in_the_agent_goes_on_without_a_message() {
    gated!();
    if !reset_ssh() {
        return;
    }
    let scratch = Scratch::new("ssh_agent_absent");
    let servers = &init().servers;
    let _ = seeded(&servers.ssh_ed25519, &scratch, "a");
    let (wanted, encrypted) = (&servers.keys.ed25519, &servers.keys.encrypted);
    let extra = harness::make_key("agent-extra");
    let Some(_agent) = harness::start_agent(&[&extra], None) else { return };
    // an unencrypted file: the agent has no such key, the file is used
    let config = format!("Host 127.0.0.1\n  IdentityFile {}\n  IdentitiesOnly yes\n", wanted.display());
    let (result, offered) = clone_with_config(&scratch, &servers.ssh_ed25519, &config, "absent-file");
    result.unwrap_or_else(|e| panic!("{e:#}"));
    assert_eq!(offered, vec![harness::fingerprint(wanted)], "the agent's miss cost the server nothing");
    // an encrypted file: the agent has no such key, and now the question about the passphrase comes
    let config = format!("Host 127.0.0.1\n  IdentityFile {}\n  IdentitiesOnly yes\n", encrypted.display());
    let (result, offered) = clone_with_config(&scratch, &servers.ssh_ed25519, &config, "absent-passphrase");
    let error = result.unwrap_err();
    assert!(needs_passphrase(&error).is_some(), "{error:#}");
    assert!(offered.is_empty(), "{offered:?}");
}

/// The same with SHA-256 names, over https and ssh.
#[test]
fn with_sha256_names() {
    gated!();
    harness::again_with_sha256_names(&[]);
}
