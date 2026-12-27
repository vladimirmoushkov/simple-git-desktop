//! A first answer that redirects to a location ending in `/info/refs` with no query (`Location: /r.git/info/refs`) ended
//! the whole process with an access violation: libgit2's `remove_service_suffix` compared `url->query`, which is NULL
//! there. The third recheck (new finding 1) reproduced it for clone, fetch, push and Test connection, over http and
//! https. The operations run in a child process of this test binary, so that a crash fails the test instead of ending
//! the binary. Same rules as `native_g2.rs`: gated by `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, init, run_git, serial};
use sgd_core::Cancel;

const CHILD: &str = "SGD_REDIRECT_CRASH_CHILD";

macro_rules! gated {
    () => {
        if !harness::enabled() {
            println!("SKIPPED: set {} = 1 to run the transport tests", harness::GATE);
            return;
        }
        let _serial = serial();
    };
}

/// The test: starts this binary again for the operations below and wants it to end by itself.
#[test]
fn a_redirect_to_a_location_with_no_query_does_not_end_the_program() {
    gated!();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "the_operations_behind_a_redirect_with_no_query", "--nocapture", "--test-threads=1"])
        .env(CHILD, "1")
        .output()
        .expect("start the child");
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "the child ended with {:?}\n{text}", output.status.code());
    assert!(text.contains("redirect probe done"), "the child did not get to its end\n{text}");
}

/// The child: clone, fetch, push and Test connection, over http and https, against a server whose answer is a redirect to
/// `/a.git/info/refs`. Each ends with an error (the redirected path is not a repository), and nothing crashes.
#[test]
fn the_operations_behind_a_redirect_with_no_query() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let scratch = Scratch::new("redirect_crash");
    let (cert, key, der) = harness::certificate("redirect-crash");
    let plain = harness::fixture("redirect-crash-http", &["--mode", "redirect", "--to", "/a.git/info/refs"]);
    let secure = harness::fixture(
        "redirect-crash-https",
        &[
            "--mode",
            "redirect",
            "--to",
            "/a.git/info/refs",
            "--cert",
            cert.to_str().unwrap(),
            "--key",
            key.to_str().unwrap(),
        ],
    );
    init();
    let git = harness::git(harness::engine_variables());
    git.set_credential_store(std::sync::Arc::new(NoSignIns));
    git.trust_certificate("localhost", secure.port, &std::fs::read(&der).unwrap());
    for (name, address) in [
        ("http", format!("http://127.0.0.1:{}/a.git", plain.port)),
        ("https", format!("https://localhost:{}/a.git", secure.port)),
    ] {
        let target = scratch.path(&format!("clone-{name}"));
        let outcome = git.clone_repository(&address, &target, &Cancel::new(), None);
        println!("{name} clone: {:?}", outcome.as_ref().err().map(|e| format!("{e:#}")));
        assert!(outcome.is_err() && !target.exists());

        let work = scratch.work(&format!("work-{name}"));
        run_git(&work, &["remote", "add", "origin", &address]);
        let location = git.open(&work).unwrap();
        let outcome = git.fetch(&location, &Cancel::new(), None);
        println!("{name} fetch: {:?}", outcome.as_ref().err().map(|e| format!("{e:#}")));
        assert!(outcome.is_err());
        let outcome = git.push(&location, "main", Some("origin"), None);
        println!("{name} push: {:?}", outcome.as_ref().err().map(|e| format!("{e:#}")));
        assert!(outcome.is_err());
        let outcome = git.check_remote(&location, "origin", &Cancel::new(), None);
        println!("{name} test connection: {:?}", outcome.as_ref().err().map(|e| format!("{e:#}")));
        assert!(outcome.is_err());
    }
    println!("redirect probe done");
}

#[derive(Debug)]
struct NoSignIns;

impl sgd_core::CredentialStore for NoSignIns {
    fn find(&self, _: &str) -> Result<Option<sgd_core::StoredCredential>, String> {
        Ok(None)
    }
    fn names(&self, _: &str) -> Result<Vec<(String, String)>, String> {
        Ok(Vec::new())
    }

    fn read(&self, _: &str, _: &str) -> Result<Option<sgd_core::StoredCredential>, String> {
        Ok(None)
    }
}

/// Git refuses a redirect to an address that does not end with what was asked for ("unable to update url base from
/// redirection"), before anything else is sent. Ours guessed the rest of the address and sent the next request to a wrong
/// one (`/r.git/info/refs/info/refs?service=...`, then a POST to `.../git-upload-pack`).
#[test]
fn a_redirect_to_another_tail_is_refused_before_another_request_is_sent() {
    gated!();
    let scratch = Scratch::new("redirect_tail");
    init();
    let git = harness::git(harness::engine_variables());
    git.set_credential_store(std::sync::Arc::new(NoSignIns));
    for (name, target) in [
        ("no query", "/a.git/info/refs".to_string()),
        ("another place", "/elsewhere".to_string()),
        ("another service", "/a.git/info/refs?service=git-receive-pack".to_string()),
    ] {
        // for clone and fetch the service asked for is upload-pack; "another service" is wrong for them
        let server = harness::fixture("redirect-tail", &["--mode", "redirect", "--to", &target]);
        let address = format!("http://127.0.0.1:{}/a.git", server.port);
        let requests = || server.log_lines().iter().filter(|line| line.starts_with("REQ ")).count();
        let mut expected = 0;
        let mut check = |what: &str, outcome: anyhow::Result<()>| {
            let error = format!("{:#}", outcome.expect_err(&format!("{name}: {what} went on")));
            assert!(error.contains("unable to update url base from redirection"), "{name}: {what}: {error}");
            assert!(error.contains(&address), "{name}: {what}: the message does not say what was asked for: {error}");
            expected += 1;
            assert_eq!(requests(), expected, "{name}: {what}: more than the first request was sent");
        };
        let target_folder = scratch.path(&format!("clone-{}", name.replace(' ', "-")));
        check("clone", git.clone_repository(&address, &target_folder, &Cancel::new(), None).map(|_| ()));
        assert!(!target_folder.exists(), "{name}: the clone left its folder");
        let work = scratch.work(&format!("work-{}", name.replace(' ', "-")));
        run_git(&work, &["remote", "add", "origin", &address]);
        let location = git.open(&work).unwrap();
        check("fetch", git.fetch(&location, &Cancel::new(), None).map(|_| ()));
        check("check remote", git.check_remote(&location, "origin", &Cancel::new(), None).map(|_| ()));
        if name != "another service" {
            // a push asks for receive-pack: only a location that ends with that service is the right one there
            check("push", git.push(&location, "main", Some("origin"), None).map(|_| ()));
        }
    }
}
