//! A filter other than Git LFS (which this engine does itself) named only in the selected Git's system attributes file (`<install>\etc\gitattributes` of a Git for
//! Windows install) refuses staging and a switch, as a filter in the repository does. A fake install under a
//! temporary folder stands for the machine's. One test per binary: libgit2's search paths are process-wide and are
//! fixed by the first engine that sets them.

#![cfg(windows)]

mod common;

use common::{Sandbox, run};
use sgd_core::native_write::index_txn::IndexTxn;
use sgd_core::native_write::switch_branch;
use sgd_core::{Cancel, Git};

#[test]
fn a_filter_in_the_system_attributes_file_refuses_staging_and_switching() {
    common::git_executable();
    let sandbox = Sandbox::new("system_attributes_filter");
    let repo = sandbox.init("repo");
    run(&repo, &["config", "user.name", "Example"]);
    run(&repo, &["config", "user.email", "example@example.com"]);
    run(&repo, &["config", "filter.own.clean", "cat"]);
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.commit(&repo, "first");
    run(&repo, &["switch", "--quiet", "-c", "big"]);
    sandbox.write(&repo, "payload.big", "payload\n");
    sandbox.commit(&repo, "big");
    run(&repo, &["switch", "--quiet", "-c", "plain", "main"]);
    sandbox.write(&repo, "p.txt", "p\n");
    sandbox.commit(&repo, "plain");
    run(&repo, &["switch", "--quiet", "main"]);

    // A per-user install (the second standard place); the machine-wide place holds nothing.
    let program_files = sandbox.path(&["ProgramFiles"]);
    let local = sandbox.path(&["Local"]);
    let home = sandbox.path(&["home"]);
    std::fs::create_dir_all(&program_files).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let install = local.join("Programs").join("Git");
    sandbox.write(&install.join("etc"), "gitconfig", "");
    sandbox.write(&install.join("etc"), "gitattributes", "*.big filter=own\n");
    sandbox.write(&install.join("bin"), "sh.exe", "");
    let global = sandbox.write(&home, "global.gitconfig", "");
    let variables = [
        ("ProgramFiles".to_string(), program_files.display().to_string()),
        ("LOCALAPPDATA".to_string(), local.display().to_string()),
        ("HOME".to_string(), home.display().to_string()),
        ("USERPROFILE".to_string(), home.display().to_string()),
        ("XDG_CONFIG_HOME".to_string(), home.join("xdg").display().to_string()),
        ("GIT_CONFIG_GLOBAL".to_string(), global.display().to_string()),
    ];
    let native = Git::native(variables);
    let location = native.open(&repo).expect("open");

    // Staging: the file with a filter is refused with nothing staged; a plain one is staged (the control).
    sandbox.write(&repo, "new.big", "payload\n");
    sandbox.write(&repo, "new.txt", "plain\n");
    let head_before = run(&repo, &["rev-parse", "HEAD"]);
    {
        let mut txn = IndexTxn::begin(&repo, "test").expect("the lock");
        let error = txn.stage_paths(&native, "test", &["new.big"]).expect_err("the system file names a filter");
        let reason = sgd_core::unsupported(&error).unwrap_or_else(|| panic!("{error:#}")).requirement.clone();
        assert!(reason.contains("filter") && reason.contains("new.big"), "{reason}");
        txn.stage_paths(&native, "test", &["new.txt"]).expect("a plain file is staged");
        txn.commit().expect("the index is saved");
    }
    assert_eq!(run(&repo, &["ls-files", "--", "new.big", "new.txt"]).trim(), "new.txt");

    // Switching: the branch that adds a .big file is refused with nothing changed; the plain one is not.
    run(&repo, &["add", "new.txt"]);
    run(&repo, &["commit", "--quiet", "-m", "wip"]);
    let head = run(&repo, &["rev-parse", "HEAD"]);
    assert_ne!(head, head_before, "the control commit moved main");
    let error = switch_branch(&native, &location, "big", &Cancel::new()).expect_err("the system file names a filter");
    let reason = sgd_core::unsupported(&error).unwrap_or_else(|| panic!("{error:#}")).requirement.clone();
    assert!(reason.contains("filter") && reason.contains("payload.big"), "{reason}");
    assert_eq!(run(&repo, &["rev-parse", "HEAD"]), head);
    assert!(!repo.join("payload.big").exists());
    switch_branch(&native, &location, "plain", &Cancel::new()).expect("a branch without such files switches");
    assert_eq!(run(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(), "plain");
    assert!(native.cli_attempts().is_empty());
}
