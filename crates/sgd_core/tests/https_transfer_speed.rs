//! How long fetch (one new commit of 10 files, and nothing new) and push (one commit of 10 files) take over HTTPS, in a
//! repository of 1,000 files and 100 commits. The server is the transport tests' script, on 127.0.0.1 (Python in front of
//! `git http-backend`, with a test certificate and no sign-in; `cells_speed/https_server.rs` starts it, without the
//! SSH servers of the transport tests' harness, which need Python's `paramiko`), so both sides share the server's time and the network
//! costs nothing: a ratio says what the two clients differ by, and less than a ratio against a real server would.
//!
//! Git runs with `-c http.sslCAInfo=<the test authority>` (on Windows also `-c http.sslBackend=openssl`); the engine trusts the server's
//! certificate as a person's trust in the app does. No credential helper and no saved sign-in is read by either. See
//! `cells_speed/transfer.rs` for what is timed and `cells_speed/mod.rs` for the pairs and the variables.
//!
//! Needs `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, Python 3 (`SGD_TEST_PYTHON` names another) and openssl, and
//! prints `SKIPPED` without the variable. Run with `cargo test --test https_transfer_speed -- --ignored --nocapture`.
//! Result lines: `EVIDENCE|speed https-fetch|...`, `https-fetch-nothing` and `https-push`.
#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "cells_speed/https_server.rs"]
mod https_server;
#[path = "native_local_writes/support.rs"]
mod support;
#[path = "cells_speed/transfer.rs"]
mod transfer;

use cells::*;
use sgd_core::{CredentialStore, Git, StoredCredential};
use std::path::Path;
use std::sync::Arc;
use support::*;
use transfer::*;

/// No saved sign-ins: the engine must not look in the machine's credential manager.
#[derive(Debug)]
struct NoSignIns;

impl CredentialStore for NoSignIns {
    fn find(&self, _: &str) -> Result<Option<StoredCredential>, String> {
        Ok(None)
    }

    fn names(&self, _: &str) -> Result<Vec<(String, String)>, String> {
        Ok(Vec::new())
    }

    fn read(&self, _: &str, _: &str) -> Result<Option<StoredCredential>, String> {
        Ok(None)
    }
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn fetching_and_pushing_over_https_against_git() {
    if !https_server::enabled() {
        println!("SKIPPED: set {} = 1 to measure over HTTPS", https_server::GATE);
        return;
    }
    let mut ratios = Vec::new();
    for (form, what, host, on_both, fast) in [
        (1, "localhost, the server on 127.0.0.1 only", "localhost", false, "0"),
        (2, "the same with fast fallback", "localhost", false, "1"),
        (3, "127.0.0.1", "127.0.0.1", false, "0"),
        (4, "localhost, the server on both", "localhost", true, "0"),
    ] {
        println!("FORM {form}: {what}");
        // SAFETY: a probe with one test.
        unsafe { std::env::set_var("SGD_PROBE_FAST", fast) };
        let server = https_server::Server::start(on_both);
        let (port, der) = (server.port, server.certificate.clone());
        let mut options: Vec<String> = vec![
            "-c".to_string(),
            format!("http.sslCAInfo={}", server.authority.display().to_string().replace('\\', "/")),
            "-c".to_string(),
            "credential.helper=".to_string(),
        ];
        if cfg!(windows) {
            options.extend(["-c".to_string(), "http.sslBackend=openssl".to_string()]);
        }
        for (files, _) in sizes(&[(1_000, 0)]) {
            for op in [Op::Fetch, Op::FetchNothing, Op::Push] {
                // a new pair of server repositories for every operation
                let remotes = |side: &Path| {
                    let which = side.file_name().expect("a side").to_string_lossy().into_owned();
                    let name = format!("{which}-{}-{form}", op.name());
                    Remote { bare: server.bare(&name), url: format!("https://{host}:{port}/{name}.git") }
                };
                let der = der.clone();
                let engine = move |time: i64| -> Git {
                    let mut variables = base_variables();
                    variables.extend(dated(time));
                    variables.extend(https_server::engine_variables());
                    let git = Git::native(variables);
                    git.set_credential_store(Arc::new(NoSignIns));
                    git.trust_certificate(host, port, &der);
                    git
                };
                let mut case = Transfer::new(op, files, remotes, options.clone(), Box::new(engine));
                ratios.push(measure(
                    &format!("https-{}", op.name()),
                    &format!("form={form} files={files} changed=10"),
                    &mut case,
                ));
            }
        }
    }
    verdict(&ratios);
}
