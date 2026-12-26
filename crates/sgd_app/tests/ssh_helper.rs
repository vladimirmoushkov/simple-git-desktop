//! The app started as ssh's helper (`SSH_ASKPASS`): `main` answers before anything else of the app runs. Started by
//! somebody else, without the channel and the token of a running operation, it says nothing and fails.

use std::path::PathBuf;
use std::process::Command;

/// The app's executable. (Asked for at run time: a check for another system than the host's has no such name when it
/// compiles.)
fn app() -> PathBuf {
    std::env::var_os("CARGO_BIN_EXE_simple-git-desktop").expect("run this test with `cargo test`").into()
}

/// Held by each test: a program that one of them has just copied cannot be started ("text file busy") while a process that the
/// other one starts at that moment still has the copy open for writing.
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn the_app_started_as_the_helper_without_a_valid_token_prints_nothing_and_touches_nothing() {
    let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = std::env::temp_dir().join(format!("sgd-ssh-helper-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    for (channel, token) in [
        ("/none/s", Some("0123")),
        ("/none/s", None),
        ("", Some("")),
        ("relative", Some("1")),
        (r"\\.\pipe\sgd-ask-none", Some("1")),
    ] {
        let mut helper = Command::new(app());
        // (no display: an app that went on to its window would fail in another way, with a message)
        helper
            .arg("git@example.invalid's password: ")
            .env_clear()
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .envs(std::env::var_os("SystemRoot").map(|root| ("SystemRoot", root)))
            .env("SIMPLE_GIT_DESKTOP_ASKPASS", channel);
        if let Some(token) = token {
            helper.env("SIMPLE_GIT_DESKTOP_ASKPASS_TOKEN", token);
        }
        let output = helper.output().unwrap();
        let said = (output.status.code(), output.stdout.len(), output.stderr.len());
        assert_eq!(said, (Some(1), 0, 0), "{channel} {token:?}");
        assert_eq!(std::fs::read_dir(&home).unwrap().count(), 0, "a file was written");
    }
    std::fs::remove_dir(&home).unwrap();
}

// ---- a whole question, through the app's own executable --------------------------------------------------------------

/// Where the stand-in for ssh writes what the app answered. Its presence makes this program the stand-in.
const SEEN: &str = "SGD_TEST_SSH_SEEN";

/// This program is also a stand-in for ssh, which asks for a password as OpenSSH does and writes the answer down. It takes
/// the app's answer from a pipe, as ssh does. (On Windows the release build of the app has no console.)
#[used]
#[cfg_attr(target_os = "linux", unsafe(link_section = ".init_array"))]
#[cfg_attr(target_os = "macos", unsafe(link_section = "__DATA,__mod_init_func"))]
#[cfg_attr(windows, unsafe(link_section = ".CRT$XCU"))]
static STAND_IN: extern "C" fn() = {
    extern "C" fn ssh() {
        let Some(seen) = std::env::var_os(SEEN) else { return };
        let first = std::env::args().nth(1).unwrap_or_default();
        if first == "-V" {
            eprintln!("OpenSSH_9.6p1, OpenSSL 3.0.13");
        }
        if first == "-V" || first == "-G" {
            std::process::exit(0);
        }
        let helper = std::env::var_os("SSH_ASKPASS").expect("no helper was named");
        let output = Command::new(helper).arg("git@example.invalid's password: ").output().unwrap();
        std::fs::write(seen, format!("{:?} {:?}", output.status.code(), String::from_utf8_lossy(&output.stdout)))
            .unwrap();
        std::process::exit(255);
    }
    ssh
};

#[test]
fn the_apps_answer_reaches_the_ssh_that_asked() {
    let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let folder = tempfile::tempdir().unwrap();
    let repository = folder.path().join("work");
    for name in ["objects", "refs/heads"] {
        std::fs::create_dir_all(repository.join(".git").join(name)).unwrap();
    }
    std::fs::write(repository.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    let config = "[core]\n\trepositoryformatversion = 0\n\tbare = false\n[remote \"origin\"]\n\turl = \
                  ssh://git@example.invalid/a.git\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n";
    std::fs::write(repository.join(".git/config"), config).unwrap();
    let home = folder.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let program = folder.path().join(if cfg!(windows) { "ssh.exe" } else { "ssh" });
    std::fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
    let seen = folder.path().join("seen");
    let text = |path: &std::path::Path| path.to_str().unwrap().to_string();
    let none = text(&folder.path().join("none"));
    let git = sgd_core::Git::native([
        ("GIT_SSH".to_string(), text(&program)),
        (SEEN.to_string(), text(&seen)),
        ("HOME".to_string(), text(&home)),
        ("USERPROFILE".to_string(), text(&home)),
        ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
        ("GIT_CONFIG_GLOBAL".to_string(), none),
        ("SSH_ASKPASS".to_string(), String::new()),
    ]);
    git.set_ssh_question_helper(&app());
    let location = git.open(&repository).unwrap();
    let fetch = || git.fetch(&location, &sgd_core::Cancel::new(), None).map(|_| ()).unwrap_err();
    let error = fetch();
    let question = sgd_core::ssh_question(&error).unwrap_or_else(|| panic!("{error:#}")).clone();
    assert!(!seen.exists(), "ssh was not ended by its unanswered question");
    git.answer_ssh_question_with(&question, "pass w\u{f6}rd");
    let _ = fetch();
    assert_eq!(std::fs::read_to_string(&seen).unwrap(), "Some(0) \"pass w\u{f6}rd\\n\"");
}
