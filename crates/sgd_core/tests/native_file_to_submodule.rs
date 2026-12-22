//! A file (or a link) that becomes a submodule: the file goes and an empty folder comes, as with Git, whichever operation
//! moves the working folder.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use std::path::Path;
use support::*;

const COMMIT: &str = "1111111111111111111111111111111111111111";

fn commit(d: &Path, time: i64, message: &str) {
    git_dated_ok(d, time, &["commit", "-q", "-m", message]);
}

/// What stands at `path`: nothing, a file, a link, or a folder with so many entries.
fn stands(path: &Path) -> String {
    match std::fs::symlink_metadata(path) {
        Err(_) => "nothing".into(),
        Ok(meta) if meta.is_symlink() => "a link".into(),
        Ok(meta) if meta.is_file() => "a file".into(),
        Ok(_) => format!("a folder of {}", std::fs::read_dir(path).unwrap().count()),
    }
}

#[test]
fn a_file_that_becomes_a_submodule_gives_way_to_its_folder() {
    let mut wrong = Vec::new();
    for (kind, mode) in [("file", "100644"), ("program", "100755"), ("link", "120000")] {
        if cfg!(windows) && kind == "link" {
            continue;
        }
        for action in ["switch", "fast-forward", "merge", "pick"] {
            let sb = Sandbox::new("file_to_submodule");
            let pair = Pair::empty(&sb);
            pair.both(|d| {
                write(d, "other.txt", "other\n");
                write(d, "blob", "k.txt");
                let blob = git_ok(d, &["hash-object", "-w", "blob"]).trim().to_string();
                std::fs::remove_file(d.join("blob")).unwrap();
                git_ok(d, &["add", "other.txt"]);
                git_ok(d, &["update-index", "--add", "--cacheinfo", &format!("{mode},{blob},deep/sub")]);
                commit(d, T0, "base");
                git_ok(d, &["reset", "-q", "--hard"]);
                git_ok(d, &["branch", "side"]);
                if matches!(action, "merge" | "pick") {
                    write(d, "main.txt", "main\n");
                    git_ok(d, &["add", "main.txt"]);
                    commit(d, T0 + 60, "main");
                }
                // `side` is made without its working folder
                let main = git_ok(d, &["rev-parse", "main"]).trim().to_string();
                git_ok(d, &["symbolic-ref", "HEAD", "refs/heads/side"]);
                git_ok(d, &["read-tree", "side"]);
                git_ok(d, &["update-index", "--cacheinfo", &format!("160000,{COMMIT},deep/sub")]);
                commit(d, T0 + 120, "side");
                git_ok(d, &["symbolic-ref", "HEAD", "refs/heads/main"]);
                git_ok(d, &["reset", "-q", "--hard", &main]);
                assert_ne!(stands(&d.join("deep/sub")), "nothing", "fixture");
            });
            let time = T0 + 600;
            let args: &[&str] = match action {
                "switch" => &["switch", "-q", "side"],
                "pick" => &["cherry-pick", "side"],
                _ => &["merge", "--no-edit", "refs/heads/side"],
            };
            git_dated_ok(&pair.git, time, args);
            let git = native_dated(time);
            let at = git.open(&pair.native).unwrap();
            let cancel = sgd_core::Cancel::new();
            let result = match action {
                "switch" => sgd_core::native_write::switch_branch(&git, &at, "side", &cancel).map(drop),
                "pick" => {
                    let side = git_ok(&pair.native, &["rev-parse", "side"]).trim().to_string();
                    git.cherry_pick(&at, &[side], &sgd_core::CherryPickOptions::default(), None, &cancel).map(drop)
                }
                _ => {
                    let head = head_id(&pair.native);
                    sgd_core::native_write::merge_branch(&git, &at, "main", &head, "side", None, &cancel).map(drop)
                }
            };
            let state = |d: &Path| {
                format!(
                    "{}; status {:?}; index {:?}",
                    stands(&d.join("deep/sub")),
                    git_dated_try(d, time, &["status", "--porcelain"]).text(),
                    git_ok(d, &["ls-files", "-s"])
                )
            };
            let (by_git, ours) = (state(&pair.git), state(&pair.native));
            if by_git != ours || result.is_err() {
                wrong.push(format!("{kind}, {action}: {result:?}\n  Git: {by_git}\n  the engine: {ours}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}
