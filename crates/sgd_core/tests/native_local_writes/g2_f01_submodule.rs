//! G2 finding 1: a move to a commit without the submodule must not delete the submodule's folder.

use super::g2_common::*;
use super::support::*;
use sgd_core::native_write::{merge_branch_with_notices, switch_branch_with_notices};
use sgd_core::{Cancel, CherryPickOptions};
use std::path::Path;

/// What a person can have done in the submodule `sub` before a branch without it is entered.
fn prepare(d: &Path, kind: &str) {
    let sub = d.join("sub");
    match kind {
        "clean" => {}
        "edited" => write(d, "sub/s.txt", "edited\n"),
        "untracked" => write(d, "sub/my-work.txt", "uncommitted work inside the submodule\n"),
        "another commit" => {
            write(d, "sub/new.txt", "new\n");
            git_ok(&sub, &["add", "new.txt"]);
            git_dated_ok(&sub, T0 + 350, &["commit", "-q", "-m", "only here"]);
        }
        "not checked out" => drop(git_ok(d, &["submodule", "--quiet", "deinit", "-f", "sub"])),
        "a file in the empty folder" => {
            git_ok(d, &["submodule", "--quiet", "deinit", "-f", "sub"]);
            write(d, "sub/mine.txt", "mine\n");
        }
        "no folder" => std::fs::remove_dir_all(&sub).unwrap(),
        _ => unreachable!(),
    }
}

const PREPARED: [&str; 7] =
    ["clean", "edited", "untracked", "another commit", "not checked out", "a file in the empty folder", "no folder"];

fn all_below(folder: &Path) -> Vec<(std::path::PathBuf, Option<Vec<u8>>)> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        found.push((path.clone(), std::fs::read(&path).ok()));
        if path.is_dir() {
            found.extend(all_below(&path));
        }
    }
    found.sort();
    found
}

/// A branch without the submodule is entered by each way there is: the entry goes, the folder stays with all that it holds and
/// is named, and an empty one goes.
#[test]
fn a_dropped_submodule_keeps_its_folder_as_with_git() {
    for (way, how) in ["switch", "merge", "fast-forward", "pick"].into_iter().flat_map(|w| PREPARED.map(|k| (w, k))) {
        let case = format!("{way}, {how}");
        let sb = Sandbox::new(&format!("g2_f01_{}", case.replace([' ', ',', '-'], "_")));
        let pair = Pair::new(&sb);
        let src = submodule_source(&sb);
        add_submodule(&pair, &src);
        pair.both(|d| {
            git_ok(d, &["switch", "-q", "-c", "drop"]);
            git_ok(d, &["rm", "-q", "--cached", "sub"]);
            git_ok(d, &["rm", "-q", "-f", ".gitmodules"]);
            git_dated_ok(d, T0 + 310, &["commit", "-q", "-m", "drop sub"]);
            // (Git leaves the folder here as well, and takes it over on the way back)
            git_ok(d, &["switch", "-q", "main"]);
            if matches!(way, "merge" | "pick") {
                write(d, "ahead.txt", "ahead\n");
                git_ok(d, &["add", "ahead.txt"]);
                git_dated_ok(d, T0 + 320, &["commit", "-q", "-m", "ahead"]);
            }
            prepare(d, how);
        });
        let d = pair.native.clone();
        let held = all_below(&d.join("sub"));
        let (git, location, time) = (native_dated(T0 + 400), pair.location(), T0 + 400);
        let notices = match way {
            "switch" => {
                git_dated_ok(&pair.git, time, &["switch", "-q", "drop"]);
                switch_branch_with_notices(&git, &location, "drop", &Cancel::new())
            }
            "pick" => {
                git_dated_ok(&pair.git, time, &["cherry-pick", "drop"]);
                let ids = [git_ok(&d, &["rev-parse", "drop"]).trim().to_string()];
                let options = CherryPickOptions { record_origin: false, no_commit: false, mainline: None };
                git.cherry_pick(&location, &ids, &options, None, &Cancel::new()).map(|result| result.notices)
            }
            _ => {
                git_dated_ok(&pair.git, time, &["merge", "-q", "--no-edit", "drop"]);
                merge_branch_with_notices(&git, &location, "main", &head_id(&d), "drop", None, &Cancel::new())
            }
        };
        let notices = notices.unwrap_or_else(|error| panic!("{case}: {error}"));
        assert_same(&case, &pair);
        assert_eq!(pair.git.join("sub").exists(), d.join("sub").exists(), "{case}");
        let stays = !matches!(how, "not checked out" | "no folder");
        assert_eq!(d.join("sub").exists(), stays, "{case}");
        assert!(all_below(&d.join("sub")) == held, "{case}: something in the folder changed");
        let said = notices.iter().filter(|notice| notice.starts_with("sub was left in place")).count();
        assert_eq!((said, notices.len()), if stays { (1, 1) } else { (0, 0) }, "{case}: {notices:?}");
        if way == "switch" {
            // (and back: Git takes a repository in the folder as it is, and refuses for a file of nobody's)
            let oracle = git_dated_try(&pair.git, T0 + 500, &["switch", "-q", "main"]);
            let back = switch_branch_with_notices(&native_dated(T0 + 500), &location, "main", &Cancel::new());
            if oracle.ok() && back.is_ok() {
                assert_same(&format!("{case}, and back"), &pair);
            }
            assert!(!oracle.ok() || back.is_ok() || back.as_ref().is_err_and(is_unsupported), "{case}: {back:?}");
            assert!(!stays || all_below(&d.join("sub")) == held, "{case}, and back: something in the folder changed");
        }
    }
}

