//! Removing settings and sections: the engine leaves a configuration file byte for byte as the command Git does
//! (`git config --unset`, `git branch -D`, `git branch -m`). libgit2's own removal leaves an empty section header
//! where Git removes the section.

mod common;

use common::{Sandbox, git_executable, run};
use sgd_core::native_write::{ConfigScope, delete_branch, rename_branch, set_config};
use sgd_core::{Cancel, Git};
use std::path::Path;

/// A name as an editor in a Latin-1 locale leaves it: not UTF-8. Git reads such a file, so the engine changes it too.
const LATIN_1: &[u8] = b"[user]\n\tname = J\xf6rg \xc9\x80\n\temail = j@example.com\n";

/// The same where it is not the identity: an identity that is not UTF-8 stops a rename, which records who made it.
const ELSEWHERE: &[u8] = b"[note]\n\tcity = K\xf6ln \xc9\x80\n";

fn shown(bytes: &[u8]) -> String {
    bytes.escape_ascii().to_string()
}

fn native() -> Git {
    common::native(Vec::new())
}

/// Shapes appended to a new repository's configuration, each with the key to unset.
const UNSETS: &[(&str, &str)] = &[
    ("[one]\n\tkey = 1\n", "one.key"),
    ("[one]\n\tkey = 1\n[two]\n\tkey = 2\n", "one.key"),
    ("[two]\n\tkey = 2\n[one]\n\tkey = 1\n", "one.key"),
    ("[one]\n\tkey = 1\n\tother = 2\n", "one.key"),
    ("[one]\n\tother = 2\n\tkey = 1\n", "one.key"),
    ("[one]\n\tkey = 1\n\n[two]\n\tkey = 2\n", "one.key"),
    ("# about one\n[one]\n\tkey = 1\n", "one.key"),
    ("[one]\n\t# about the key\n\tkey = 1\n", "one.key"),
    ("[one]\n\tkey = 1 # said\n", "one.key"),
    ("[one]\n\tkey = 1\n# after\n", "one.key"),
    ("[one] key = 1\n", "one.key"),
    ("[one]\n\tkey = a \\\n\t\tb\n", "one.key"),
    ("[one]\r\n\tkey = 1\r\n[two]\r\n\tkey = 2\r\n", "one.key"),
    ("[one]\n\tkey = 1", "one.key"),
    ("[one]\n\tkey = 1\n[one]\n\tother = 2\n", "one.key"),
    ("[one]\n\tother = 2\n[one]\n\tkey = 1\n", "one.key"),
    ("[one]\n[one]\n\tkey = 1\n", "one.key"),
    ("[One]\n\tKey = 1\n", "one.key"),
    ("[one]\n\tkey = 1\n", "One.KEY"),
    ("[submodule \"a/b\"]\n\turl = x\n", "submodule.a/b.url"),
    ("[submodule \"a/b\"]\n\turl = x\n\tactive = true\n", "submodule.a/b.active"),
    ("[submodule \"Lib\"]\n\turl = x\n[submodule \"lib\"]\n\turl = y\n", "submodule.Lib.url"),
    ("[submodule \"a.b \\\"c\\\"\"]\n\turl = x\n", "submodule.a.b \"c\".url"),
    ("[submodule.lib]\n\turl = x\n", "submodule.lib.url"),
    ("[one]\n\tkey\n", "one.key"),
    ("[one]\n\tkey = 1\n", "one.absent"),
    ("[one]\n\tkey = 1\n\tkey = 2\n", "one.key"),
    ("[one]\n\tkey = 1\n[one]\n\tkey = 2\n", "one.key"),
    ("[submodule \"b\u{e9}\"]\n\turl = \u{e9}\n", "submodule.b\u{e9}.url"),
];

/// What `git config --unset` did: whether it removed the setting, or that it failed; and the file it left.
fn gits_unset(file: &Path, directory: &Path, key: &str) -> (Option<bool>, Vec<u8>) {
    let status = std::process::Command::new(git_executable())
        .arg("-C")
        .arg(directory)
        .args(["config", "--file"])
        .arg(file)
        .args(["--unset", key])
        .output()
        .unwrap()
        .status;
    let removed = match status.code() {
        Some(0) => Some(true),
        // 5 is both "not there" and "has multiple values"
        Some(5) => None,
        other => panic!("git config --unset {key}: {other:?}"),
    };
    (removed, std::fs::read(file).unwrap())
}

