//! A native clone follows the system configuration of a Git for Windows installation as Git does with that file: the
//! installation's `etc\gitconfig` (found at the standard places, here a fake install under a temporary folder) sets
//! `core.autocrlf=true`, and the working files of the clone have the CRLF line ends Git gives them. The oracle takes the
//! same file through `GIT_CONFIG_SYSTEM` (the installed Git always reads its own installation's file). One test per
//! binary: libgit2's search paths are process-wide and are fixed by the first engine that sets them.

#![cfg(windows)]

mod common;

use common::{Sandbox, run, run_with};
use sgd_core::{Cancel, Git};

#[test]
fn a_native_clone_gets_the_line_ends_of_the_installations_autocrlf() {
    common::git_executable();
    let sandbox = Sandbox::new("clone_system_config");
    // a remote whose blobs have LF
    let remote = sandbox.path(&["remote.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", remote.to_str().unwrap()]);
    let seed = sandbox.init("seed");
    sandbox.write(&seed, "text.txt", "one\ntwo\n");
    sandbox.commit(&seed, "first");
    run(&seed, &["push", "--quiet", remote.to_str().unwrap(), "main"]);
    let address = remote.to_string_lossy().replace('\\', "/");

    // a per-user install, the second standard place; the machine-wide place holds nothing
    let program_files = sandbox.path(&["ProgramFiles"]);
    let local = sandbox.path(&["Local"]);
    std::fs::create_dir_all(&program_files).unwrap();
    let system_file =
        sandbox.write(&local.join("Programs").join("Git").join("etc"), "gitconfig", "[core]\n\tautocrlf = true\n");
    sandbox.write(&local.join("Programs").join("Git").join("bin"), "sh.exe", "");
    let variables = vec![
        ("ProgramFiles".to_string(), program_files.display().to_string()),
        ("LOCALAPPDATA".to_string(), local.display().to_string()),
    ];

    let native = Git::native(variables);
    let ours = sandbox.path(&["ours"]);
    native.clone_repository(&address, &ours, &Cancel::new(), None).expect("native clone");
    assert!(native.cli_attempts().is_empty());

    let theirs = sandbox.path(&["theirs"]);
    let system = system_file.display().to_string();
    run_with(
        &[("GIT_CONFIG_SYSTEM", system.as_str()), ("GIT_CONFIG_NOSYSTEM", "0")],
        &sandbox.root,
        &["clone", "--quiet", &address, theirs.to_str().unwrap()],
    );

    let ours_text = std::fs::read(ours.join("text.txt")).unwrap();
    let theirs_text = std::fs::read(theirs.join("text.txt")).unwrap();
    assert_eq!(theirs_text, b"one\r\ntwo\r\n", "Git with the installation's autocrlf writes CRLF");
    assert_eq!(ours_text, theirs_text, "the native clone writes what Git writes");
    assert_eq!(run(&ours, &["status", "--porcelain"]), run(&theirs, &["status", "--porcelain"]));
}
