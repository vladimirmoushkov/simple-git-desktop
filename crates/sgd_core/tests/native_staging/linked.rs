//! A checkout reached through a junction or a folder link: stage, unstage, stage lines, commit and create a branch
//! with the engine and with Git, both through the same link, and compare the results.
//!
//! On some Windows systems an exclusive create of a file below a link answers "already exists" for a file that is not
//! there (the system, not the engine, says so). Every write of the index goes through one lock and one private copy of
//! the index in the repository's folder, and libgit2 opens the checkout for the blobs and the commit; they all have to
//! use the folder the link leads to. The tests below fail on such a system when they do not.

use crate::compare::*;
use crate::lines::request;
use crate::support::*;
use sgd_core::native_write::create_branch;
use sgd_core::{Cancel, DiffKind, LinePick, PickedLine};
use std::path::Path;

#[derive(Clone, Copy, Debug)]
enum Link {
    Junction,
    Symbolic,
}

fn make_link(kind: Link, link: &Path, target: &Path) -> bool {
    match kind {
        #[cfg(windows)]
        Link::Junction => std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success()),
        #[cfg(not(windows))]
        Link::Junction => false,
        Link::Symbolic => {
            #[cfg(windows)]
            let result = std::os::windows::fs::symlink_dir(target, link);
            #[cfg(not(windows))]
            let result = std::os::unix::fs::symlink(target, link);
            result.is_ok()
        }
    }
}

/// The pair of `Rig::based` with both checkouts moved to `real-*` and the names the tests use made links to them. None
/// where the machine cannot make that kind of link.
fn linked(name: &str, kind: Link) -> Option<Rig> {
    let rig = Rig::based(name);
    for d in [&rig.pair.git, &rig.pair.native] {
        let real = d.parent().unwrap().join(format!("real-{}", d.file_name().unwrap().to_string_lossy()));
        std::fs::rename(d, &real).unwrap();
        if !make_link(kind, d, &real) {
            evidence("links", format!("{name}: this machine cannot make a {kind:?} link; the case was not run"));
            return None;
        }
    }
    Some(rig)
}

/// How a link is made. `Powershell` makes a junction with `New-Item -ItemType Junction`, which does not take the same path
/// through the system as `mklink /J`.
#[derive(Clone, Copy, Debug)]
enum Maker {
    Mklink,
    #[cfg_attr(not(windows), allow(dead_code))]
    Powershell,
    Symbolic,
}

fn make_with(maker: Maker, link: &Path, target: &Path) -> bool {
    match maker {
        Maker::Mklink => make_link(Link::Junction, link, target),
        Maker::Symbolic => make_link(Link::Symbolic, link, target),
        #[cfg(windows)]
        Maker::Powershell => std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command"])
            .arg(format!(
                "New-Item -ItemType Junction -Path '{}' -Target '{}' | Out-Null",
                link.display(),
                target.display()
            ))
            .stdout(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success()),
        #[cfg(not(windows))]
        Maker::Powershell => false,
    }
}

/// The pair of `Rig::based` with both checkouts moved into one folder that a link makes reachable under another name: the
/// checkouts themselves are real folders, a parent of theirs is the link.
fn below_a_link(name: &str, maker: Maker) -> Option<Rig> {
    let mut rig = Rig::based(name);
    let root = rig.pair.git.parent().unwrap().to_path_buf();
    let real = root.join("real-parent");
    std::fs::create_dir_all(&real).unwrap();
    for d in [&rig.pair.git, &rig.pair.native] {
        std::fs::rename(d, real.join(d.file_name().unwrap())).unwrap();
    }
    let via = root.join("via-parent");
    if !make_with(maker, &via, &real) {
        evidence("links", format!("{name}: this machine cannot make a {maker:?} link; the case was not run"));
        return None;
    }
    rig.pair.git = via.join(rig.pair.git.file_name().unwrap());
    rig.pair.native = via.join(rig.pair.native.file_name().unwrap());
    Some(rig)
}

fn each_parent_link(name: &str, body: impl Fn(&Rig)) {
    for maker in [Maker::Mklink, Maker::Powershell, Maker::Symbolic] {
        if let Some(rig) = below_a_link(&format!("{name}_{}", format!("{maker:?}").to_lowercase()), maker) {
            body(&rig);
        }
    }
}

fn each_link(name: &str, body: impl Fn(&Rig)) {
    for kind in [Link::Junction, Link::Symbolic] {
        if let Some(rig) = linked(&format!("{name}_{}", format!("{kind:?}").to_lowercase()), kind) {
            body(&rig);
        }
    }
}

