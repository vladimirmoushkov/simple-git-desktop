//! G2 finding 10: a branch setting without a value is kept by rename and removed by delete, byte for byte like Git.

use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::{delete_branch, rename_branch};

const SECTIONS: &str = "[branch \"other\"]\n\trebase\n\tremote = origin\n# a comment inside the section\n[branch \"other\"] mergeoptions\n[Branch \"other\"]\n\textra = 1\n[core2]\n\tkeep = yes\n";

fn append(dir: &std::path::Path) {
    let path = git_dir(dir).join("config");
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str(SECTIONS);
    std::fs::write(path, text).unwrap();
}

fn config_file(dir: &std::path::Path) -> String {
    read(&git_dir(dir), "config").replace("\r\n", "\n")
}

#[test]
fn rename_moves_valueless_settings_exactly_like_git() {
    let sb = Sandbox::new("g2_f10_rename");
    let pair = Pair::new(&sb);
    pair.both(append);
    git_ok(&pair.git, &["branch", "-m", "other", "renamed"]);
    rename_branch(&native(), &pair.location(), "other", "renamed", &Cancel::new())
        .expect("a valueless setting must not stop it");
    assert_eq!(config_file(&pair.native), config_file(&pair.git));
    assert!(config_file(&pair.native).contains("[branch \"renamed\"]\n\trebase\n"));
    assert_same("rename with valueless settings", &pair);
}

#[test]
fn delete_removes_the_sections_exactly_like_git() {
    let sb = Sandbox::new("g2_f10_delete");
    let pair = Pair::new(&sb);
    pair.both(append);
    git_ok(&pair.git, &["branch", "-D", "other"]);
    delete_branch(&native(), &pair.location(), "other", true, &Cancel::new()).unwrap();
    assert_eq!(config_file(&pair.native), config_file(&pair.git));
    assert_same("delete with valueless settings", &pair);
}

/// The crash found in the first version (libgit2's regular-expression calls dereference a missing value): every
/// operation, with every setting it reads set without a value, ends in a refusal by name or in Git's result, and
/// the process survives. (The delete and rename tests above crashed the test process before the fix.)
/// The state of a repository without asking Git (which itself refuses to read a configuration with such a setting).
fn plain(dir: &std::path::Path) -> String {
    format!(
        "{}\n{:?}\n{}\n{}\n{:?}",
        read(&git_dir(dir), "HEAD"),
        git_files(dir),
        config_file(dir),
        worktree_files(dir),
        index_bytes(dir)
    )
}

#[test]
fn a_setting_without_a_value_is_refused_by_name_and_never_crashes_a_write() {
    use sgd_core::Cancel;
    use sgd_core::native_write::{CommitRequest, commit, create_branch, switch_branch};
    let commit_keys = [
        ("commit", "cleanup"),
        ("core", "commentChar"),
        ("i18n", "commitEncoding"),
        ("user", "name"),
        ("user", "email"),
    ];
    for (section, variable) in commit_keys {
        let sb = Sandbox::new("g2_f10_commit_valueless");
        let pair = Pair::new(&sb);
        write(&pair.native, "n.txt", "n\n");
        git_ok(&pair.native, &["add", "n.txt"]);
        let path = git_dir(&pair.native).join("config");
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str(&format!("[{section}]\n\t{variable}\n"));
        std::fs::write(&path, text).unwrap();
        let before = plain(&pair.native);
        let request = CommitRequest { message: "x".into(), default_identity: None };
        let error = commit(&native_dated(T0 + 2000), &pair.location(), &request, &Cancel::new()).expect_err(variable);
        assert!(sgd_core::unsupported(&error).is_some(), "{section}.{variable}: {error}");
        assert!(error.to_string().contains(&format!("{section}.{variable}").to_ascii_lowercase()), "{error}");
        assert_eq!(plain(&pair.native), before, "{section}.{variable}");
    }
    // (`branch.autoSetupMerge` without a value is true, in Git too: `native_tracking_behaviour`, a02)
    let (section, variable) = ("branch", "autoSetupRebase");
    let sb = Sandbox::new("g2_f10_create_valueless");
    let pair = Pair::new(&sb);
    let path = git_dir(&pair.native).join("config");
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str(&format!("[{section}]\n\t{variable}\n"));
    std::fs::write(&path, text).unwrap();
    let before = plain(&pair.native);
    let error = create_branch(&native(), &pair.location(), "fresh", &Cancel::new()).expect_err(variable);
    assert!(sgd_core::unsupported(&error).is_some(), "{variable}: {error}");
    assert_eq!(plain(&pair.native), before);
    for (section, variable) in [("checkout", "guess"), ("checkout", "defaultRemote")] {
        let sb = Sandbox::new("g2_f10_switch_valueless");
        let pair = Pair::new(&sb);
        let path = git_dir(&pair.native).join("config");
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str(&format!("[{section}]\n\t{variable}\n"));
        std::fs::write(&path, text).unwrap();
        let before = plain(&pair.native);
        let error = switch_branch(&native(), &pair.location(), "other", &Cancel::new()).expect_err(variable);
        assert!(sgd_core::unsupported(&error).is_some(), "{variable}: {error}");
        assert_eq!(plain(&pair.native), before);
    }
}
