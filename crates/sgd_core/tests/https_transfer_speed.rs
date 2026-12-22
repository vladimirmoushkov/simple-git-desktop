//! How long fetch (one new commit of 10 files, and nothing new) and push (one commit of 10 files) take over HTTPS, in a
//! repository of 1,000 files and 100 commits. The server is the transport tests' own, on 127.0.0.1 (Python in front of
//! `git http-backend`, with a test certificate and no sign-in), so both sides share the server's time and the network
//! costs nothing: a ratio says what the two clients differ by, and less than a ratio against a real server would.
//!
//! Git runs with `-c http.sslBackend=openssl -c http.sslCAInfo=<the test authority>`; the engine trusts the server's
//! certificate as a person's trust in the app does. No credential helper and no saved sign-in is read by either. See
//! `cells_speed/transfer.rs` for what is timed and `cells_speed/mod.rs` for the pairs and the variables.
//!
//! Needs `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, Python 3 (with what the transport tests need) and openssl, and
//! prints `SKIPPED` without the variable. Run with `cargo test --test https_transfer_speed -- --ignored --nocapture`.
//! Result lines: `EVIDENCE|speed https-fetch|...`, `https-fetch-nothing` and `https-push`.
#![cfg(windows)]

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_transport/harness.rs"]
mod harness;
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

    fn list(&self, _: &str) -> Result<Vec<(String, StoredCredential)>, String> {
        Ok(Vec::new())
    }
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn fetching_and_pushing_over_https_against_git() {
    if !harness::enabled() {
        println!("SKIPPED: set {} = 1 to measure over HTTPS", harness::GATE);
        return;
    }
    let _serial = harness::serial();
    common::git_executable();
    harness::init();
    let (certificate, key, der) = harness::certificate("cells-tls");
    let authority = certificate.parent().expect("a folder").join("ca.pem");
    let server = harness::backend(
        "cells-https",
        &["--tls-cert", certificate.to_str().unwrap(), "--tls-key", key.to_str().unwrap()],
    );
    let port = server.port;
    let options: Vec<String> = [
        "-c".to_string(),
        "http.sslBackend=openssl".to_string(),
        "-c".to_string(),
        format!("http.sslCAInfo={}", authority.display().to_string().replace('\\', "/")),
        "-c".to_string(),
        "credential.helper=".to_string(),
    ]
    .to_vec();
    let mut ratios = Vec::new();
    for (files, _) in sizes(&[(1_000, 0)]) {
        for op in [Op::Fetch, Op::FetchNothing, Op::Push] {
            // a new pair of server repositories for every operation
            let remotes = |side: &Path| {
                let which = side.file_name().expect("a side").to_string_lossy().into_owned();
                let name = format!("{which}-{}", op.name());
                Remote { bare: server.bare(&name), url: format!("https://localhost:{port}/{name}.git") }
            };
            let der = der.clone();
            let engine = move |time: i64| -> Git {
                let mut variables = base_variables();
                variables.extend(dated(time));
                variables.extend(harness::engine_variables());
                let git = Git::native(variables);
                git.set_credential_store(Arc::new(NoSignIns));
                git.trust_certificate("localhost", port, &std::fs::read(&der).expect("the certificate"));
                git
            };
            let mut case = Transfer::new(op, files, remotes, options.clone(), Box::new(engine));
            ratios.push(measure(&format!("https-{}", op.name()), &format!("files={files} changed=10"), &mut case));
        }
    }
    verdict(&ratios);
}
