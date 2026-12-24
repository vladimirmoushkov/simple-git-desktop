//! Submodules in a repository with names and settings that are not UTF-8: nothing is made or written from text that has
//! lost them, and the other submodules of the same repository work as with Git.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use std::path::{Path, PathBuf};
use support::*;

/// A sandbox and a library with two commits (their ids).
fn library(name: &str) -> (Sandbox, PathBuf, [String; 2]) {
    std::fs::write(&environment().global, "[protocol \"file\"]\n\tallow = always\n").unwrap();
    let sb = Sandbox::new(name);
    let far = sb.path("far");
    std::fs::create_dir_all(&far).unwrap();
    git_ok(&far, &["init", "-q", "--initial-branch=main"]);
    let ids = [1, 2].map(|number| {
        write(&far, "l.txt", &format!("{number}\n"));
        git_ok(&far, &["add", "."]);
        git_dated_ok(&far, T0 + number, &["commit", "-q", "-m", "l"]);
        head_id(&far)
    });
    (sb, far, ids)
}

fn address(of: &Path) -> String {
    of.to_str().unwrap().replace('\\', "/")
}

fn config(dir: &Path) -> String {
    std::fs::read(dir.join(".git/config")).unwrap().escape_ascii().to_string()
}

/// An added submodule that fails is taken back, and `.git/config` is then the file it was, byte for byte.
#[test]
fn a_failed_add_leaves_a_configuration_that_is_not_utf8_as_it_was() {
    let (sb, far, _) = library("sub_bytes_config");
    let pair = Pair::empty(&sb);
    let dir = &pair.native;
    write(dir, "a.txt", "1\n");
    git_ok(dir, &["add", "."]);
    git_dated_ok(dir, T0, &["commit", "-q", "-m", "one"]);
    let mut bytes = std::fs::read(dir.join(".git/config")).unwrap();
    bytes.extend_from_slice(b"[user]\n\tname = J\xf6rg\n");
    std::fs::write(dir.join(".git/config"), &bytes).unwrap();
    std::fs::write(dir.join(".git/index.lock"), "").unwrap();
    let engine = native();
    let error = engine.add_submodule(&location(dir), &address(&far), "libs", None, None, &Cancel::new()).unwrap_err();
    assert_eq!(config(dir), bytes.escape_ascii().to_string(), "{error:#}");
    assert!(!dir.join(".gitmodules").exists() && !dir.join("libs").exists(), "{error:#}");
    std::fs::remove_file(dir.join(".git/index.lock")).unwrap();
}

