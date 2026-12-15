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
