//! libgit2 must not look for a Git installation (nogit spec: no lookup of `git.exe`).
//!
//! On Windows libgit2 guesses its system configuration folder (and the templates folder) at initialisation from a
//! `git.exe` or `git.cmd` on `PATH` and from Git for Windows' registry key (`git_win32__find_system_dirs`, libgit2
//! `src/libgit2/sysdir.c`). The repository's patched copy of `libgit2-sys` (`third_party/libgit2-sys`, see its README)
//! makes that function find nothing. This proves it in a fresh process: the test starts its own test binary as a child
//! whose private `PATH` has a fake `git.exe` first (an empty file; libgit2 only checks that it exists), next to an
//! `etc\gitconfig` that sets a marker. Nothing but the child's own environment is changed: not this process's `PATH`,
//! not the registry, not the user's profile (HOME, USERPROFILE and XDG_CONFIG_HOME of the child are temporary folders).
//!
//! The child reads libgit2's SYSTEM-level search path before anything sets one (the built-in engine sets its own, which
//! would hide the guess), then the marker through `Repository::config` of a repository it initialises in the temporary
//! folder. Before the patch the first printed the fake installation's `etc` folder and the second the marker. The
//! registry half of the lookup is not exercised (it would need a registry key written); it sits in the same function
//! and the patch returns before either half is reached.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::Command;

const CHILD: &str = "SGD_PROBE_CHILD_DIR";
const MARKER: &str = "fake-installation-system-config";

/// Runs only in the child process (the parent test starts this binary with `--exact` and the variable set).
#[test]
fn child_prints_what_libgit2_found() {
    let Some(dir) = std::env::var_os(CHILD).map(PathBuf::from) else {
        return; // an ordinary run of the whole binary: nothing to do here
    };
    // The control that the child's PATH really has the fake git first.
    let first = std::env::split_paths(&std::env::var_os("PATH").unwrap()).next().unwrap();
    println!("PATH_FIRST_HAS_GIT_EXE={}", first.join("git.exe").is_file());
    // Before any other libgit2 call sets or reads a search path.
    // SAFETY: reads a process-wide libgit2 option; nothing else runs in this process yet.
    let system = unsafe { git2::opts::get_search_path(git2::ConfigLevel::System) };
    println!(
        "SYSTEM={}",
        system.map(|path| path.to_string_lossy().into_owned()).unwrap_or_else(|e| format!("error: {e}"))
    );
    let repository = git2::Repository::init(dir.join("repo")).expect("init a repository");
    let value = repository.config().ok().and_then(|config| config.get_string("sgd.probe").ok());
    println!("PROBE={}", value.as_deref().unwrap_or("none"));
}

fn fresh_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_child(root: &Path, private_path: &std::ffi::OsStr) -> Vec<String> {
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_prints_what_libgit2_found", "--nocapture", "--test-threads=1"])
        .env(CHILD, root)
        .env("PATH", private_path)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("GIT_CONFIG_GLOBAL", home.join("gitconfig-global"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_CONFIG_SYSTEM")
        .output()
        .expect("start the child test process");
    assert!(output.status.success(), "child failed: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).lines().map(str::to_string).collect()
}

fn line<'a>(lines: &'a [String], key: &str) -> &'a str {
    lines
        .iter()
        .find_map(|l| l.split_once(key).map(|(_, rest)| rest))
        .unwrap_or_else(|| panic!("no {key} line in {lines:?}"))
}

#[test]
fn a_git_exe_on_path_does_not_become_libgit2s_system_folder() {
    let root = fresh_dir("simplegit-sysdirs");
    let installation = root.join("fake-git");
    std::fs::create_dir_all(installation.join("bin")).unwrap();
    std::fs::create_dir_all(installation.join("etc")).unwrap();
    // libgit2 only tests that the file exists; nothing here is ever executed.
    std::fs::write(installation.join("bin").join("git.exe"), b"").unwrap();
    std::fs::write(installation.join("etc").join("gitconfig"), format!("[sgd]\n\tprobe = {MARKER}\n")).unwrap();

    // The child's whole PATH: the fake installation first, then only the Windows folder (never the user's PATH).
    let system32 = Path::new(&std::env::var_os("SystemRoot").expect("SystemRoot")).join("System32");
    let private_path = std::env::join_paths([installation.join("bin"), system32]).unwrap();
    let lines = run_child(&root, &private_path);
    println!("child output: {lines:?}");
    let _ = std::fs::remove_dir_all(&root);

    assert_eq!(
        line(&lines, "PATH_FIRST_HAS_GIT_EXE="),
        "true",
        "the control: the fake git.exe is first on the child's PATH"
    );
    let system = line(&lines, "SYSTEM=");
    assert!(
        system.is_empty(),
        "libgit2 guessed a system folder from a git.exe on PATH: {system:?} (the libgit2-sys patch is not in effect)"
    );
    assert_eq!(
        line(&lines, "PROBE="),
        "none",
        "libgit2 read a system configuration of a Git installation found on PATH"
    );
}
