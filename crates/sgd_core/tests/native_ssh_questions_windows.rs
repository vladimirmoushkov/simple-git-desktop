//! The questions of the ssh programs of Windows, asked through the app: Windows' own OpenSSH and the one of Git for
//! Windows, against the fixture's SSH server. (native_ssh_program.rs does it on Linux and macOS.)
//!
//! Neither ssh is started without `-F` and a known_hosts of the test. Needs `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`; says
//! `SKIPPED` without it.
#![cfg(windows)]

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, engine_variables, init, run_git, serial};
use sgd_core::{Cancel, Git, SshQuestionKind};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// This program is its own helper, as the app is: started by ssh it answers before the tests begin.
#[used]
#[unsafe(link_section = ".CRT$XCU")]
static HELPER: extern "C" fn() = {
    extern "C" fn answer() {
        if let Some(code) = sgd_core::answer_ssh_question() {
            std::process::exit(code);
        }
    }
    answer
};

macro_rules! gated {
    () => {
        if !harness::enabled() {
            println!("SKIPPED: set {} = 1 to run the transport tests", harness::GATE);
            return;
        }
        let _serial = serial();
    };
}

/// Both programs. On the build server both have to be there; elsewhere a missing one is named and left out.
fn programs() -> Vec<(&'static str, PathBuf)> {
    let folder = |name: &str| PathBuf::from(std::env::var_os(name).unwrap());
    let all = [
        ("Windows' own", folder("SystemRoot").join("System32\\OpenSSH\\ssh.exe")),
        ("Git for Windows'", folder("ProgramFiles").join("Git\\usr\\bin\\ssh.exe")),
    ];
    all.into_iter()
        .filter(|(name, program)| {
            let is_there = program.exists();
            assert!(is_there || std::env::var_os("GITHUB_ACTIONS").is_none(), "{name} ssh is not installed");
            if !is_there {
                println!("NOT RUN: {name} ssh is not installed");
            }
            is_there
        })
        .collect()
}

fn slashes(path: &Path) -> String {
    path.to_str().unwrap().replace('\\', "/")
}

/// An engine that starts `program` with a configuration of its own, and asks through a helper whose path has a blank, as
/// the installed app's may have.
fn asking(root: &Path, program: &Path, settings: &str) -> Git {
    std::fs::create_dir_all(root).unwrap();
    let port = init().servers.ssh_ed25519.port;
    let known = root.join("known_hosts");
    let key = init().servers.host_public_key(false);
    std::fs::write(&known, format!("[127.0.0.1]:{port} {key}\n")).unwrap();
    let config = root.join("config");
    let text = format!(
        "Host *\n{settings}  IdentitiesOnly yes\n  IdentityAgent none\n  UserKnownHostsFile \"{}\"\n  \
         GlobalKnownHostsFile \"{}\"\n  StrictHostKeyChecking ask\n",
        slashes(&known),
        slashes(&root.join("none"))
    );
    std::fs::write(&config, text).unwrap();
    let helper = root.join("an app").join("helper.exe");
    std::fs::create_dir_all(helper.parent().unwrap()).unwrap();
    std::fs::copy(std::env::current_exe().unwrap(), &helper).unwrap();
    let mut variables = engine_variables();
    let command = format!("\"{}\" -F \"{}\"", slashes(program), slashes(&config));
    variables.extend([("GIT_SSH_COMMAND".into(), command), ("SSH_ASKPASS".into(), String::new())]);
    let git = harness::git(variables);
    git.set_ssh_question_helper(&helper);
    git
}

