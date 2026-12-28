//! Files in a checkout that together are a bare repository (`HEAD`, `objects`, `refs`, `config`) are files: a commit from a
//! server can hold them, and its `config` can name programs. Nothing done with the checkout takes them for a repository, not
//! where they stand at a submodule's path either. As with Git, which finds one only when it is asked from inside
//! (`safe.bareRepository` in git-config(1)): that is the folder which a person opens.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::*;
use std::path::{Path, PathBuf};
use support::*;

fn repository(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(dir, &["config", "user.name", COMMITTER.0]);
    git_ok(dir, &["config", "user.email", COMMITTER.1]);
}

fn commit_all(dir: &Path, time: i64, message: &str) -> String {
    git_ok(dir, &["add", "-A"]);
    git_dated_ok(dir, time, &["commit", "-q", "-m", message]);
    head_id(dir)
}

/// Every file below `folder` with its bytes.
fn whole(folder: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let (mut found, mut folders) = (Vec::new(), vec![folder.to_path_buf()]);
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap().map(Result::unwrap) {
            match entry.file_type().unwrap().is_dir() {
                true => folders.push(entry.path()),
                false => found.push((entry.path(), std::fs::read(entry.path()).unwrap())),
            }
        }
    }
    found.sort();
    found
}

fn copy_into(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().map(Result::unwrap) {
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        match entry.file_type().unwrap().is_dir() {
            true => copy_into(&from, &to),
            false => drop(std::fs::copy(&from, &to).unwrap()),
        }
    }
}

/// `store`: a bare repository that isn't in the index. `sub`: another, in the folder of a submodule, at the second of its
/// source's two commits; the first is recorded.
fn made(sb: &Sandbox) -> PathBuf {
    let source = sb.path("source");
    repository(&source);
    std::fs::write(source.join("a.txt"), "1\n").unwrap();
    let first = commit_all(&source, T0, "one");
    std::fs::write(source.join("a.txt"), "2\n").unwrap();
    commit_all(&source, T0 + 1, "two");
    let dir = sb.path("checkout");
    repository(&dir);
    std::fs::write(dir.join("k.txt"), "k\n").unwrap();
    let address = source.to_str().unwrap().replace('\\', "/");
    std::fs::write(dir.join(".gitmodules"), format!("[submodule \"sub\"]\n\tpath = sub\n\turl = {address}\n")).unwrap();
    git_ok(&dir, &["add", "-A"]);
    git_ok(&dir, &["update-index", "--add", "--cacheinfo", &format!("160000,{first},sub")]);
    git_dated_ok(&dir, T0 + 2, &["commit", "-q", "-m", "first"]);
    git_ok(&dir, &["submodule", "--quiet", "init"]);
    for inside in ["store", "sub"] {
        let _ = std::fs::remove_dir(dir.join(inside));
        git_ok(&dir, &["clone", "-q", "--bare", &address, inside]);
        git_ok(&dir.join(inside), &["config", "core.hooksPath", "programs"]);
        std::fs::create_dir(dir.join(inside).join("programs")).unwrap();
        for hook in ["pre-commit", "post-checkout", "reference-transaction", "post-index-change"] {
            common::write_hook(dir.join(inside).join("programs").join(hook), "touch \"$HOME/a-program-has-run\"\n")
                .unwrap();
        }
    }
    dir
}

#[test]
fn nothing_done_with_a_checkout_opens_a_bare_repository_that_is_in_it() {
    allow_folders();
    let sb = Sandbox::new("bare_inside");
    let dir = made(&sb);
    let twin = sb.path("twin");
    copy_into(&dir, &twin);
    let git = native_dated(T0 + 9);
    let at = git.open(&dir).unwrap();
    let before = [whole(&dir.join("store")), whole(&dir.join("sub"))];
    let same = |what: &str| {
        for (before, inside) in before.iter().zip(["store", "sub"]) {
            assert!(*before == whole(&dir.join(inside)), "{what} changed {inside}");
        }
        assert!(
            !environment().home.join("a-program-has-run").exists(),
            "{what} ran a program of the inner configuration"
        );
    };
    let changed: Vec<String> = git.status(&at).unwrap().changes.iter().map(|change| change.path.clone()).collect();
    let gits = git_ok(&dir, &["status", "--porcelain", "--untracked-files=all"]);
    assert_eq!(changed, gits.lines().map(|line| line[3..].to_string()).collect::<Vec<_>>());
    assert!(changed.iter().any(|path| path == "store/HEAD") && !changed.iter().any(|path| path.starts_with("sub")));
    same("the status");
    let listed = git.list_submodules(&at).unwrap();
    assert!(listed.iter().all(|one| one.path == "sub" && !one.is_initialized() && one.head.is_none()), "{listed:?}");
    let sub = ["sub".to_string()];
    let cancel = Cancel::new();
    type Action<'a> = (&'static str, &'a dyn Fn() -> anyhow::Result<()>, &'a [&'a str], Option<&'static str>);
    let there = Some("already exists and is not an empty directory");
    let actions: [Action<'_>; 5] = [
        (
            "initialize",
            &|| git.initialize_submodules(&at, &sub, None, &cancel).map(drop),
            &["submodule", "update", "--init", "sub"],
            there,
        ),
        (
            "update",
            &|| git.check_out_recorded_submodules(&at, &sub, None, &cancel).map(drop),
            &["submodule", "update", "sub"],
            there,
        ),
        (
            "latest",
            &|| git.check_out_latest_submodule(&at, "sub", None, &cancel).map(drop),
            &["submodule", "update", "--remote", "sub"],
            Some("is not checked out yet"),
        ),
        ("sync", &|| git.sync_submodule_url(&at, "sub"), &["submodule", "sync", "sub"], None),
        ("stage", &|| git.stage(&at, &git.status(&at)?.changes), &["add", "-A"], None),
    ];
    for (what, action, args, refused) in actions {
        let ours = action();
        let gits = git_try_env(&twin, &[], args);
        assert_eq!(ours.is_ok(), gits.ok(), "{what}: {ours:?} / {}", gits.text());
        assert_eq!(ours.is_ok(), refused.is_none(), "{what}: {ours:?}");
        if let (Err(error), Some(why)) = (&ours, refused) {
            assert!(format!("{error:#}").contains(why), "{what}: {error:#}");
        }
        same(what);
    }
    let staged = git_ok(&dir, &["ls-files", "--stage"]);
    assert_eq!(staged, git_ok(&twin, &["ls-files", "--stage"]));
    assert!(staged.contains("\tstore/HEAD\n"), "{staged}");
    // (from inside it is one, as for Git unless `safe.bareRepository` says otherwise)
    assert!(git.open(&dir.join("store")).unwrap().is_bare);
    same("the open");
}
