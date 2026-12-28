//! The G2 recheck's blockers about the network engine, as tests against odd servers (`native_transport/fixture_server.py`):
//! N1 (a server's `Location` with a missing part ended the process), N2 (a password or header went to a server with
//! another certificate before the certificate was checked), finding 7 (what a push says once its pack is sent) and the
//! Windows account (nothing is sent before the person approved the server). Same rules as `native_g2.rs`: gated by
//! `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, no process started by the engine, a fake credential store, nothing of the
//! owner's credentials, SSH setup or certificate store.
//!
//! Each test was written to fail on the code the recheck looked at (`2bd99b4`) and to pass on the fix.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{PASSWORD, Scratch, USER, count_launches, init, run_git, serial};
use sgd_core::{
    Cancel, CredentialStore, Git, SignInReason, StoredCredential, certificate_changed, needs_sign_in, redirect_refused,
    timed_out,
};
use std::path::PathBuf;
use std::process::Command;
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

fn no_launch<T>(body: impl FnOnce() -> T) -> T {
    let attempts = Git::cli_attempts_total();
    let (value, launched) = count_launches(body);
    assert_eq!(launched, 0, "the engine started a process");
    assert_eq!(Git::cli_attempts_total(), attempts, "the engine tried the command line");
    value
}

#[derive(Debug, Default)]
struct FakeStore {
    entries: Mutex<Vec<(String, StoredCredential)>>,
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

fn requests(server: &harness::Server) -> Vec<String> {
    server.log_lines().into_iter().filter(|line| line.starts_with("REQ ")).collect()
}

// ---- N1: a Location with a missing part -----------------------------------------------------------------------------

/// The engine as the child process of the redirect cases has it: an empty program folder and an empty global
/// configuration, so that nothing of the machine is read.
fn isolated_engine() -> Git {
    let empty = std::env::temp_dir().join(format!("simplegit-redirect-empty-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    harness::git(vec![
        ("ProgramFiles".to_string(), empty.display().to_string()),
        ("LOCALAPPDATA".to_string(), empty.display().to_string()),
    ])
}

/// The child of the redirect cases: clones the address in `SGD_REDIRECT_URL` and says how it ended. A crash is a missing
/// `END`, and the parent fails the case.
#[test]
fn redirect_child_runner() {
    let Some(url) = std::env::var("SGD_REDIRECT_URL").ok() else { return };
    let target = PathBuf::from(std::env::var("SGD_REDIRECT_TARGET").unwrap());
    let git = isolated_engine();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        git.clone_repository(&url, &target, &Cancel::new(), None)
    }));
    match result {
        Ok(Ok(_)) => println!("RESULT cloned"),
        Ok(Err(error)) => match redirect_refused(&error) {
            Some(refused) => println!("RESULT refused to={}", refused.to.escape_default()),
            None => println!("RESULT other {}", format!("{error:#}").replace('\n', " | ")),
        },
        Err(_) => println!("RESULT panic"),
    }
    println!("END");
}

