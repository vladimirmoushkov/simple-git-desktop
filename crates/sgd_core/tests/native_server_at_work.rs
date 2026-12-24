//! A server that works for longer than the read timeout without a word: it counts objects before a fetch, or checks a pack
//! after its last byte came. Git waits (the tests run it beside); the engine ended the operation with "did not answer in time". A person's Cancel ends
//! the wait at once, and what is said after a push whose pack went out never claims that nothing was changed.
//!
//! Needs `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`; prints `SKIPPED` without it.

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, engine_variables, init, run_git, serial};
use sgd_core::{Cancel, Git, GitAuthentication, GitAuthenticationKind};
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(2);
/// More than twice the limit, and less than the 5 seconds after which Git's own server says that it is alive.
const SILENCE: f64 = 4.5;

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
    let git = harness::git(engine_variables());
    git.set_network_timeouts(LIMIT, LIMIT);
    git
}

/// Ends the program as a failure when a test takes longer than any time limit in it can explain: a wait without an end must
/// not look like a slow test. (The servers end with this process.)
struct EndsIn5Minutes(std::sync::mpsc::Sender<()>);

impl EndsIn5Minutes {
    fn begin(what: &'static str) -> EndsIn5Minutes {
        let (alive, ended) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            if ended.recv_timeout(Duration::from_secs(300)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                eprintln!(
                    "FAILED: {what} has not ended after 5 minutes (the last line before this one is the last that did)"
                );
                std::process::exit(101);
            }
        });
        EndsIn5Minutes(alive)
    }
}

