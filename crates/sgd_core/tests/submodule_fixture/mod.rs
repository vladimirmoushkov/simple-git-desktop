//! The fixture of the built-in status tests of submodules: a superproject with three initialized submodules, a private
//! global configuration shared by plain Git (the oracle) and the built-in engine.
#![allow(dead_code)]

use crate::common::{self, Sandbox, run};
use sgd_core::{Git, RepositoryLocation};
use std::path::PathBuf;

/// A superproject with three initialized submodules (lib-a, lib-b, lib-c) and one that is not (lib-d).
pub fn superproject(sandbox: &Sandbox) -> PathBuf {
    let sup = sandbox.init("super");
    sandbox.write(&sup, "README.md", "super\n");
    let mut gitmodules = String::new();
    // Repositories made in place and added as gitlinks with a .gitmodules entry: what `git submodule add` leaves,
    // without its clone (many processes each on a loaded machine).
    for name in ["lib-a", "lib-b", "lib-c", "lib-d"] {
        let library = sup.join("libs").join(name);
        std::fs::create_dir_all(&library).unwrap();
        run(&library, &["init", "--quiet", "--initial-branch=main"]);
        sandbox.write(&library, "src/one.txt", &format!("{name} one\n"));
        sandbox.write(&library, "src/two.txt", &format!("{name} two\n"));
        sandbox.commit(&library, &format!("Import {name}"));
        gitmodules.push_str(&format!("[submodule \"libs/{name}\"]\n\tpath = libs/{name}\n\turl = ../{name}.git\n"));
    }
    sandbox.write(&sup, ".gitmodules", &gitmodules);
    sandbox.commit(&sup, "Add the libraries");
    // lib-d is not initialized: its folder is empty, as after `git submodule deinit`.
    common::try_delete(&sup.join("libs").join("lib-d"));
    std::fs::create_dir_all(sup.join("libs").join("lib-d")).unwrap();
    sup
}

pub fn open(git: &Git, path: &std::path::Path) -> RepositoryLocation {
    git.open(path).unwrap()
}

/// What the comparison of two statuses looks at: path, both codes and whether it is a submodule.
pub fn changes_of(status: &sgd_core::RepositoryStatus) -> Vec<(String, char, char, bool)> {
    let mut changes: Vec<_> = status
        .changes
        .iter()
        .map(|change| (change.path.clone(), change.index_code, change.worktree_code, change.is_submodule))
        .collect();
    changes.sort();
    changes
}

/// Git's side: plain Git with the private global file.
pub struct Gits {
    global: String,
}

impl Gits {
    /// The workspace status Git gives of the checkout.
    pub fn status(&self, checkout: &std::path::Path) -> sgd_core::RepositoryStatus {
        self.try_status(checkout).expect("Git's status")
    }

    /// `Err`: what Git said when it stopped.
    pub fn try_status(&self, checkout: &std::path::Path) -> Result<sgd_core::RepositoryStatus, String> {
        let set = [("GIT_CONFIG_GLOBAL", self.global.as_str()), ("GIT_CONFIG_NOSYSTEM", "1")];
        common::oracle::status_in(checkout, &set, true)
    }
}

/// A private global file (the same for both sides), Git's side over it, and the built-in engine. libgit2's search paths
/// are process-wide, so one test binary uses one global file.
pub fn engines(sandbox: &Sandbox, global_extra: &str) -> (Gits, Git) {
    // one file for the whole process: libgit2's search paths are set once
    static GLOBAL: std::sync::OnceLock<(Sandbox, PathBuf)> = std::sync::OnceLock::new();
    let (_, global) = GLOBAL.get_or_init(|| {
        let home = Sandbox::new("native_submodule_content_global_file");
        let file = home.write(
            &home.root,
            "private.gitconfig",
            &format!("[user]\n\tname = Core Tests\n\temail = core-tests@example.invalid\n{global_extra}"),
        );
        (home, file)
    });
    let _ = sandbox;
    let variables = vec![
        ("GIT_CONFIG_GLOBAL".to_string(), global.to_string_lossy().into_owned()),
        ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
    ];
    (Gits { global: global.to_string_lossy().into_owned() }, Git::native(variables))
}

/// Edits a file inside lib-a, adds an untracked one to lib-b, moves lib-c's commit and edits a file of the superproject.
pub fn dirty(sandbox: &Sandbox, sup: &std::path::Path) {
    sandbox.write(sup, "libs/lib-a/src/one.txt", "edited inside\n");
    sandbox.write(sup, "libs/lib-b/untracked.txt", "new inside\n");
    sandbox.write(sup, "libs/lib-c/extra.txt", "committed inside\n");
    sandbox.commit(&sup.join("libs").join("lib-c"), "Move lib-c");
    sandbox.write(sup, "README.md", "super edited\n");
}