/// N1. `git_net_url_apply_redirect` compared the host, scheme and port of the new address without looking whether they
/// were there; `Location: foo/bar`, an empty one, `https:///x` and `foo://h/x` left one of them NULL, and the process
/// ended with an access violation. A missing part is a refusal now, in the wording of every other refusal, and the text
/// of a location is shown without control characters and with a limit.
#[test]
fn a_location_with_a_missing_part_is_refused_and_never_ends_the_process() {
    gated!();
    let scratch = Scratch::new("recheck_redirect");
    let root = init().root.clone();
    let config = root.join("redirect-child.gitconfig");
    std::fs::write(&config, "").unwrap();
    let long = format!("https://127.0.0.1/{}", "a".repeat(5000));
    let cases: Vec<(&str, String)> = vec![
        ("no scheme", "foo/bar".to_string()),
        ("empty", String::new()),
        ("no host", "https:///x".to_string()),
        ("other scheme", "foo://h/x".to_string()),
        ("only a colon", ":".to_string()),
        ("very long", long),
        ("control characters", "https://127.0.0.1:1/x\u{1}\u{1b}[31my".to_string()),
    ];
    for (index, (name, location)) in cases.iter().enumerate() {
        let hex: String = location.bytes().map(|byte| format!("{byte:02x}")).collect();
        let server = harness::fixture(&format!("redirect-odd-{index}"), &["--mode", "redirect", "--to-hex", &hex]);
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "redirect_child_runner", "--nocapture", "--test-threads=1"])
            .env("SGD_REDIRECT_URL", format!("http://127.0.0.1:{}/a.git", server.port))
            .env("SGD_REDIRECT_TARGET", scratch.path(&format!("clone-{index}")))
            .env("GIT_CONFIG_GLOBAL", &config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("run the child");
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(text.contains("\nEND"), "{name}: the child did not end its work (status {:?}): {text}", output.status);
        assert!(output.status.success(), "{name}: the child failed: {text}");
        // (libtest prints "test name ... " in front of the first line of output)
        let result = text.find("RESULT ").map(|at| text[at..].lines().next().unwrap_or_default()).unwrap_or_default();
        // WinHTTP itself rejects a response whose header holds control characters ("invalid or unrecognized response"):
        // that never reaches the redirect rule, and is no crash either. The other transports reach the rule, and show the
        // address without the characters (checked below).
        let rejected_by_winhttp = *name == "control characters" && result.starts_with("RESULT other");
        assert!(result.starts_with("RESULT refused") || rejected_by_winhttp, "{name}: not a refusal: {result}");
        assert!(
            !result.contains("\\u{1}") && !result.contains("\\u{1b}"),
            "{name}: a control character is shown: {result}"
        );
        assert!(result.len() < 400, "{name}: the address is shown without a limit ({} bytes)", result.len());
        assert!(requests(&server).len() <= 1, "{name}: more than the first request was sent: {:?}", requests(&server));
    }
}

// ---- N2: nothing goes to a server with another certificate -------------------------------------------------------

/// N2. WinHTTP sends a request again after the person accepted a certificate (its own checks are off for that), on a new
/// connection, and the engine checked the certificate of that connection only after the request was sent: a password
/// or an `http.extraHeader` went to whoever answered. Now the certificate is compared before anything is sent.
#[test]
fn a_header_is_not_sent_to_a_server_with_another_certificate_than_the_accepted_one() {
    gated!();
    let scratch = Scratch::new("recheck_cert_flip");
    let a = harness::certificate("recheck-cert-a");
    let b = harness::certificate("recheck-cert-b");
    let args: Vec<String> = [&a, &b]
        .iter()
        .flat_map(|(cert, key, _)| {
            ["--cert".to_string(), cert.display().to_string(), "--key".to_string(), key.display().to_string()]
        })
        .chain(["--mode".to_string(), "certflip".to_string()])
        .collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let server = harness::fixture("tls-flip", &args);
    let git = engine();
    git.set_credential_store(FakeStore::with(&format!("https://localhost:{}", server.port), USER, PASSWORD));
    // the person trusted the first certificate for this server and port, and no other
    git.trust_certificate("localhost", server.port, &std::fs::read(&a.2).unwrap());

    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", &format!("https://localhost:{}/a.git", server.port)]);
    run_git(&work, &["config", "http.extraHeader", "X-Sgd-Secret: header-for-the-first-server-only"]);
    let location = git.open(&work).unwrap();
    let error = no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_err();
    assert!(certificate_changed(&error).is_some(), "not a certificate-changed error: {error:#}");
    let seen = requests(&server);
    // WinHTTP shows the engine a certificate only after a first attempt, so nothing is sent on connection 0 either. The
    // other clients do: that is the server the person trusted. Every later connection shows the other certificate.
    let trusted = |line: &str| !cfg!(windows) && line.starts_with("REQ 0 ") && line.contains(" auth=none");
    assert!(
        seen.iter().all(|line| trusted(line) || (!line.contains("secret=yes") && line.ends_with("auth=none"))),
        "something was sent to a server with another certificate: {seen:?}"
    );
    assert!(
        server.log_lines().iter().any(|line| line.starts_with("CONN 1 cert=1")),
        "the fixture did not show the second certificate, so the case proved nothing: {:?}",
        server.log_lines()
    );
}

// ---- finding 7: the pack is out ----------------------------------------------------------------------------------

