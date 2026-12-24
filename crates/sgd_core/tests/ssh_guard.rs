//! The guard of `common/no_ssh.rs`: a test that reaches for the machine's own `ssh` meets a stand-in, and fails.
#![cfg(unix)]

mod common;

use common::{Sandbox, no_ssh};
use std::process::Command;

const CHILD: &str = "SGD_SSH_GUARD_CHILD";

#[test]
fn a_test_that_reaches_for_the_machines_ssh_fails() {
    common::prepare();
    let run = |what: &str| {
        // (a record of its own, or this program's tests would fail as well)
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "guard_child", "--nocapture"])
            .env(CHILD, what)
            .env_remove("SGD_TEST_NO_SSH")
            .output()
            .unwrap();
        let said = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(said.contains("child ran"), "{said}");
        (output.status.success(), said)
    };
    let (passed, said) = run("nothing");
    assert!(passed, "{said}");
    for what in ["directly", "through git"] {
        let (passed, said) = run(what);
        assert!(!passed && said.contains("a test reached for the machine's own ssh"), "{what}: {said}");
    }
}

#[test]
fn guard_child() {
    let Ok(what) = std::env::var(CHILD) else { return };
    let sandbox = Sandbox::new("ssh_guard");
    match what.as_str() {
        "directly" => {
            let output = Command::new("ssh").arg("-V").output().unwrap();
            assert_eq!(output.status.code(), Some(97));
        }
        "through git" => {
            let work = sandbox.init("work");
            let address = "ssh://git@example.invalid/x.git";
            let output = common::command().current_dir(&work).args(["ls-remote", address]).output().unwrap();
            assert!(!output.status.success());
        }
        _ => {}
    }
    println!("child ran");
}

#[test]
fn the_real_client_is_not_the_stand_in() {
    common::prepare();
    if let Some(ssh) = no_ssh::real_ssh() {
        assert!(!ssh.parent().unwrap().ends_with(no_ssh::FOLDER), "{}", ssh.display());
    }
}
