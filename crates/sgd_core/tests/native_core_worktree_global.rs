//! A `core.worktree` in the user's configuration file. Git reads that setting from the repository's own file only and
//! ignores the global one; libgit2 follows it, so the working folder it would report is another one. The engine does not
//! open such a repository (a decline that says why), and never opens it at the wrong folder.
//!
//! A binary of its own: libgit2's search paths are process-wide, and this one points the global file at its own.

mod common;

use common::Sandbox;
use sgd_core::{Git, unsupported};

#[test]
fn a_global_core_worktree_is_declined_with_its_own_words_and_never_opened_elsewhere() {
    common::git_executable();
    let sandbox = Sandbox::new("cwt_global");
    let elsewhere = sandbox.path(&["elsewhere"]);
    std::fs::create_dir_all(&elsewhere).unwrap();
    let global = sandbox.write(
        &sandbox.root,
        "global.cfg",
        &format!("[core]\n\tworktree = {}\n", elsewhere.display().to_string().replace('\\', "/")),
    );
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "one\n");
    sandbox.commit(&repo, "first");
    let variables = [
        ("GIT_CONFIG_GLOBAL".to_string(), global.display().to_string()),
        ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
    ];
    // Git itself ignores the setting there: the checkout's own folder is the top level
    let set: Vec<(&str, &str)> = variables.iter().map(|(name, value)| (name.as_str(), value.as_str())).collect();
    let expected = common::oracle::location(&repo, &set).expect("Git opens it");
    assert!(expected.worktree_path.as_deref().is_some_and(|path| path.ends_with("repo")), "{expected:?}");
    let native = Git::native(variables);
    match native.open(&repo) {
        Err(error) => {
            assert!(unsupported(&error).is_some(), "{error:#}");
            assert!(format!("{error:#}").contains("user or system configuration"), "{error:#}");
        }
        Ok(location) => assert_eq!(location.worktree_path, expected.worktree_path, "opened at another folder"),
    }
    assert!(native.cli_attempts().is_empty());
}