/// The folder a link leads to, as the engine opens it (`\\?\` taken off). Win32 `CreateDirectoryW` and an exclusive
/// create below a link fail on some Windows systems (error 183 and 80 here, under the profile's temporary folder) where
/// Git's own tools succeed, so a test that makes a folder below a link makes it through this path.
fn real_folder(link: &Path) -> std::path::PathBuf {
    let resolved = std::fs::canonicalize(link).unwrap();
    let text = resolved.to_string_lossy();
    std::path::PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text).to_string())
}

fn write_below_link(link: &Path, name: &str, text: &str) {
    write(&real_folder(link), name, text);
}

fn stage_and_unstage(rig: &Rig) {
    rig.both(|d| {
        write(d, "a.txt", "a changed\n");
        write(d, "new.txt", "new\n");
        write_below_link(d, "dir/inner.txt", "inner\n");
    });
    assert_eq!(rig.stage("stage through the link", &["a.txt", "new.txt", "dir/inner.txt"]), Outcome::Done);
    assert!(git_ok(&rig.pair.native, &["diff", "--cached", "--name-only"]).contains("dir/inner.txt"));
    assert_eq!(rig.unstage("unstage through the link", &["new.txt", "a.txt"]), Outcome::Done);
    assert_eq!(git_ok(&rig.pair.native, &["diff", "--cached", "--name-only"]).trim(), "dir/inner.txt");
    assert!(lock_files(&rig.pair.native).is_empty(), "{:?}", lock_files(&rig.pair.native));
}

#[test]
fn staging_and_unstaging_through_a_link_match_git() {
    each_link("link_stage", stage_and_unstage);
}

fn lines_through(rig: &Rig) {
    rig.both(|d| write(d, "f.txt", &(1..=20).map(|n| format!("line {n}\n")).collect::<String>()));
    rig.commit_all("lines", T0 + 300);
    rig.both(|d| {
        write(
            d,
            "f.txt",
            &(1..=20)
                .map(|n| if n % 5 == 0 { format!("LINE {n}\n") } else { format!("line {n}\n") })
                .collect::<String>(),
        )
    });
    assert_eq!(rig.lines("lines through the link", "f.txt", DiffKind::Worktree, |n| n < 2), Outcome::Done);
    assert_eq!(rig.lines("unstage lines through the link", "f.txt", DiffKind::Index, |n| n == 0), Outcome::Done);
    // a request that no longer matches is refused through the link as it is anywhere else
    let mut pick = LinePick::default();
    pick.added.push(PickedLine { number: 5, text: "not the text".to_string() });
    let refused = outcome(rig.native.apply_lines(
        &location(&rig.pair.native),
        &request(&rig.pair.native, "f.txt", DiffKind::Worktree),
        &pick,
    ));
    assert!(matches!(refused, Outcome::Git { .. }), "{refused:?}");
    assert!(lock_files(&rig.pair.native).is_empty());
}

#[test]
fn staging_lines_through_a_link_matches_git() {
    each_link("link_lines", lines_through);
}

fn commit_and_branch(rig: &Rig) {
    rig.both(|d| write(d, "a.txt", "a committed through the link\n"));
    assert_eq!(rig.stage("stage", &["a.txt"]), Outcome::Done);
    let (oracle, result) = commit_pair(&rig.pair, "through a link", T0 + 400);
    assert!(oracle.ok(), "{}", oracle.text());
    result.expect("the commit through the link");
    assert_same("commit through the link", &rig.pair);
    git_ok(&rig.pair.git, &["switch", "-q", "-c", "through-link"]);
    create_branch(&native(), &location(&rig.pair.native), "through-link", &Cancel::new())
        .expect("the new branch through the link");
    assert_same("a new branch through the link", &rig.pair);
}

#[test]
fn a_commit_and_a_new_branch_through_a_link_match_git() {
    each_link("link_commit", commit_and_branch);
}