impl Drop for EndsIn5Minutes {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

/// The three servers a push goes to: for each its name, the server, and the address of the repository `a` there.
fn with_each_way(test: impl Fn(&str, &harness::Server, &str, Git, Option<&HashMap<String, GitAuthentication>>)) {
    let servers = &init().servers;
    let (cert, key, der) = harness::certificate("at-work-tls");
    let https =
        harness::backend("at-work", &["--tls-cert", cert.to_str().unwrap(), "--tls-key", key.to_str().unwrap()]);
    let ssh_home = init().root.join("home/.ssh");
    std::fs::create_dir_all(&ssh_home).unwrap();
    let host = servers.host_public_key(false);
    let known = format!("[127.0.0.1]:{} {host}\n", servers.ssh_ed25519.port);
    std::fs::write(ssh_home.join("known_hosts"), known).unwrap();
    let profile = GitAuthentication {
        kind: GitAuthenticationKind::OpenSshKey,
        client_path: None,
        key_path: Some(servers.keys.ed25519.to_string_lossy().into_owned()),
    };
    let profiles = HashMap::from([("origin".to_string(), profile)]);
    let http = &servers.http;
    test("http", http, &format!("http://127.0.0.1:{}/a.git", http.port), engine(), None);
    let git = engine();
    git.trust_certificate("127.0.0.1", https.port, &std::fs::read(&der).unwrap());
    test("https", &https, &format!("https://127.0.0.1:{}/a.git", https.port), git, None);
    let ssh = &*servers.ssh_ed25519;
    test("ssh", ssh, &format!("ssh://git@127.0.0.1:{}/a.git", ssh.port), engine(), Some(&profiles));
}

fn tip(folder: &Path, name: &str) -> String {
    harness::try_git(folder, &["rev-parse", "--verify", "--quiet", name]).1
}

#[test]
fn a_push_waits_while_the_server_checks_the_pack() {
    gated!();
    let _limit = EndsIn5Minutes::begin("a_push_waits_while_the_server_checks_the_pack");
    with_each_way(|way, server, address, git, profiles| {
        let scratch = Scratch::new("at_work_push");
        let bare = server.bare("a");
        harness::write_hook(&bare, "pre-receive", &format!("#!/bin/sh\nsleep {SILENCE}\n"));
        let work = scratch.work("work");
        run_git(&work, &["remote", "add", "origin", address]);
        let location = git.open(&work).unwrap();
        if way == "http" {
            // Git's own push waits as long
            run_git(&work, &["push", "--quiet", "origin", "main:by-git"]);
        }
        let begun = Instant::now();
        git.push(&location, "main", Some("origin"), profiles).unwrap_or_else(|error| panic!("{way}: {error:#}"));
        assert!(begun.elapsed().as_secs_f64() > SILENCE, "{way}: the server was not silent: the test shows nothing");
        assert_eq!(tip(&bare, "main"), tip(&work, "main"), "{way}");
        run_git(&bare, &["fsck", "--strict"]);
    });
}

#[test]
fn cancel_ends_the_wait_for_a_silent_server_at_once_and_says_what_is_known() {
    gated!();
    let _limit = EndsIn5Minutes::begin("cancel_ends_the_wait_for_a_silent_server_at_once_and_says_what_is_known");
    with_each_way(|way, server, address, git, profiles| {
        let scratch = Scratch::new("at_work_cancel");
        let bare = server.bare("a");
        let mark = scratch.path("checking");
        harness::write_hook(
            &bare,
            "pre-receive",
            &format!("#!/bin/sh\n: > '{}'\nsleep {SILENCE}\n", mark.display().to_string().replace('\\', "/")),
        );
        let work = scratch.work("work");
        run_git(&work, &["remote", "add", "origin", address]);
        let location = git.open(&work).unwrap();
        let cancel = Cancel::new();
        let (error, waited) = std::thread::scope(|scope| {
            let canceller = scope.spawn(|| {
                let begun = Instant::now();
                while !mark.exists() && begun.elapsed() < Duration::from_secs(20) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                std::thread::sleep(Duration::from_millis(200));
                cancel.cancel();
                Instant::now()
            });
            let ended = git.push_with_progress(&location, "main", Some("origin"), None, &cancel, profiles);
            let returned = Instant::now();
            (ended, returned.saturating_duration_since(canceller.join().unwrap()))
        });
        let error = format!("{:#}", error.expect_err(way));
        // (the promise is 100 ms; the rest is for a busy machine)
        assert!(waited < Duration::from_millis(500), "{way}: {waited:?} after the cancel: {error}");
        assert!(error.contains("it may have reached the remote"), "{way}: {error}");
        assert!(!error.contains("Nothing was changed"), "{way}: {error}");
    });
}

/// The servers' Git is silent before the pack of a fetch while this lives. (They read the harness's own global settings, the
/// only place where Git takes this one from; so one test at a time.)
struct Counting {
    _alone: std::sync::MutexGuard<'static, ()>,
}

impl Counting {
    fn begin(scratch: &Scratch) -> Counting {
        static ALONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let alone = ALONE.lock().unwrap_or_else(|broken| broken.into_inner());
        let hook = scratch.path("count.sh");
        std::fs::write(&hook, format!("#!/bin/sh\nsleep {SILENCE}\nexec \"$@\"\n")).unwrap();
        let hook = format!("sh '{}'", hook.display().to_string().replace('\\', "/"));
        run_git(&scratch.dir, &["config", "--global", "uploadpack.packObjectsHook", &hook]);
        Counting { _alone: alone }
    }
}

impl Drop for Counting {
    fn drop(&mut self) {
        let _ = harness::try_git(&init().root, &["config", "--global", "--unset-all", "uploadpack.packObjectsHook"]);
    }
}

#[test]
fn a_clone_waits_while_the_server_counts() {
    gated!();
    let _limit = EndsIn5Minutes::begin("a_clone_waits_while_the_server_counts");
    with_each_way(|way, server, address, git, profiles| {
        let scratch = Scratch::new("at_work_clone");
        let bare = server.bare("a");
        let seed = scratch.work("seed");
        run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
        let _counting = Counting::begin(&scratch);
        if way == "http" {
            // Git's own clone waits as long
            run_git(&scratch.dir, &["clone", "--quiet", address, "by-git"]);
        }
        let to = scratch.path("clone");
        let begun = Instant::now();
        git.clone_repository(address, &to, &Cancel::new(), profiles.map(|profiles| &profiles["origin"]))
            .unwrap_or_else(|error| panic!("{way}: {error:#}"));
        assert!(begun.elapsed().as_secs_f64() > SILENCE, "{way}: the server was not silent: the test shows nothing");
        assert_eq!(tip(&to, "HEAD"), tip(&seed, "main"), "{way}");
        run_git(&to, &["fsck", "--strict"]);
    });
}

/// The same through the person's own ssh program, which has pipes and a limit of its own.
#[cfg(unix)]
#[test]
fn a_clone_through_an_ssh_program_waits_while_the_server_counts() {
    use std::os::unix::fs::PermissionsExt;
    gated!();
    let _limit = EndsIn5Minutes::begin("a_clone_through_an_ssh_program_waits_while_the_server_counts");
    let servers = &init().servers;
    let server = &*servers.ssh_ed25519;
    let scratch = Scratch::new("at_work_program");
    let bare = server.bare("a");
    let seed = scratch.work("seed");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let (known, config, program) = (scratch.path("known_hosts"), scratch.path("config"), scratch.path("own-ssh"));
    std::fs::write(&known, format!("[127.0.0.1]:{} {}\n", server.port, servers.host_public_key(false))).unwrap();
    let text = format!(
        "Host *\n  IdentityFile \"{}\"\n  IdentitiesOnly yes\n  IdentityAgent none\n  UserKnownHostsFile \"{}\"\n  \
         GlobalKnownHostsFile /dev/null\n  StrictHostKeyChecking yes\n  BatchMode yes\n",
        servers.keys.ed25519.display(),
        known.display()
    );
    std::fs::write(&config, text).unwrap();
    let real = harness::no_ssh::real_ssh().expect("NOT RUN: this test needs an OpenSSH client");
    let started = scratch.path("started");
    let text =
        format!("#!/bin/sh\n: > '{}'\nexec '{}' -F '{}' \"$@\"\n", started.display(), real.display(), config.display());
    std::fs::write(&program, text).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut variables = engine_variables();
    variables.push(("GIT_SSH".to_string(), program.display().to_string()));
    let git = harness::git(variables);
    git.set_network_timeouts(LIMIT, LIMIT);
    let _counting = Counting::begin(&scratch);
    let to = scratch.path("clone");
    let begun = Instant::now();
    git.clone_repository(&format!("ssh://git@127.0.0.1:{}/a.git", server.port), &to, &Cancel::new(), None)
        .unwrap_or_else(|error| panic!("{error:#}"));
    assert!(started.exists(), "the program was not used");
    assert!(begun.elapsed().as_secs_f64() > SILENCE, "the server was not silent: the test shows nothing");
    assert_eq!(tip(&to, "HEAD"), tip(&seed, "main"));
}
