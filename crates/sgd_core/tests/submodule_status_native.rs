//! A file inside a submodule that the built-in status cannot read counts as a change inside (G2 recheck N4).
//!
//! This test has a file of its own: it makes the built-in engine (`common::native`), which takes libgit2's search
//! paths for the whole process, and the in-process status test in `submodule_status.rs` is refused once another
//! owner holds them. One owner of those paths in each test binary.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git, RepositoryLocation};
use std::path::{Path, PathBuf};

/// A superproject with three initialized submodules (lib-a, lib-b, lib-c) and one that is not (lib-d).
fn superproject(sandbox: &Sandbox) -> PathBuf {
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

fn open(git: &Git, path: &Path) -> RepositoryLocation {
    git.open(path).unwrap()
}

/// G2 recheck N4: a file inside a submodule that the built-in status cannot read (here: one a configured filter would
/// convert, which only Git runs) counts as a change inside, because the number decides whether removing the submodule
/// loses work.
#[test]
fn a_file_inside_a_submodule_that_cannot_be_read_counts_as_a_change() {
    let sandbox = Sandbox::new("n4_unread_inside");
    let sup = superproject(&sandbox);
    let library = sup.join("libs").join("lib-a");
    run(&library, &["config", "filter.up.clean", "cat"]);
    sandbox.write(&library, ".gitattributes", "*.txt filter=up\n");
    sandbox.commit(&library, "Filter the text files");
    // The files were written in the second the index was: Git reads such "racy" files again, through the filter. An
    // index stamped later than they are makes the first read below a plain one.
    let index = std::fs::File::options().write(true).open(library.join(".git").join("index")).unwrap();
    index.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(30)).unwrap();
    drop(index);
    let git = {
        common::git_executable(); // the shared test environment is in place first
        common::native(Vec::new())
    };
    let location = open(&git, &sup);
    let cancel = Cancel::new();
    let find = || {
        git.list_submodule_checkouts(&location)
            .unwrap()
            .into_iter()
            .find(|submodule| submodule.path == "libs/lib-a")
            .unwrap()
    };
    assert!(!git.has_changes_inside(&find(), &cancel).unwrap(), "clean to begin with");
    // The same size as it was (10 bytes), so that Git has to read the file through the filter.
    sandbox.write(&sup, "libs/lib-a/src/one.txt", "LIB-A ONE\n");
    let submodule = find();
    assert!(git.has_changes_inside(&submodule, &cancel).unwrap(), "an unreadable file is not a clean one");
    assert_eq!(git.count_changes_inside(&submodule, 100, &cancel).unwrap(), 1);
    assert!(git.cli_attempts().is_empty(), "{:?}", git.cli_attempts());
}
