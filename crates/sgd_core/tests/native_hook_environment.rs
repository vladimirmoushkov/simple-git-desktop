//! The environment and working folder a hook runs with: the variables Git sets for `post-checkout` (the `GIT_*` ones) and its
//! current folder, with the built-in engine and with Git 2.56.1 (`git switch`), in twin repositories. The engine gives a hook
//! its instance's own variables, not the process object's (T8.1 step 1: nothing about hooks needs the command runner).

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use sgd_core::native_write::switch_branch;
use std::path::Path;
use support::*;

fn install(dir: &Path) {
    let hooks = git_dir(dir).join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    // The dump goes next to the repository's git folder; the hook's own folder and arguments come first.
    let script = "#!/bin/sh\n{ echo \"cwd=$(pwd)\"; echo \"args=$*\"; env | grep '^GIT_' | grep -v -E '^GIT_(OPTIONAL_LOCKS|TERMINAL_PROMPT|CONFIG_GLOBAL|CONFIG_NOSYSTEM|EXEC_PATH|ASKPASS|SSH_COMMAND)=' | sort; } > .git/hook-dump.txt\nexit 0\n";
    let path = hooks.join("post-checkout");
    std::fs::write(&path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// The dump with the repository's own folder replaced by `<repo>`, so twin repositories compare, and the commits' ids kept.
fn dump(dir: &Path) -> String {
    let text = std::fs::read_to_string(git_dir(dir).join("hook-dump.txt")).expect("the hook ran");
    // The hook's shell prints the folder in its own form (/c/Users/..., long names): it must end in the repository's
    // folder name, and then it is the repository's folder.
    let name = dir.file_name().unwrap().to_string_lossy().into_owned();
    text.lines()
        .map(|line| match line.strip_prefix("cwd=") {
            Some(folder) => {
                assert!(folder.ends_with(&format!("/{name}")), "the hook ran in {folder}, not in {name}");
                "cwd=<repo>".to_string()
            }
            None => line.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn post_checkout_sees_the_variables_and_folder_git_gives_it() {
    let sb = Sandbox::new("hook_env");
    let pair = Pair::new(&sb);
    pair.both(install);
    git_ok(&pair.git, &["switch", "-q", "other"]);
    let git = native();
    let location = pair.location();
    switch_branch(&git, &location, "other", &Cancel::new()).expect("native switch");
    let (by_git, by_engine) = (dump(&pair.git), dump(&pair.native));
    assert!(by_git.contains("cwd="), "the oracle's hook left no dump: {by_git}");
    assert_eq!(by_engine, by_git, "the hook's environment differs from Git's");
    assert!(git.cli_attempts().is_empty());
}