#[test]
fn unsetting_a_setting_leaves_the_file_git_leaves() {
    let built_in = native();
    let sandbox = Sandbox::new("config_unset");
    let repository = sandbox.init("repository");
    let location = built_in.open(&repository).unwrap();
    let file = repository.join(".git/config");
    let plain = std::fs::read(&file).unwrap();
    let mut failures = Vec::new();
    for base in [plain.clone(), [plain.as_slice(), LATIN_1].concat()] {
        for (shape, key) in UNSETS {
            let text = [base.as_slice(), shape.as_bytes()].concat();
            std::fs::write(&file, &text).unwrap();
            let (removed, want) = gits_unset(&file, &repository, key);
            std::fs::write(&file, &text).unwrap();
            let result = set_config(&built_in, Some(&location), ConfigScope::Local, key, None);
            let got = std::fs::read(&file).unwrap();
            // Git's exit 5: not there (nothing to do, `false`), or several values (an error)
            let same = match (removed, &result) {
                (Some(true), Ok(true)) => true,
                (None, Ok(false)) => want == text,
                (None, Err(error)) => format!("{error:#}").contains("multiple values"),
                _ => false,
            };
            if !same || got != want {
                failures.push(format!(
                    "{shape:?} {key}: Git {removed:?} {}\n  built in {result:?} {}",
                    shown(&want[plain.len().min(want.len())..]),
                    shown(&got[plain.len().min(got.len())..])
                ));
            }
            assert!(!repository.join(".git/config.lock").exists());
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[cfg(unix)]
#[test]
fn unsetting_through_a_link_changes_the_file_the_link_names() {
    let built_in = native();
    let sandbox = Sandbox::new("config_unset_link");
    let repository = sandbox.init("repository");
    let location = built_in.open(&repository).unwrap();
    let file = repository.join(".git/config");
    let text = format!("{}[one]\n\tkey = 1\n", std::fs::read_to_string(&file).unwrap());
    let real = sandbox.path(&["kept-elsewhere"]);
    std::fs::write(&real, &text).unwrap();
    std::fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(&real, &file).unwrap();
    assert!(set_config(&built_in, Some(&location), ConfigScope::Local, "one.key", None).unwrap());
    assert!(file.symlink_metadata().unwrap().is_symlink(), "the link was replaced by a file");
    assert!(!std::fs::read_to_string(&real).unwrap().contains("one"));
}

/// A configuration that only its owner can read (it can hold a token) stays so when a setting is written, as with Git, and
/// one that is read-only for its owner too.
#[cfg(unix)]
#[test]
fn a_setting_written_keeps_the_mode_of_the_file_and_a_link() {
    use std::os::unix::fs::PermissionsExt;
    let built_in = native();
    for mode in [0o600, 0o640, 0o444] {
        let sandbox = Sandbox::new("config_set_mode");
        let repository = sandbox.init("repository");
        let location = built_in.open(&repository).unwrap();
        let (file, real) = (repository.join(".git/config"), sandbox.path(&["kept-elsewhere"]));
        std::fs::rename(&file, &real).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(mode)).unwrap();
        std::os::unix::fs::symlink(&real, &file).unwrap();
        let twin = sandbox.path(&["twin"]);
        std::fs::copy(&real, &twin).unwrap();
        run(&repository, &["config", "--file", twin.to_str().unwrap(), "one.key", "a # b"]);
        assert!(!set_config(&built_in, Some(&location), ConfigScope::Local, "one.key", Some("a # b")).unwrap());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), std::fs::read_to_string(&twin).unwrap());
        assert!(file.symlink_metadata().unwrap().is_symlink(), "the link was replaced by a file");
        for file in [&real, &twin] {
            assert_eq!(std::fs::metadata(file).unwrap().permissions().mode() & 0o777, mode, "{}", file.display());
        }
    }
}

