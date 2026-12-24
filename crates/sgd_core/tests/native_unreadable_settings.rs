//! Settings and variables that the network engine refuses by name (an SSH program, a client certificate, a certificate
//! authority, a protocol that is not allowed) and whose value is not UTF-8 text. Such a value is set: it counted as unset, and
//! the connection was made as if nobody had asked for anything.
//!
//! Each case runs in a child process, as a variable belongs to the whole process. Nothing may reach the server.
#![cfg(unix)]

mod common;

use common::Sandbox;
use sgd_core::{Cancel, network_refused};
use std::ffi::OsStr;
use std::net::TcpListener;
use std::os::unix::ffi::OsStrExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const CHILD: &str = "SGD_UNREADABLE_CHILD";

#[test]
fn a_setting_that_is_not_utf8_is_refused_by_name_and_nothing_is_sent() {
    // the name in the refusal, the scheme of the address, a variable's value, a part of the configuration
    let value = b"n\xf6ver";
    let variables: [(&str, &str); 8] = [
        ("GIT_SSH_COMMAND", "ssh"),
        ("GIT_SSH", "ssh"),
        ("GIT_SSL_CERT", "http"),
        ("GIT_SSL_KEY", "http"),
        ("GIT_SSL_CAINFO", "http"),
        ("GIT_SSL_CAPATH", "http"),
        ("GIT_SSL_NO_VERIFY", "http"),
        ("GIT_PROTOCOL_FROM_USER", "http"),
    ];
    let settings: [(&str, &str, &[u8]); 9] = [
        ("protocol.http.allow", "http", b"[protocol \"http\"]\nallow = n\xf6ver\n[protocol]\nallow = always\n"),
        ("protocol.allow", "http", b"[protocol]\nallow = n\xf6ver\n"),
        // (a word Git does not know ends it too)
        ("protocol.http.allow", "http", b"[protocol \"http\"]\nallow = maybe\n"),
        ("http.sslVerify", "http", b"[http]\nsslVerify = f\xe4lse\n"),
        ("http.sslCert", "http", b"[http]\nsslCert = /k\xf6y.pem\n"),
        ("http.sslCAInfo", "http", b"[http]\nsslCAInfo = /k\xf6y.pem\n"),
        ("http.extraHeader", "http", b"[http]\nextraHeader = X-One: \xf6\n"),
        ("core.sshCommand", "ssh", b"[core]\nsshCommand = /k\xf6y -v\n"),
        ("push.recurseSubmodules", "http", b"[push]\nrecurseSubmodules = ch\xf6ck\n"),
    ];
    let mut failed = Vec::new();
    let mut run = |setting: &str, scheme: &str, variable: Option<&str>, text: &[u8]| {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "unreadable_child", "--nocapture"]).env(CHILD, setting).env("SGD_SCHEME", scheme);
        command.env(common::no_ssh::KEEP_VARIABLES, "1");
        command.env("SGD_CONFIG_HEX", text.iter().map(|byte| format!("{byte:02x}")).collect::<String>());
        if let Some(name) = variable {
            command.env(name, OsStr::from_bytes(value));
        }
        let output = command.output().unwrap();
        let said = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        if !output.status.success() || !said.contains("child done") {
            failed.push(format!("{setting} ({}): {said}", if variable.is_some() { "variable" } else { "setting" }));
        }
    };
    for (name, scheme) in variables {
        // (Git reads this one only where a setting says "user")
        let text: &[u8] = if name == "GIT_PROTOCOL_FROM_USER" { b"[protocol]\nallow = user\n" } else { b"" };
        run(name, scheme, Some(name), text);
    }
    for (setting, scheme, text) in settings {
        run(setting, scheme, None, text);
    }
    // the control: with none of them the child does connect
    run("", "http", None, b"");
    assert!(failed.is_empty(), "{} failed:\n{}", failed.len(), failed.join("\n"));
}

#[test]
fn unreadable_child() {
    let Ok(expected) = std::env::var(CHILD) else { return };
    let sandbox = Sandbox::new("unreadable_child");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let connections = Arc::new(AtomicUsize::new(0));
    let counted = connections.clone();
    std::thread::spawn(move || {
        for _ in listener.incoming() {
            counted.fetch_add(1, Ordering::SeqCst);
        }
    });
    let repo = sandbox.init("repo");
    sandbox.commit(&repo, "one");
    let address = format!("{}://127.0.0.1:{port}/a.git", std::env::var("SGD_SCHEME").unwrap());
    common::run(&repo, &["remote", "add", "origin", &address]);
    let hex = std::env::var("SGD_CONFIG_HEX").unwrap();
    let file = repo.join(".git").join("config");
    let mut text = std::fs::read(&file).unwrap();
    text.extend((0..hex.len()).step_by(2).map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap()));
    std::fs::write(&file, text).unwrap();
    let git = common::native(Vec::new());
    let location = git.open(&repo).unwrap();
    let push = git.push(&location, "main", Some("origin"), None);
    let fetch = git.fetch(&location, &Cancel::new(), None);
    if expected.is_empty() {
        assert!(push.is_err() && fetch.is_err() && connections.load(Ordering::SeqCst) >= 2, "{push:?} {fetch:?}");
    } else {
        // (a setting of pushes says nothing about a fetch)
        let results = if expected.starts_with("push.") { vec![push] } else { vec![push, fetch] };
        for result in results {
            let error = result.unwrap_err();
            assert_eq!(network_refused(&error).unwrap_or_else(|| panic!("{error:#}")).setting, expected, "{error:#}");
        }
        if !expected.starts_with("push.") {
            assert_eq!(connections.load(Ordering::SeqCst), 0);
        }
    }
    println!("child done");
}
