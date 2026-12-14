//! `GIT_CONFIG_GLOBAL` in the built-in engine's own environment: a file with any name is the only global file, and
//! `GIT_CONFIG_NOSYSTEM` hides the system file. A binary of its own because libgit2's search paths are
//! process-wide: one process has one context (a second, different one is refused, see `config_context::tests`).

mod common;

use common::{Sandbox, run};
use sgd_core::Git;

#[test]
fn a_global_file_with_any_name_is_read_in_place_of_the_home_files() {
    common::git_executable();
    let sandbox = Sandbox::new("config_global_variable");
    let file = sandbox.write(
        &sandbox.root,
        "my-global-settings.txt",
        "[user]\n\tname = Named Elsewhere\n\temail = elsewhere@example.com\n",
    );
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "one\n");
    sandbox.commit(&repo, "first");
    let variables = [
        ("GIT_CONFIG_GLOBAL".to_string(), file.display().to_string()),
        ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
    ];
    let git = Git::native(variables);
    let location = git.open(&repo).expect("open");
    let author = git.configured_author(Some(&location)).expect("author");
    // The oracle, with the same two variables for its one process.
    let oracle = |key: &str| {
        let output = std::process::Command::new(common::git_executable())
            .current_dir(&repo)
            .env("GIT_CONFIG_GLOBAL", &file)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["config", "--show-scope", "--get", key])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    };
    assert_eq!(oracle("user.name"), "global\tNamed Elsewhere");
    assert_eq!(author.identity.name, "Named Elsewhere");
    assert_eq!(author.identity.email, "elsewhere@example.com");
    assert_eq!(author.name_scope.as_deref(), Some("global"));
    // The home files (the harness's "Core Tests") play no part.
    run(&repo, &["config", "user.name", "Local"]);
    let author = git.configured_author(Some(&location)).expect("author");
    assert_eq!(author.identity.name, "Local");
    assert_eq!(author.name_scope.as_deref(), Some("local"));
    // Settings' global identity: the named file only.
    assert_eq!(git.configured_identity(None).unwrap().name, "Named Elsewhere");
    assert!(git.cli_attempts().is_empty());
    let files = git.locations().current().unwrap();
    assert_eq!(files.config_global, [file]);
    assert!(files.config_system.is_none());
}
