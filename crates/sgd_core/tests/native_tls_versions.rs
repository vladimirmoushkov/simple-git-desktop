//! Which versions of TLS a connection takes, with Git 2.56.1 as the twin: against servers that speak one version only, without
//! `http.sslVersion` and with each of its values. On Windows Git is asked with both of its TLS libraries (`http.sslBackend`).
//!
//! Gated by `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, on 127.0.0.1 only, like `native_transport.rs`.

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, run_git, serial, try_git};
use sgd_core::{Cancel, untrusted_certificate};
use std::path::Path;
use std::process::Command;

const VERSIONS: [&str; 4] = ["1.0", "1.1", "1.2", "1.3"];

/// What this computer and its Git allow, for whoever reads the rows below.
fn show_the_computer(work: &Path) {
    let say = |program: &str, args: &[&str]| {
        let said = match Command::new(program).args(args).output() {
            Ok(done) => String::from_utf8_lossy(&[done.stdout, done.stderr].concat()).into_owned(),
            Err(error) => error.to_string(),
        };
        for line in said.lines().filter(|line| !line.trim().is_empty()) {
            println!("EVIDENCE|{}|{}", args.join(" "), line.trim());
        }
    };
    println!("EVIDENCE|{}", run_git(work, &["version", "--build-options"]).replace('\n', " / "));
    if cfg!(windows) {
        const KEY: &str = r"HKLM\SYSTEM\CurrentControlSet\Control\SecurityProviders\SCHANNEL\Protocols";
        say("reg", &["query", KEY, "/s"]);
        say("cmd", &["/c", "ver"]);
    }
}

/// Whether the client and the server found a version that both speak. What the client says of the certificate comes later.
/// A setting can only ask for more than TLS 1.2, which is the engine's own limit: the older words of Git take nothing off it.
/// With the TLS of Windows they do for Git, where Windows still has the old versions (known difference).
#[test]
fn a_server_that_speaks_one_version_of_tls() {
    if !harness::enabled() {
        println!("SKIPPED: set {} = 1 to run the transport tests", harness::GATE);
        return;
    }
    let _serial = serial();
    let scratch = Scratch::new("tls-versions");
    let work = scratch.work("work");
    show_the_computer(&work);
    let (cert, key, _) = harness::certificate("tls-versions");
    let (cert, key) = (cert.display().to_string(), key.display().to_string());
    let backends: &[&str] = if cfg!(windows) { &["schannel", "openssl"] } else { &[""] };
    for version in VERSIONS {
        let extra = ["--tls-cert", &cert, "--tls-key", &key, "--tls-version", version];
        let server = harness::backend(&format!("tls-{version}"), &extra);
        let bare = server.bare("r");
        run_git(&work, &["push", "-q", bare.to_str().unwrap(), "main"]);
        let url = format!("https://localhost:{}/r.git", server.port);
        for setting in ["", "sslv2", "sslv3", "tlsv1", "tlsv1.0", "tlsv1.1", "tlsv1.2", "tlsv1.3"] {
            let least = if setting == "tlsv1.3" { "1.3" } else { "1.2" };
            for backend in backends {
                let chosen = format!("http.sslBackend={backend}");
                let wanted = format!("http.sslVersion={setting}");
                let mut args = vec!["-c", "http.sslVerify=false", "-c", "http.schannelCheckRevoke=false"];
                args.extend(if backend.is_empty() { vec![] } else { vec!["-c", chosen.as_str()] });
                args.extend(if setting.is_empty() { vec![] } else { vec!["-c", wanted.as_str()] });
                let (went, said) = try_git(&work, &[&args[..], &["ls-remote", &url]].concat());
                let said = if went { String::new() } else { said.replace('\n', " / ") };
                println!("EVIDENCE|server {version}|sslVersion {setting:7}|Git {backend:8}|{went}|{said}");
                let takes_older = *backend == "schannel" && setting < "tlsv1.2" && !setting.is_empty();
                assert!(
                    cfg!(target_os = "macos") || takes_older || went == (version >= least),
                    "{version}, {setting}, {backend}: Git: {said}"
                );
            }
            let global = scratch.path("global");
            let line = if setting.is_empty() { "" } else { setting };
            std::fs::write(&global, format!("[http]\n\tsslVersion = {line}\n")).unwrap();
            let mut variables = harness::engine_variables();
            variables.push(("GIT_CONFIG_GLOBAL".to_string(), global.display().to_string()));
            let to = scratch.path("cloned");
            harness::remove_all(&to);
            let done = harness::git(variables).clone_repository(&url, &to, &Cancel::new(), None);
            // (it asks about the certificate of the tests only when the handshake is done)
            let met = done.as_ref().map_or_else(|error| untrusted_certificate(error).is_some(), |_| true);
            let said = done.err().map(|error| format!("{error:#}").replace('\n', " / ")).unwrap_or_default();
            println!("EVIDENCE|server {version}|sslVersion {setting:7}|ours        |{met}|{said}");
            assert_eq!(met, version >= least, "{version}, {setting}: {said}");
            let named = said.contains("http.sslVersion allows no version of TLS before 1.3");
            assert_eq!(named, !met && least == "1.3", "{version}, {setting}: {said}");
            let told = said.contains("no version of TLS in common: Simple Git Desktop takes 1.2 and later");
            assert_eq!(told, !met && least == "1.2", "{version}, {setting}: {said}");
        }
    }
}