/// The pipes of the questions, of this and any other app on the machine.
fn pipes() -> usize {
    let is_ours = |name: &std::ffi::OsStr| name.to_str().is_some_and(|name| name.starts_with("sgd-ask-"));
    std::fs::read_dir(r"\\.\pipe\").unwrap().flatten().filter(|entry| is_ours(&entry.file_name())).count()
}

fn come_to_no_pipe(what: &str) {
    let until = Instant::now() + Duration::from_secs(10);
    while pipes() > 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(pipes(), 0, "{what}: a pipe is left");
}

#[test]
fn a_host_key_and_a_password_are_asked_for_and_only_the_persons_answer_goes_back() {
    gated!();
    let scratch = Scratch::new("ssh_windows_password");
    let server = harness::ssh_backend("ssh-windows-password", &["--password", "right"]);
    let bare = server.bare("a");
    let work = scratch.work("work");
    run_git(&work, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    run_git(&work, &["remote", "add", "origin", &format!("ssh://git@127.0.0.1:{}/a.git", server.port)]);
    let log = || std::fs::read_to_string(&server.log).unwrap_or_default();
    let count = |line: &str| log().lines().filter(|found| found.starts_with(line)).count();
    for (number, (name, program)) in programs().into_iter().enumerate() {
        let settings = "  PreferredAuthentications password\n";
        let git = asking(&scratch.path(&format!("password{number}")), &program, settings);
        let fetch = || git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).map(|_| ());
        let asked = |error: &anyhow::Error| {
            sgd_core::ssh_question(error).unwrap_or_else(|| panic!("{name}: {error:#}")).clone()
        };
        let (right, wrong) = (count("password git ok"), count("password git wrong"));

        let error = fetch().unwrap_err();
        let key = sgd_core::unknown_host_key(&error).unwrap_or_else(|| panic!("{name}: {error:#}")).clone();
        assert_eq!((key.host.as_str(), key.port, key.key_type.as_str()), ("127.0.0.1", server.port, "ED25519"));
        git.trust_host_key(&key).unwrap();
        let question = asked(&fetch().unwrap_err());
        let kind = SshQuestionKind::Password { user: "git".into(), host: "127.0.0.1".into() };
        assert_eq!((question.kind.clone(), question.rejected), (kind, false), "{name}");
        assert_eq!(
            (count("password git ok"), count("password git wrong")),
            (right, wrong),
            "{name}: something was sent"
        );
        git.answer_ssh_question_with(&question, "wrong");
        assert!(asked(&fetch().unwrap_err()).rejected, "{name}");
        assert_eq!(count("password git wrong"), wrong + 1, "{name}: a refused password was sent again");
        git.answer_ssh_question_with(&question, "right");
        harness::name_launches(name, fetch).unwrap_or_else(|error| panic!("{name}: {error:#}"));
        assert_eq!(count("password git ok"), right + 1, "{name}");
        assert!(!log().contains("empty"), "{name}: {}", log());
        come_to_no_pipe(name);
    }
}

#[test]
fn a_passphrase_is_asked_for_and_opens_the_key() {
    gated!();
    let scratch = Scratch::new("ssh_windows_passphrase");
    let server = &init().servers.ssh_ed25519;
    let bare = server.bare("windows-passphrase");
    let source = scratch.work("source");
    run_git(&source, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let address = format!("ssh://git@127.0.0.1:{}/windows-passphrase.git", server.port);
    // (a copy that this user alone may read: OpenSSH refuses another)
    let key = scratch.path("locked key");
    std::fs::copy(&init().servers.keys.encrypted, &key).unwrap();
    let user = format!("{}:F", std::env::var("USERNAME").unwrap());
    let done = std::process::Command::new("icacls").arg(&key).args(["/inheritance:r", "/grant:r", &user]).output();
    assert!(done.unwrap().status.success());
    for (number, (name, program)) in programs().into_iter().enumerate() {
        let settings = format!("  PreferredAuthentications publickey\n  IdentityFile \"{}\"\n", slashes(&key));
        let git = asking(&scratch.path(&format!("client{number}")), &program, &settings);
        let ours = scratch.path(&format!("ours{number}"));
        let clone = || git.clone_repository(&address, &ours, &Cancel::new(), None);
        let needed = |error: &anyhow::Error| {
            sgd_core::needs_passphrase(error).unwrap_or_else(|| panic!("{name}: {error:#}")).clone()
        };
        let needs = needed(&clone().unwrap_err());
        assert!(!needs.rejected && needs.key_path.ends_with("locked key"), "{name}: {}", needs.key_path.display());
        git.set_ssh_passphrase(&needs.key_path, Some("wrong"));
        assert!(needed(&clone().unwrap_err()).rejected, "{name}");
        git.set_ssh_passphrase(&needs.key_path, Some(harness::PASSPHRASE));
        clone().unwrap_or_else(|error| panic!("{name}: {error:#}"));
        assert_eq!(run_git(&ours, &["rev-parse", "origin/main"]), run_git(&source, &["rev-parse", "main"]), "{name}");
        come_to_no_pipe(name);
    }
}
