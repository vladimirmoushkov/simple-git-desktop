//! R4 of the third recheck: a sign-in the person typed and ticked "Save" for is saved only after a request that carried
//! it got a success answer, as Git saves only after an HTTP 200. A `500`, a `403` or a dropped connection after the
//! sign-in saved it before. Each case runs the operation as the sign-in flow does (the typed sign-in is a session
//! credential), then asks for the save the way the flow does when the operation failed (`operation_succeeded` false).
//! Same rules as `native_g2.rs`: gated by `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, a fake store that is only memory.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{PASSWORD, Scratch, USER, count_launches, init, run_git, serial};
use sgd_core::{Cancel, CredentialStore, Git, SaveOutcome, StoredCredential};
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

#[derive(Debug, Default)]
struct Memory {
    entries: Mutex<Vec<(String, StoredCredential)>>,
}

impl CredentialStore for Memory {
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

    fn writable(&self) -> bool {
        true
    }

    fn save(&self, service: &str, credential: &StoredCredential) -> Result<(), String> {
        self.entries.lock().unwrap().push((service.to_string(), credential.clone()));
        Ok(())
    }
}

fn engine(store: &Arc<Memory>) -> Git {
    init();
    let git = harness::git(harness::engine_variables());
    git.set_credential_store(store.clone());
    git
}

/// A fetch of `address` with the typed sign-in; then the save the sign-in flow asks for. Returns the fetch's result as
/// text (empty for a success) and the outcome of the save.
fn fetch_then_save(
    address: &str,
    port: u16,
    scratch: &Scratch,
    operation_failed: bool,
) -> (String, SaveOutcome, usize) {
    let store = Arc::new(Memory::default());
    let git = engine(&store);
    let service = format!("http://127.0.0.1:{port}");
    git.set_session_credential(&service, USER, PASSWORD);
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", address]);
    let location = git.open(&work).unwrap();
    let attempts = Git::cli_attempts_total();
    let (result, launched) = count_launches(|| git.fetch(&location, &Cancel::new(), None));
    assert_eq!(launched, 0, "the engine started a process");
    assert_eq!(Git::cli_attempts_total(), attempts);
    assert_eq!(result.is_err(), operation_failed, "{result:?}");
    let outcome = git.save_session_sign_in(&service, USER, result.is_ok()).unwrap();
    let saved = store.entries.lock().unwrap().len();
    (result.err().map(|e| format!("{e:#}")).unwrap_or_default(), outcome, saved)
}

fn failing(name: &str, status: &str) -> (harness::Server, Scratch) {
    let scratch = Scratch::new(name);
    let server = harness::fixture(name, &["--mode", "authstatus", "--status", status]);
    (server, scratch)
}

#[test]
fn a_sign_in_the_server_answered_with_a_500_is_not_saved() {
    gated!();
    let (server, scratch) = failing("r4_500", "500");
    let address = format!("http://127.0.0.1:{}/a.git", server.port);
    let (error, outcome, saved) = fetch_then_save(&address, server.port, &scratch, true);
    assert_eq!((outcome, saved), (SaveOutcome::NotAccepted, 0), "{error}");
}

#[test]
fn a_sign_in_the_server_answered_with_a_403_is_not_saved() {
    gated!();
    let (server, scratch) = failing("r4_403", "403");
    let address = format!("http://127.0.0.1:{}/a.git", server.port);
    let (error, outcome, saved) = fetch_then_save(&address, server.port, &scratch, true);
    assert_eq!((outcome, saved), (SaveOutcome::NotAccepted, 0), "{error}");
}

#[test]
fn a_sign_in_after_which_the_connection_dropped_is_not_saved() {
    gated!();
    let (server, scratch) = failing("r4_drop", "0");
    let address = format!("http://127.0.0.1:{}/a.git", server.port);
    let (error, outcome, saved) = fetch_then_save(&address, server.port, &scratch, true);
    assert_eq!((outcome, saved), (SaveOutcome::NotAccepted, 0), "{error}");
}

/// A server that lets the sign-in in and sends data: it is saved, also when the operation is then reported as failed for
/// another reason (the flow asks with `operation_succeeded` false after a refused push, say), and also when it succeeded.
#[test]
fn a_sign_in_the_server_answered_with_data_is_saved() {
    gated!();
    let scratch = Scratch::new("r4_ok");
    let server = harness::backend("r4-ok", &["--user", USER, "--password", PASSWORD]);
    let bare = server.bare("r4-ok");
    let seed = scratch.work("seed");
    // a commit of its own: the seed and the work repository both start with `a.txt` and the same message, and with dates in
    // one second they are one commit, which the fetch would not have to download (no answer with data, nothing to save)
    harness::commit(&seed, "extra.txt", "extra\n", "extra");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main:main"]);
    let address = format!("http://127.0.0.1:{}/r4-ok.git", server.port);
    let store = Arc::new(Memory::default());
    let git = engine(&store);
    let service = format!("http://127.0.0.1:{}", server.port);
    git.set_session_credential(&service, USER, PASSWORD);
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", &address]);
    let location = git.open(&work).unwrap();
    git.fetch(&location, &Cancel::new(), None).unwrap();
    // the objects came: the sign-in was accepted, whatever the operation's end is called afterwards
    assert_eq!(git.save_session_sign_in(&service, USER, false).unwrap(), SaveOutcome::Saved);
    assert_eq!(store.entries.lock().unwrap().len(), 1);
}

/// A push whose first POST was answered 401, and whose POST with the typed sign-in was answered 500 at once: the error is
/// the server's 500, not "failed to write final chunk: The parameter is incorrect" (the write failed because the server had
/// answered). Nothing is saved.
#[test]
fn a_push_the_server_answers_with_a_500_after_the_sign_in_shows_the_500() {
    gated!();
    let scratch = Scratch::new("push500");
    let server = harness::fixture("push500", &["--mode", "pushauth", "--status", "500"]);
    let address = format!("http://127.0.0.1:{}/a.git", server.port);
    let store = Arc::new(Memory::default());
    let git = engine(&store);
    let service = format!("http://127.0.0.1:{}", server.port);
    git.set_session_credential(&service, USER, PASSWORD);
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", &address]);
    let location = git.open(&work).unwrap();
    let error = format!("{:#}", git.push(&location, "main", Some("origin"), None).unwrap_err());
    assert!(!error.contains("final chunk") && !error.contains("parameter is incorrect"), "{error}");
    assert!(error.contains("500"), "the server's answer is not in the error: {error}");
    assert_eq!(git.save_session_sign_in(&service, USER, false).unwrap(), SaveOutcome::NotAccepted);
    assert!(store.entries.lock().unwrap().is_empty());
}