/// Finding 7. A timeout after the pack was sent said "Nothing was changed" (a typed timeout); the push may well have
/// reached the server. Now every failure after the pack says so, and to fetch.
#[test]
fn a_timeout_after_the_pack_was_sent_says_the_push_may_have_reached_the_server() {
    gated!();
    let scratch = Scratch::new("recheck_push_timeout");
    let servers = &init().servers;
    let bare = servers.http.bare("recheck-push-timeout");
    let seed = scratch.work("seed-timeout");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    // the server holds the answer back: its hook runs after the pack arrived and before the report is sent
    harness::write_hook(&bare, "pre-receive", "#!/bin/sh\nsleep 12\nexit 0\n");
    let git = engine();
    let target = scratch.path("clone");
    let address = format!("http://127.0.0.1:{}/recheck-push-timeout.git", servers.http.port);
    let location = no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), None)).unwrap();
    run_git(&target, &["commit", "--allow-empty", "-q", "-m", "to push"]);
    run_git(&target, &["branch", "--set-upstream-to=origin/main"]);

    git.set_network_timeouts(std::time::Duration::from_secs(5), std::time::Duration::from_secs(3));
    // (a server that checks a pack is given all the time it takes, unless a limit is set)
    git.set_server_work_limit(Some(std::time::Duration::from_secs(3)));
    let error = no_launch(|| git.push(&location, "main", None, None)).unwrap_err();
    let text = format!("{error:#}");
    assert!(text.contains("may or may not have reached the remote") && text.contains("Fetch"), "{text}");
    assert!(timed_out(&error).is_none(), "a typed timeout says nothing was changed: {text}");
    let end = sgd_core::PushEnd::TimedOut("127.0.0.1".into(), servers.http.port);
    assert_eq!(sgd_core::push_unsure(&error).map(|unsure| &unsure.end), Some(&end), "{text}");
    let first =
        format!("127.0.0.1:{} stopped answering; the push may have arrived. Fetch to check.", servers.http.port);
    assert_eq!(text.lines().next(), Some(first.as_str()));
    assert!(!text.contains("Nothing was changed"), "{text}");
}

// ---- the Windows account -----------------------------------------------------------------------------------------

/// Before the person approved the server, WinHTTP itself sent the first NTLM or Negotiate message. With
/// WinHTTP's own authentication off while no credential is set, the server's own `WWW-Authenticate` header is read, and no
/// `Authorization` header leaves before the approval.
#[test]
fn no_negotiate_message_leaves_before_the_server_is_approved_and_the_approval_names_scheme_and_port() {
    gated!();
    let scratch = Scratch::new("recheck_negotiate");
    let server = harness::fixture("recheck-negotiate", &["--mode", "negotiate"]);
    let origin = format!("http://127.0.0.1:{}", server.port);
    let address = format!("{origin}/a.git");
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", &address]);
    let git = engine();
    git.set_credential_store(Arc::new(FakeStore::default()));
    let location = git.open(&work).unwrap();

    let error = no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_err();
    // (outside Windows there is no account to approve: refused by name, native_challenges.rs)
    let account_asked = cfg!(windows).then_some(SignInReason::WindowsAccountNotApproved);
    assert_eq!(needs_sign_in(&error).map(|needed| needed.reason), account_asked, "{error:#}");
    let seen = requests(&server);
    assert!(!seen.is_empty() && seen.iter().all(|line| line.ends_with("auth=none")), "a message left: {seen:?}");

    // the same host on another port, and a bare host name, approve nothing here
    assert!(!git.approve_windows_sign_in("127.0.0.1"), "a bare host name is not an origin");
    assert!(git.approve_windows_sign_in(&format!("http://127.0.0.1:{}", server.port + 1)));
    let error = no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_err();
    assert_eq!(needs_sign_in(&error).map(|needed| needed.reason), account_asked, "{error:#}");
    assert!(requests(&server).iter().all(|line| line.ends_with("auth=none")));

    // the server's own origin: the account is offered now
    assert!(git.approve_windows_sign_in(&origin));
    let _ = no_launch(|| git.fetch(&location, &Cancel::new(), None));
    // (libgit2 is built without Kerberos and NTLM outside Windows, so there is no account to offer there)
    let offered = requests(&server).iter().any(|line| line.ends_with("auth=Negotiate"));
    assert_eq!(offered, cfg!(windows), "{:?}", requests(&server));
}

/// The same with SHA-256 names.
#[test]
fn with_sha256_names() {
    gated!();
    harness::again_with_sha256_names(&[]);
}
