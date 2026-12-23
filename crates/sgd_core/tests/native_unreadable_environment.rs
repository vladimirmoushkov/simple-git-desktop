//! Variables that are not UTF-8 text: the home folder, the account and the agent's socket. One is used as it is, or refused by
//! its name; it is never passed over for the next, which would name another folder or account. The variables of a process
//! are for all its threads, so the cases run in a child process of their own.
//!
//! Not on Windows, where a variable is UTF-16, and not on macOS, whose file systems hold no such name.
#![cfg(all(unix, not(target_os = "macos")))]

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, GitAuthentication, GitAuthenticationKind, network_refused};
use std::ffi::OsStr;
use std::net::TcpListener;
use std::os::unix::ffi::OsStrExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const CHILD: &str = "SGD_UNREADABLE_ENVIRONMENT_CHILD";

#[test]
fn a_variable_that_is_not_text_is_used_or_refused_never_passed_over() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "unreadable_environment_child", "--nocapture"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success() && said.contains("child done"), "{said}");
}

#[test]
fn unreadable_environment_child() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let sandbox = Sandbox::new("unreadable_environment");
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let connections = Arc::new(AtomicUsize::new(0));
    let count = connections.clone();
    std::thread::spawn(move || {
        for connection in server.incoming() {
            count.fetch_add(1, Ordering::SeqCst);
            drop(connection);
        }
    });
    let asked = || connections.swap(0, Ordering::SeqCst);
    let work = sandbox.init("work");
    sandbox.write(&work, "a.txt", "a\n");
    sandbox.commit(&work, "one");
    let odd = OsStr::from_bytes(b"j\xf6rg");
    let home = sandbox.root.join(odd);
    std::fs::create_dir(&home).unwrap();
    let git = common::native(Vec::new());
    let empty = sandbox.write(&sandbox.root, "gitconfig", "");
    // SAFETY: this process runs this test only, and its other thread reads no variable.
    unsafe {
        for name in ["USER", "USERNAME", "LOGNAME", "HOSTNAME", "EMAIL", "GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL"] {
            std::env::remove_var(name);
        }
        std::env::set_var("USER", odd);
        std::env::set_var("LOGNAME", "somebody-else");
        std::env::set_var("GIT_CONFIG_GLOBAL", &empty);
        std::env::set_var("SSH_AUTH_SOCK", home.join("agent"));
    }
    let location = git.open(&work).unwrap();
    let fetch = |address: &str| {
        run(&work, &["config", "remote.origin.url", address]);
        git.fetch(&location, &Cancel::new(), None)
    };
    run(&work, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
    let setting = |result: anyhow::Result<()>| {
        let error = result.unwrap_err();
        network_refused(&error).unwrap_or_else(|| panic!("{error:#}")).setting.clone()
    };

    run(&work, &["config", "user.name", "Ann"]);
    run(&work, &["config", "user.email", "ann@example.com"]);

    // the account of an address without one
    assert_eq!(setting(fetch(&format!("ssh://127.0.0.1:{port}/x.git"))), "USER");
    assert_eq!(asked(), 0);
    // with one, it does not matter
    let error = fetch(&format!("ssh://ann@127.0.0.1:{port}/x.git")).unwrap_err();
    assert_eq!(asked(), 1, "{error:#}");

    // the account a reflog names when no identity is set
    let source = sandbox.init("source");
    sandbox.write(&source, "b.txt", "b\n");
    sandbox.commit(&source, "two");
    let address = source.to_str().unwrap();
    for key in ["user.name", "user.email"] {
        common::command().current_dir(&work).args(["config", "--unset-all", key]).output().unwrap();
    }
    assert_eq!(setting(fetch(address)), "USER");
    assert!(!work.join(".git/refs/remotes/origin").exists());
    run(&work, &["config", "user.name", "Ann"]);
    run(&work, &["config", "user.email", "ann@example.com"]);
    fetch(address).unwrap();

    let mut agent = GitAuthentication::new(GitAuthenticationKind::OpenSshAgent);
    // (any program: it is looked at, not started)
    agent.client_path = Some(std::env::current_exe().unwrap().to_str().unwrap().to_string());
    agent.validate("ssh://ann@127.0.0.1/x.git").unwrap();

    // the home folder: `.gitconfig` and `.ssh` are there, so nothing is done without it
    // SAFETY: as above.
    unsafe { std::env::set_var("HOME", &home) };
    let served = sandbox.path(&["clone"]);
    // (an engine reads the variables once)
    let git = common::native(Vec::new());
    for address in [address.to_string(), format!("ssh://ann@127.0.0.1:{port}/x.git")] {
        let error = git.clone_repository(&address, &served, &Cancel::new(), None).unwrap_err();
        assert!(format!("{error:#}").contains("HOME"), "{error:#}");
        assert!(!served.exists(), "{address}: something was left");
        assert_eq!(asked(), 0, "{error:#}");
    }
    println!("child done");
}