/// A switch through a link creates the folders of the branch it moves to, as Git does (the folders are made through the
/// folder the link leads to; made through the link they failed here with error 183 while Git's own mkdir did not).
fn switch_with_new_folders(rig: &Rig) {
    rig.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "deep"]);
        write_below_link(d, "dir/sub/new.txt", "new\n");
        write_below_link(d, "other/deeper/still/x.txt", "x\n");
        git_ok(d, &["add", "."]);
        git_dated_ok(d, T0 + 500, &["commit", "-q", "-m", "folders"]);
        git_ok(d, &["switch", "-q", "main"]);
    });
    git_ok(&rig.pair.git, &["switch", "-q", "deep"]);
    sgd_core::native_write::switch_branch(&native(), &location(&rig.pair.native), "deep", &Cancel::new())
        .expect("the switch through the link");
    assert_same_state(&rig.pair, "a switch that creates folders, through a link");
    assert_eq!(read(&real_folder(&rig.pair.native), "dir/sub/new.txt"), "new\n");
}

#[test]
fn a_switch_through_a_link_creates_its_folders_like_git() {
    each_link("link_switch", switch_with_new_folders);
}

/// A junction named as a folder is a folder to Git for Windows: the files inside are staged, not a link of mode 120000.
#[cfg(windows)]
#[test]
fn a_junction_named_as_a_folder_has_its_files_staged_like_git_does() {
    let rig = Rig::based("junction_folder");
    let made = std::cell::Cell::new(true);
    rig.both(|d| {
        let target = d.parent().unwrap().join(format!("outside-{}", d.file_name().unwrap().to_string_lossy()));
        std::fs::create_dir_all(target.join("sub")).unwrap();
        write(&target, "x.txt", "inside the junction\n");
        write(&target, "sub/y.txt", "deeper\n");
        made.set(made.get() & make_link(Link::Junction, &d.join("jn"), &target));
    });
    assert!(made.get(), "this machine cannot make a junction");
    assert_eq!(rig.stage("stage the junction by name", &["jn"]), Outcome::Done);
    let listing = git_ok(&rig.pair.native, &["ls-files", "-s", "--", "jn"]);
    assert!(listing.contains("jn/x.txt") && listing.contains("jn/sub/y.txt"), "{listing}");
    assert!(!listing.contains("120000"), "{listing}");
}

/// A folder above the checkout is the link (a junction made by `mklink /J` or by PowerShell, or a folder symbolic link):
/// staging, a commit, a new branch and a switch that creates folders match Git's.
#[test]
fn a_checkout_below_a_linked_folder_is_staged_committed_and_switched_like_git_does() {
    each_parent_link("below_link_stage", stage_and_unstage);
    each_parent_link("below_link_commit", commit_and_branch);
    each_parent_link("below_link_switch", switch_with_new_folders);
}

/// A link that leads nowhere. (Windows has two kinds: this is the one for a file, which `remove_file` takes away again.)
fn make_link_to_nothing(link: &Path, goal: &str) -> bool {
    #[cfg(windows)]
    let result = std::os::windows::fs::symlink_file(goal, link);
    #[cfg(not(windows))]
    let result = std::os::unix::fs::symlink(goal, link);
    result.is_ok()
}

/// Links in conflict that lead nowhere, staged with the folder they are in: the link that is there is recorded, and nothing is
/// taken for deleted.
#[test]
fn a_conflict_of_links_is_staged_with_its_folder() {
    let rig = Rig::based("li_conflict");
    if !make_link_to_nothing(&rig.pair.git.parent().unwrap().join("probe"), "none") {
        evidence("links", "this account may not make links; the case was not run".to_string());
        return;
    }
    let link = |goal: &str| {
        rig.both(|d| {
            let link = d.join("d/l");
            if link.symlink_metadata().is_ok() {
                std::fs::remove_file(&link).unwrap();
            }
            assert!(make_link_to_nothing(&link, goal));
        });
    };
    rig.both(|d| {
        git_ok(d, &["config", "core.symlinks", "true"]);
        write(d, "d/f.txt", "f\n");
    });
    link("base");
    rig.commit_all("base", 1_600_000_000);
    rig.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "theirs"]);
    });
    link("theirs");
    rig.commit_all("theirs", 1_600_000_100);
    rig.both(|d| {
        git_ok(d, &["switch", "-q", "main"]);
    });
    link("ours");
    rig.commit_all("ours", 1_600_000_200);
    rig.both(|d| {
        git_try(d, &["merge", "-q", "theirs"]);
        assert!(git_ok(d, &["status", "--porcelain"]).contains("UU d/l"));
    });
    assert_eq!(rig.stage("the folder", &["d"]), Outcome::Done);
    let staged = git_ok(&rig.pair.native, &["ls-files", "--stage"]);
    assert!(staged.lines().any(|line| line.starts_with("120000 ") && line.ends_with(" 0\td/l")), "{staged}");
}
