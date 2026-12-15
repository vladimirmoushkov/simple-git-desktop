//! The G2 review's findings about the network engine, as tests against odd servers (`native_transport/fixture_server.py`),
//! local repositories and the installed Git as the oracle. Same rules as `native_transport.rs`: gated by
//! `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, every engine call under `no_launch`, a fake credential store, nothing of the
//! owner's credentials, SSH setup or certificate store.
//!
//! One test per finding (the review's numbers in the names' comments): each was written so that it fails on the code
//! the review looked at (`06599d1`) and passes on the fix.
#![cfg(windows)]

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{PASSWORD, Scratch, USER, commit, count_launches, init, run_git, serial};
use sgd_core::{
    Cancel, CredentialStore, Git, SignInReason, StoredCredential, is_cancelled, needs_sign_in, network_refused,
    untrusted_certificate,
};
use std::path::Path;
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
    Git::native(Vec::new())
}

/// Runs the engine's `body`: no process may start and no command-line Git may be tried meanwhile.
fn no_launch<T>(body: impl FnOnce() -> T) -> T {
    let attempts = Git::cli_attempts_total();
    let (value, launched) = count_launches(body);
    assert_eq!(launched, 0, "the engine started a process");
    assert_eq!(Git::cli_attempts_total(), attempts, "the engine tried the command line");
    value
}

fn rev(dir: &Path, name: &str) -> String {
    run_git(dir, &["rev-parse", name])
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

    fn list(&self, prefix: &str) -> Result<Vec<(String, StoredCredential)>, String> {
        Ok(self.entries.lock().unwrap().iter().filter(|(known, _)| known.starts_with(prefix)).cloned().collect())
    }
}

/// The `auth=` values of the requests a fixture server saw.
fn requests(server: &harness::Server) -> Vec<String> {
    server.log_lines().into_iter().filter(|line| line.starts_with("REQ ")).collect()
}

// ---- 1: the Windows account goes to approved hosts only --------------------------------------------------------------

/// Finding 1. An address with an empty user and password (`%00:%00@`) made WinHTTP use the signed-in Windows account for
/// any server that asked for Negotiate. Now the account is sent only after the person approved that host. (The clone
/// dialog refuses such an address; a remote that already has it in its configuration does not go through that check.)
#[test]
fn a_server_that_asks_for_negotiate_gets_no_windows_account_before_it_is_approved() {
    gated!();
    let scratch = Scratch::new("g2_negotiate");
    let server = harness::fixture("negotiate", &["--mode", "negotiate"]);
    let address = format!("http://%00:%00@127.0.0.1:{}/a.git", server.port);
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", &address]);
    let git = engine();
    git.set_credential_store(Arc::new(FakeStore::default()));
    let location = git.open(&work).unwrap();

    let error = no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_err();
    let needed = needs_sign_in(&error).unwrap_or_else(|| panic!("not a sign-in error: {error:#}"));
    assert_eq!(needed.reason, SignInReason::WindowsAccountNotApproved, "{needed:?}");
    let seen = requests(&server);
    assert!(!seen.is_empty() && seen.iter().all(|line| line.ends_with("auth=none")), "credentials were sent: {seen:?}");

    // after the person approved the host, the account is offered
    git.approve_windows_sign_in("127.0.0.1");
    let _ = no_launch(|| git.fetch(&location, &Cancel::new(), None));
    let seen = requests(&server);
    assert!(
        seen.iter().any(|line| line.ends_with("auth=Negotiate") || line.ends_with("auth=NTLM")),
        "the approved host was not offered the Windows account: {seen:?}"
    );
}
