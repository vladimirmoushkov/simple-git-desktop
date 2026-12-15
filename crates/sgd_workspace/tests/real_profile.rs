//! The tests' Git environment never reaches the real profile. `GIT_CONFIG_GLOBAL` replaces only the global file, so a
//! `~/.config/git/config` (which the built-in engine refuses to open a repository under) and `~/.config/git/ignore`
//! would still reach every test of a machine that has them. `common` points `HOME` and `XDG_CONFIG_HOME` at the test
//! root. This test runs itself in a child process whose environment names a planted profile (a temporary folder, never
//! the real one) and checks that the built-in engine still opens a checkout and ignores the planted files.

mod common;

use std::path::Path;
use std::process::Command;

use common::Sandbox;
use sgd_core::Git;

const PROFILE: &str = "SGD_TEST_PLANTED_PROFILE";

#[test]
fn a_planted_profile_does_not_reach_the_workspace_harness() {
    match std::env::var_os(PROFILE) {
        None => parent(),
        Some(profile) => child(Path::new(&profile)),
    }
}

fn parent() {
    let sandbox = Sandbox::new("real_profile");
    let profile = sandbox.path(&["profile"]);
    let xdg = profile.join(".config");
    std::fs::create_dir_all(xdg.join("git")).unwrap();
    std::fs::write(xdg.join("git").join("config"), "[user]\n\tname = Planted Profile\n").unwrap();
    std::fs::write(xdg.join("git").join("ignore"), "*.planted\n").unwrap();
    std::fs::write(profile.join(".gitconfig"), "[user]\n\tname = Planted Home\n").unwrap();

    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_planted_profile_does_not_reach_the_workspace_harness", "--nocapture", "--test-threads=1"])
        .env(PROFILE, &profile)
        // The process environment of the child: the planted profile where the real one would be.
        .env("HOME", &profile)
        .env("USERPROFILE", &profile)
        .env("XDG_CONFIG_HOME", &xdg)
        .env_remove("GIT_CONFIG_GLOBAL")
        .output()
        .expect("start the child test process");
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "the child failed:\n{text}");
    assert!(text.contains("1 passed"), "the child did not run the test:\n{text}");
}

fn child(profile: &Path) {
    // The harness's environment is set up by the first use of `common`; it must replace the inherited profile.
    let git = common::git();
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from).expect("HOME");
    assert!(!home.starts_with(profile), "HOME still names the planted profile: {}", home.display());
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from).expect("XDG_CONFIG_HOME");
    assert!(!xdg.starts_with(profile), "XDG_CONFIG_HOME still names the planted profile: {}", xdg.display());
    assert!(std::env::var_os("GIT_CONFIG_GLOBAL").is_some_and(|config| !Path::new(&config).starts_with(profile)));
    drop(git);

    let sandbox = Sandbox::new("real_profile_child");
    let checkout = sandbox.repository("repo", &[("a.txt", "a\n")]);
    sandbox.write(&checkout, "x.planted", "not ignored\n");
    // The built-in engine opens the checkout (a planted `$XDG/git/config` in effect would refuse it) and does not see
    // the planted ignore file.
    let native = Git::native(Vec::new());
    let location = native.open(&checkout).expect("the built-in engine opens the checkout");
    let status = native.status(&location).expect("the built-in engine reads the status");
    assert!(
        status.changes.iter().any(|change| change.path.ends_with("x.planted")),
        "the planted ignore file hid x.planted: {:?}",
        status.changes
    );
}