/// Git deletes the submodule's folder for a file that comes there, with work that is nowhere else.
#[test]
fn a_file_in_the_place_of_a_submodule_with_files_is_refused() {
    for inside in [false, true] {
        let sb = Sandbox::new(&format!("g2_f01_file_{inside}"));
        let pair = Pair::new(&sb);
        let src = submodule_source(&sb);
        add_submodule(&pair, &src);
        let d = pair.native.clone();
        git_ok(&d, &["switch", "-q", "-c", "file", "nosub"]);
        std::fs::rename(d.join("sub"), sb.path("held")).unwrap();
        write(&d, if inside { "sub/file.txt" } else { "sub" }, "a file\n");
        git_ok(&d, &["add", "sub"]);
        git_dated_ok(&d, T0 + 310, &["commit", "-q", "-m", "file"]);
        git_ok(&d, &["switch", "-q", "main"]);
        let _ = std::fs::remove_dir(d.join("sub"));
        std::fs::rename(sb.path("held"), d.join("sub")).unwrap();
        write(&d, "sub/my-work.txt", "work\n");
        let (before, held) = (snapshot(&d), all_below(&d.join("sub")));
        let error = switch_branch_with_notices(&native(), &pair.location(), "file", &Cancel::new()).unwrap_err();
        assert!(is_unsupported(&error), "{error}");
        assert!(error.to_string().contains("this would put files where the submodule sub is"), "{error}");
        assert_eq!(snapshot(&d), before, "a refusal changes nothing");
        assert!(all_below(&d.join("sub")) == held);
    }
}

/// The same with a name that differs only in its capitals, which is one name on the disks of Windows and macOS. (The engine
/// goes by the names that the folder lists, so that `core.ignoreCase` is enough to ask for this on any disk.)
#[test]
fn a_file_whose_name_is_a_submodules_in_capitals_is_refused() {
    for (way, inside) in [("switch", false), ("switch", true), ("merge", false), ("merge", true)] {
        let case = format!("{way}, {}", if inside { "SUB/file.txt" } else { "SUB" });
        let sb = Sandbox::new(&format!("g2_f01_capitals_{way}_{inside}"));
        let pair = Pair::new(&sb);
        let src = submodule_source(&sb);
        add_submodule(&pair, &src);
        let d = pair.native.clone();
        git_ok(&d, &["config", "core.ignorecase", "true"]);
        // (made without files: a disk with one name for both cannot hold them)
        let repo = git2::Repository::open(&d).unwrap();
        let main = repo.head().unwrap().peel_to_commit().unwrap();
        let mut tree = repo.treebuilder(Some(&main.tree().unwrap())).unwrap();
        tree.remove("sub").unwrap();
        let file = repo.blob(b"a file\n").unwrap();
        if inside {
            let mut below = repo.treebuilder(None).unwrap();
            below.insert("file.txt", file, 0o100644).unwrap();
            tree.insert("SUB", below.write().unwrap(), 0o040000).unwrap();
        } else {
            tree.insert("SUB", file, 0o100644).unwrap();
        }
        let tree = repo.find_tree(tree.write().unwrap()).unwrap();
        let by = git2::Signature::new("Test", "test@example.com", &git2::Time::new(T0 + 310, 0)).unwrap();
        repo.commit(Some("refs/heads/file"), &by, &by, "file", &tree, &[&main]).unwrap();
        write(&d, "sub/my-work.txt", "work\n");
        let (before, held) = (snapshot(&d), all_below(&d.join("sub")));
        let (git, location) = (native(), pair.location());
        let done = match way {
            "switch" => switch_branch_with_notices(&git, &location, "file", &Cancel::new()),
            _ => merge_branch_with_notices(&git, &location, "main", &head_id(&d), "file", None, &Cancel::new()),
        };
        let error = done.expect_err(&case);
        assert!(error.to_string().contains("SUB"), "{case}: {error}");
        assert_eq!(snapshot(&d), before, "{case}: a refusal changes nothing");
        assert!(all_below(&d.join("sub")) == held, "{case}: something in the folder changed");
    }
}