/// A setting that an included file has too is written into the file itself, as Git does it, wherever that file is.
#[test]
fn a_setting_that_an_included_file_has_too_is_written_as_git_writes_it() {
    let built_in = native();
    let sandbox = Sandbox::new("config_set_include");
    let repository = sandbox.init("repository");
    let location = built_in.open(&repository).unwrap();
    let file = repository.join(".git/config");
    let start = std::fs::read_to_string(&file).unwrap();
    std::fs::write(repository.join(".git/other"), "[one]\n\tkey = included\n").unwrap();
    let absolute = repository.join(".git/other").to_str().unwrap().replace('\\', "/");
    let mut shapes = Vec::new();
    for path in ["other", &absolute] {
        for header in ["[include]", "[Include]", "[includeIf \"gitdir:**\"]"] {
            shapes.push(format!("{header}\n\tpath = {path}\n"));
            shapes.push(format!("[one]\n\tkey = own\n{header}\n\tpath = {path}\n"));
            shapes.push(format!("{header}\n\tpath = {path}\n[one]\n\tother = own\n"));
        }
    }
    for shape in shapes {
        std::fs::write(&file, format!("{start}{shape}")).unwrap();
        run(&repository, &["config", "--file", file.to_str().unwrap(), "one.key", "new"]);
        let expected = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, format!("{start}{shape}")).unwrap();
        set_config(&built_in, Some(&location), ConfigScope::Local, "one.key", Some("new"))
            .unwrap_or_else(|error| panic!("{shape}: {error:#}"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), expected, "{shape}");
    }
}

/// Sections of a branch `topic` as people and tools leave them.
const BRANCHES: &[&str] = &[
    "[branch \"topic\"]\n\tremote = origin\n\tmerge = refs/heads/topic\n",
    "[branch \"topic\"]\n\tremote = origin\n[two]\n\tkey = 2\n",
    "# before\n[branch \"topic\"]\n\t# inside\n\tremote = origin\n\n# after\n[two]\n\tkey = 2\n",
    "[branch \"topic\"] remote = origin\n[two]\n\tkey = 2\n",
    "[branch \"topic\"]\n\tremote = origin\n[two]\n\tkey = 2\n[branch \"topic\"]\n\tdescription = x\n",
    "[BRANCH \"topic\"]\n\tremote = origin\n",
    "[branch.topic]\n\tremote = origin\n",
    "[branch \"Topic\"]\n\tremote = other\n[branch \"topic\"]\n\tremote = origin\n",
    "  [branch \"topic\"]\n\tremote = origin\n  [two]\n\tkey = 2\n",
    "[branch \"topic\"]\r\n\tremote = origin\r\n[two]\r\n\tkey = 2\r\n",
    "[branch \"topic\"]\n\tdescription = a \\\n[two]\n\tremote = origin\n",
    "[branch \"topic\"]\n\tremote = origin\n[two] key = 2\n",
    "[branch \"topic\"]\n\tremote = origin",
    "[two]\n\tkey = 2\n",
];

#[test]
fn deleting_and_renaming_a_branch_leave_the_settings_git_leaves() {
    let built_in = native();
    let sandbox = Sandbox::new("branch_sections");
    let mut failures = Vec::new();
    // a value that is not UTF-8 inside the branch's own section, which a rename keeps and a delete removes
    let inside: &[u8] = b"[branch \"topic\"]\n\tdescription = J\xf6rg\n\tremote = origin\n";
    let shapes: Vec<Vec<u8>> = BRANCHES
        .iter()
        .flat_map(|shape| [shape.as_bytes().to_vec(), [ELSEWHERE, shape.as_bytes()].concat()])
        .chain([inside.to_vec()])
        .collect();
    for (index, shape) in shapes.iter().enumerate() {
        for rename in [false, true] {
            let mut left = Vec::new();
            for side in ["theirs", "ours"] {
                let repository = sandbox.init(&format!("{side}-{index}-{rename}"));
                sandbox.write(&repository, "a.txt", "a\n");
                sandbox.commit(&repository, "one");
                run(&repository, &["branch", "topic"]);
                let file = repository.join(".git/config");
                let text = [std::fs::read(&file).unwrap().as_slice(), shape].concat();
                std::fs::write(&file, &text).unwrap();
                if side == "theirs" {
                    let args: &[&str] =
                        if rename { &["branch", "-m", "topic", "new"] } else { &["branch", "-D", "topic"] };
                    run(&repository, args);
                } else {
                    let location = built_in.open(&repository).unwrap();
                    let result = if rename {
                        rename_branch(&built_in, &location, "topic", "new", &Cancel::new())
                    } else {
                        delete_branch(&built_in, &location, "topic", true, &Cancel::new()).map(drop)
                    };
                    if let Err(error) = result {
                        failures.push(format!("{} rename {rename}: {error:#}", shown(shape)));
                    }
                }
                left.push(std::fs::read(&file).unwrap());
            }
            if left[0] != left[1] {
                failures.push(format!(
                    "{} rename {rename}:\n  Git {}\n  built in {}",
                    shown(shape),
                    shown(&left[0]),
                    shown(&left[1])
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
