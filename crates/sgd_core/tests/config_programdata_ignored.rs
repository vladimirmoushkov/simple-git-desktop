//! D11 (Windows): Git ignores `%PROGRAMDATA%\Git\config`, so the built-in engine must too. A system-looking file there
//! that says `status.renames=false` must not change the staged rename the status shows (libgit2's program-data level
//! would read it).

#![cfg(windows)]

mod common;

use common::{Sandbox, run};
use sgd_core::Git;

#[test]
fn a_program_data_config_file_is_not_read() {
    let sandbox = Sandbox::new("g2_d11");
    let program_data = sandbox.path(&["programdata"]);
    std::fs::create_dir_all(program_data.join("Git")).unwrap();
    std::fs::write(program_data.join("Git").join("config"), "[status]\n\trenames = false\n").unwrap();
    let empty = sandbox.path(&["empty"]);
    std::fs::create_dir_all(&empty).unwrap();
    let text: String = (0..40).map(|i| format!("line {i} of a file that is long enough to be recognised\n")).collect();
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "old.txt", &text);
    sandbox.commit(&repo, "first");
    run(&repo, &["mv", "old.txt", "new.txt"]);
    // Environment for the engine only: its own variables, never the test process's.
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    let variables = vec![
        ("GIT_CONFIG_NOSYSTEM".to_string(), "0".to_string()),
        ("PROGRAMDATA".to_string(), program_data.display().to_string()),
        ("ProgramData".to_string(), program_data.display().to_string()),
        ("ProgramFiles".to_string(), empty.display().to_string()),
        ("ProgramFiles(x86)".to_string(), empty.display().to_string()),
        ("LOCALAPPDATA".to_string(), empty.display().to_string()),
    ];
    let git = Git::native(variables);
    let location = git.open(&repo).expect("open");
    let status = git.status(&location).expect("status");
    let rows: Vec<_> = status
        .changes
        .iter()
        .map(|c| format!("{}{} {} <- {:?}", c.index_code, c.worktree_code, c.path, c.old_path))
        .collect();
    assert!(rows.iter().any(|row| row.starts_with("R.") && row.contains("new.txt")), "{rows:?}");
    assert!(git.cli_attempts().is_empty());
}