/// An address that was set before, readable or not, is there again after an add that fails.
#[test]
fn a_failed_add_puts_the_address_back_that_was_set() {
    let (sb, far, _) = library("sub_bytes_add_url");
    for setting in [&b"\turl = /mine\n"[..], b"\turl = /mine/caf\xe9\n\tactive = false\n"] {
        let pair = Pair::empty(&sb);
        let dir = &pair.native;
        write(dir, "a.txt", "1\n");
        git_ok(dir, &["add", "."]);
        git_dated_ok(dir, T0, &["commit", "-q", "-m", "one"]);
        let own = [&std::fs::read(dir.join(".git/config")).unwrap(), &b"[submodule \"libs\"]\n"[..], setting].concat();
        std::fs::write(dir.join(".git/config"), own).unwrap();
        let before = config(dir);
        std::fs::write(dir.join(".git/index.lock"), "").unwrap();
        let outcome = native().add_submodule(&location(dir), &address(&far), "libs", None, None, &Cancel::new());
        assert!(format!("{:#}", outcome.unwrap_err()).contains("index.lock"));
        assert_eq!(config(dir), before);
        std::fs::remove_dir_all(&pair.git).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// `update = none`: `update --init` clones nothing, and still registers the submodule. An address that is set stays, as by
/// Git, whatever its bytes are; one of `.gitmodules` that cannot be written as it is stops the call before it writes.
#[test]
fn registering_a_submodule_that_is_not_updated_keeps_the_address_that_is_set() {
    let (sb, far, _) = library("sub_bytes_none");
    for (label, setting) in [
        ("the address", &b"\turl = /mine/caf\xe9\n"[..]),
        ("the address and active", b"\tactive = true\n\turl = /mine/caf\xe9\n"),
    ] {
        let pair = Pair::empty(&sb);
        pair.both(|dir| {
            git_ok(dir, &["submodule", "add", "-q", &address(&far), "lib"]);
            git_ok(dir, &["config", "-f", ".gitmodules", "submodule.lib.update", "none"]);
            git_ok(dir, &["add", "."]);
            git_dated_ok(dir, T0, &["commit", "-q", "-m", "one"]);
            git_ok(dir, &["config", "--remove-section", "submodule.lib"]);
            let own =
                [&std::fs::read(dir.join(".git/config")).unwrap(), &b"[submodule \"lib\"]\n"[..], setting].concat();
            std::fs::write(dir.join(".git/config"), own).unwrap();
        });
        git_ok(&pair.git, &["submodule", "update", "--init"]);
        let paths = ["lib".to_string()];
        native().initialize_submodules(&location(&pair.native), &paths, None, &Cancel::new()).unwrap();
        assert_eq!(config(&pair.native), config(&pair.git), "{label} (right: Git's)");
        // not set, and the address of `.gitmodules` is the odd one
        let dir = &pair.native;
        git_ok(dir, &["config", "--remove-section", "submodule.lib"]);
        let declared = b"[submodule \"lib\"]\n\tpath = lib\n\turl = /g\xe9\n\tupdate = none\n";
        std::fs::write(dir.join(".gitmodules"), declared).unwrap();
        let before = config(dir);
        let error = native().initialize_submodules(&location(dir), &paths, None, &Cancel::new()).unwrap_err();
        assert_eq!(config(dir), before, "{label}: {error:#}");
        assert!(format!("{error:#}").contains("not UTF-8 text"), "{label}: {error:#}");
        std::fs::remove_dir_all(&pair.git).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// File names that are not UTF-8 are for Linux: the other systems do not take them.
#[cfg(target_os = "linux")]
mod paths {
    use super::*;
    use sgd_core::Git;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    const ODD: &[u8] = b"lib\xe9";
    /// How the odd path is shown, and so what the app sends for it.
    const SHOWN: &str = "lib\u{fffd}";

    /// Everything below `dir` but the repositories' insides: names as bytes, and what the files hold.
    fn files(dir: &Path) -> String {
        fn walk(base: &Path, at: &Path, out: &mut Vec<String>) {
            for entry in std::fs::read_dir(at).unwrap().map(Result::unwrap) {
                let path = entry.path();
                let name = path.strip_prefix(base).unwrap().as_os_str().as_bytes().escape_ascii().to_string();
                if name == ".git" {
                    continue;
                }
                if path.is_dir() {
                    out.push(format!("{name}/"));
                    walk(base, &path, out);
                } else {
                    out.push(format!("{name}: {}", std::fs::read(&path).unwrap().escape_ascii()));
                }
            }
        }
        let mut out = Vec::new();
        walk(dir, dir, &mut out);
        out.sort();
        out.join("\n")
    }

    /// The repositories in `.git/modules`, with their HEAD and working folder.
    fn modules(dir: &Path) -> String {
        let Ok(entries) = std::fs::read_dir(dir.join(".git/modules")) else { return String::new() };
        let mut out: Vec<String> = entries
            .map(|entry| {
                let path = entry.unwrap().path();
                let head = std::fs::read(path.join("HEAD")).unwrap_or_default();
                let worktree = git_try(&path, &["config", "--file", "config", "core.worktree"]).text();
                format!("{} {} {worktree}", path.file_name().unwrap().as_bytes().escape_ascii(), head.escape_ascii())
            })
            .collect();
        out.sort();
        out.join("\n")
    }

    /// What an operation can change, for one side.
    fn state(dir: &Path) -> String {
        crate::common::cache_tree::assert_right(dir);
        let status = git_ok(dir, &["status", "--porcelain=v2"]);
        format!("{}\n--\n{}\n--\n{}\n--\n{status}", config(dir), files(dir), modules(dir))
    }

    fn link(dir: &Path, path: &[u8], id: &str) {
        let entry = [format!("160000,{id},").as_bytes(), path].concat();
        let mut command = common::command();
        command.arg("-C").arg(dir).args(["update-index", "--add", "--cacheinfo"]).arg(OsStr::from_bytes(&entry));
        assert!(command.status().unwrap().success());
    }

    fn commit(dir: &Path, time: i64) {
        git_ok(dir, &["add", ".gitmodules"]);
        git_dated_ok(dir, time, &["commit", "-q", "-m", "submodules"]);
    }

    /// One `[submodule]` section.
    fn section(name: &[u8], path: &[u8], address: &[u8]) -> Vec<u8> {
        [b"[submodule \"", name, b"\"]\n\tpath = ", path, b"\n\turl = ", address, b"\n"].concat()
    }

    /// `good` and the odd one, both recorded at the first commit and neither checked out, on both sides.
    fn pair(sb: &Sandbox, far: &Path, id: &str) -> Pair {
        let pair = Pair::empty(sb);
        let far = address(far);
        pair.both(|dir| {
            let text = [section(b"odd", ODD, far.as_bytes()), section(b"good", b"good", far.as_bytes())].concat();
            std::fs::write(dir.join(".gitmodules"), text).unwrap();
            link(dir, ODD, id);
            link(dir, b"good", id);
            commit(dir, T0);
            // the empty folders a checkout makes
            std::fs::create_dir(dir.join(OsStr::from_bytes(ODD))).unwrap();
            std::fs::create_dir(dir.join("good")).unwrap();
        });
        pair
    }

    fn assert_twins(pair: &Pair, label: &str) {
        assert_eq!(state(&pair.native), state(&pair.git), "{label} (right: Git's)");
    }

    /// `run` is refused with a word about `what`, and nothing is different afterwards.
    fn assert_refused<T: std::fmt::Debug>(
        dir: &Path,
        label: &str,
        what: &str,
        run: impl Fn(&Git) -> anyhow::Result<T>,
    ) {
        let before = state(dir);
        let outcome = run(&native());
        assert_eq!(state(dir), before, "{label}: something changed ({outcome:?})");
        let error = format!("{:#}", outcome.expect_err(label));
        assert!(error.contains("not UTF-8 text") && error.contains(what), "{label}: {error}");
    }

    fn some(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|path| path.to_string()).collect()
    }

    #[test]
    fn a_submodule_at_a_path_that_is_not_utf8_is_refused_and_the_other_ones_are_brought_as_by_git() {
        let (sb, far, ids) = library("sub_bytes_path");
        let pair = pair(&sb, &far, &ids[0]);
        let (git, ours) = (&pair.git, &pair.native);
        let at = location(ours);
        let cancel = Cancel::new();
        for paths in [some(&[SHOWN]), some(&["good", SHOWN]), some(&[SHOWN, "good"])] {
            assert_refused(ours, &format!("initialize {paths:?}"), SHOWN, |engine| {
                engine.initialize_submodules(&at, &paths, None, &cancel)
            });
        }
        // the other one, and the lists beside the odd one
        git_ok(git, &["submodule", "--quiet", "update", "--init", "--recursive", "--", "good"]);
        native().initialize_submodules(&at, &some(&["good"]), None, &cancel).unwrap();
        assert_twins(&pair, "initialize the other one");
        let engine = native();
        let listed: Vec<_> = engine.list_submodules(&at).unwrap().into_iter().map(|entry| entry.path).collect();
        assert_eq!(listed, ["good", SHOWN]);
        assert_eq!(engine.list_submodule_checkouts(&at).unwrap().len(), 1);
        assert_eq!(engine.read_submodule_declarations(&at, &cancel).unwrap().len(), 2);
        assert!(engine.status(&at).unwrap().changes.is_empty());
        // every one in use (the update after a pull): the odd one is not, so Git does not touch it
        pair.both(|dir| {
            link(dir, b"good", &ids[1]);
            git_dated_ok(dir, T0 + 5, &["commit", "-q", "-m", "moved"]);
        });
        git_ok(git, &["submodule", "--quiet", "update", "--recursive"]);
        native().check_out_recorded_submodules(&at, &[], None, &cancel).unwrap();
        assert_eq!(head_id(&ours.join("good")), ids[1]);
        assert_twins(&pair, "update the ones in use");
        git_ok(git, &["submodule", "--quiet", "sync", "--recursive", "--", "good"]);
        native().sync_submodule_url(&at, "good").unwrap();
        assert_twins(&pair, "sync the other one");
        // in use, by Git: now everything that would touch it is refused, whole
        pair.both(|dir| {
            git_ok(dir, &["submodule", "--quiet", "update", "--init"]);
            link(dir, b"good", &ids[0]);
            link(dir, ODD, &ids[1]);
            git_dated_ok(dir, T0 + 6, &["commit", "-q", "-m", "moved again"]);
        });
        assert!(ours.join(OsStr::from_bytes(ODD)).join("l.txt").exists());
        assert_refused(ours, "update all", SHOWN, |git| git.check_out_recorded_submodules(&at, &[], None, &cancel));
        assert_refused(ours, "latest", SHOWN, |git| git.check_out_latest_submodule(&at, SHOWN, None, &cancel));
        assert_refused(ours, "sync", SHOWN, |git| git.sync_submodule_url(&at, SHOWN));
        git_ok(git, &["submodule", "--quiet", "update", "--", "good"]);
        native().check_out_recorded_submodules(&at, &some(&["good"]), None, &cancel).unwrap();
        assert_twins(&pair, "update the other one");
        let unread: Vec<_> = native().status(&at).unwrap().unread.into_iter().map(|unread| unread.path).collect();
        assert_eq!(unread, [SHOWN], "the odd one has moved: it is named, not left out");
    }

    /// A name, an address or the address of the remote that is not UTF-8: Git uses the bytes, and text made of them would
    /// be another folder, or another server.
    #[test]
    fn a_name_or_an_address_that_is_not_utf8_is_refused_before_anything_is_written() {
        let (sb, far, ids) = library("sub_bytes_values");
        let far = address(&far);
        let cases: [(&str, &str, Vec<u8>, &[u8]); 8] = [
            ("name", "name", section(b"n\xe9", b"good", far.as_bytes()), b""),
            ("address", "address", section(b"good", b"good", &[far.as_bytes(), b"\xe9"].concat()), b""),
            (
                "configured address",
                "submodule.good.url",
                section(b"good", b"good", far.as_bytes()),
                b"[submodule \"good\"]\n\turl = /g\xe9\n",
            ),
            (
                "configured update",
                "submodule.good.update",
                section(b"good", b"good", far.as_bytes()),
                b"[submodule \"good\"]\n\tupdate = !true caf\xe9\n",
            ),
            (
                "configured active",
                "submodule.good.active",
                section(b"good", b"good", far.as_bytes()),
                b"[submodule \"good\"]\n\tactive = \xe9\n",
            ),
            (
                "configured branch",
                "submodule.good.branch",
                section(b"good", b"good", far.as_bytes()),
                b"[submodule \"good\"]\n\tbranch = \xe9\n",
            ),
            (
                "the remote of the branch, for a relative address",
                "branch.main.remote",
                section(b"good", b"good", b"../far"),
                b"[branch \"main\"]\n\tremote = o\xe9\n",
            ),
            (
                "remote's address",
                "remote.origin.url",
                section(b"good", b"good", b"../far"),
                b"[remote \"origin\"]\n\turl = /g\xe9/x\n",
            ),
        ];
        for (label, what, text, setting) in cases {
            let pair = Pair::empty(&sb);
            let dir = &pair.native;
            std::fs::write(dir.join(".gitmodules"), text).unwrap();
            link(dir, b"good", &ids[0]);
            commit(dir, T0);
            let configured = [std::fs::read(dir.join(".git/config")).unwrap(), setting.to_vec()].concat();
            std::fs::write(dir.join(".git/config"), configured).unwrap();
            std::fs::create_dir(dir.join("good")).unwrap();
            assert_refused(dir, label, what, |git| {
                git.initialize_submodules(&location(dir), &some(&["good"]), None, &Cancel::new())
            });
            std::fs::remove_dir_all(&pair.git).unwrap();
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// A submodule that moves to a commit with an odd submodule of its own: seen in that commit, before the move.
    #[test]
    fn an_odd_path_in_the_commit_a_submodule_moves_to_is_seen_before_the_move() {
        let (sb, far, ids) = library("sub_bytes_nested");
        let middle = sb.path("middle");
        std::fs::create_dir_all(&middle).unwrap();
        git_ok(&middle, &["init", "-q", "--initial-branch=main"]);
        write(&middle, "m.txt", "1\n");
        git_ok(&middle, &["add", "."]);
        git_dated_ok(&middle, T0, &["commit", "-q", "-m", "m"]);
        let first = head_id(&middle);
        std::fs::write(middle.join(".gitmodules"), section(b"odd", ODD, address(&far).as_bytes())).unwrap();
        link(&middle, ODD, &ids[0]);
        commit(&middle, T0 + 1);
        let second = head_id(&middle);
        let pair = Pair::empty(&sb);
        let dir = &pair.native;
        std::fs::write(dir.join(".gitmodules"), section(b"good", b"good", address(&middle).as_bytes())).unwrap();
        link(dir, b"good", &first);
        commit(dir, T0);
        git_ok(dir, &["submodule", "--quiet", "update", "--init"]);
        git_ok(&dir.join("good"), &["fetch", "-q"]);
        link(dir, b"good", &second);
        git_dated_ok(dir, T0 + 2, &["commit", "-q", "-m", "moved"]);
        assert_refused(dir, "nested", SHOWN, |git| {
            git.initialize_submodules(&location(dir), &some(&["good"]), None, &Cancel::new())
        });
        assert_eq!(head_id(&dir.join("good")), first);
    }

    /// A superproject with `lib` checked out, whose repository is on the branch `caf\xe9`.
    fn on_odd_branch(name: &str) -> (Sandbox, Pair, std::path::PathBuf) {
        let (sb, far, ids) = library(name);
        let pair = Pair::empty(&sb);
        let dir = &pair.native;
        git_ok(dir, &["submodule", "add", "-q", &address(&far), "lib"]);
        git_dated_ok(dir, T0, &["commit", "-q", "-m", "one"]);
        let own = dir.join(".git/modules/lib");
        std::fs::write(own.join("refs/heads").join(OsStr::from_bytes(b"caf\xe9")), format!("{}\n", ids[1])).unwrap();
        std::fs::write(own.join("HEAD"), b"ref: refs/heads/caf\xe9\n").unwrap();
        (sb, pair, own)
    }

    /// The list names the commit of a branch whose name is not UTF-8, loose or packed, and sees that it moved.
    #[test]
    fn a_submodule_on_a_branch_that_is_not_utf8_is_read() {
        let (_sb, pair, _) = on_odd_branch("sub_bytes_branch");
        let dir = &pair.native;
        let lib = dir.join("lib");
        let entry = || native().list_submodules(&location(dir)).unwrap().remove(0);
        let first = entry();
        assert_eq!((first.head.as_deref(), first.branch.as_deref()), (Some(&*head_id(&lib)), Some("caf\u{fffd}")));
        // (only the file of the branch changes)
        git_dated_ok(&lib, T0 + 50, &["commit", "-q", "--allow-empty", "-m", "more"]);
        let moved = entry();
        assert_eq!(moved.head.as_deref(), Some(&*head_id(&lib)));
        assert_ne!(moved.head, first.head);
        assert_ne!(moved.stamp, first.stamp, "the move is not seen");
        git_ok(&lib, &["pack-refs", "--all"]);
        assert_eq!(entry().head.as_deref(), Some(&*head_id(&lib)), "packed");
    }

    /// The `.git` file of a submodule leads to a folder that is not UTF-8: the submodule is there and is read. What would
    /// write by that path as text names it and changes nothing.
    #[test]
    fn a_submodule_whose_repository_is_in_a_folder_that_is_not_utf8_is_read_and_not_written() {
        let (_sb, pair, own) = on_odd_branch("sub_bytes_gitdir");
        let dir = &pair.native;
        let odd = own.with_file_name(OsStr::from_bytes(ODD));
        std::fs::rename(&own, &odd).unwrap();
        std::fs::write(dir.join("lib/.git"), b"gitdir: ../.git/modules/lib\xe9\n").unwrap();
        let entry = native().list_submodules(&location(dir)).unwrap().remove(0);
        assert_eq!(entry.git_directory.unwrap().canonicalize().unwrap(), odd.canonicalize().unwrap());
        assert_eq!(entry.head.as_deref(), Some(&*head_id(&dir.join("lib"))));
        git_ok(dir, &["config", "-f", ".gitmodules", "submodule.lib.url", "/elsewhere"]);
        let before = (state(dir), std::fs::read(odd.join("config")).unwrap());
        let error = native().sync_submodule_url(&location(dir), "lib").unwrap_err();
        assert_eq!((state(dir), std::fs::read(odd.join("config")).unwrap()), before, "{error:#}");
        assert!(format!("{error:#}").contains("not UTF-8 text"), "{error:#}");
    }
}
