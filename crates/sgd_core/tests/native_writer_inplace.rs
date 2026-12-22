//! The shared working-file writer writes a regular file in place, as Git does (the old file removed, the new one created
//! at its own name): what that must keep, against the temporary-file-and-rename it replaced.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use sgd_core::native_write::switch_branch;
#[cfg(windows)]
use sgd_core::native_write::switch_branch_with_notices;
use support::*;

fn repository(sb: &Sandbox, name: &str) -> std::path::PathBuf {
    let dir = sb.path(name);
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(&dir, &["config", "user.name", COMMITTER.0]);
    git_ok(&dir, &["config", "user.email", COMMITTER.1]);
    git_ok(&dir, &["config", "core.autocrlf", "false"]);
    write(&dir, "a.txt", "one\n");
    write(&dir, "sub/b.txt", "bee\n");
    git_ok(&dir, &["add", "."]);
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "first"]);
    git_ok(&dir, &["switch", "-q", "-c", "other"]);
    write(&dir, "a.txt", "two\n");
    write(&dir, "sub/b.txt", "BEE\n");
    git_ok(&dir, &["add", "."]);
    git_dated_ok(&dir, T0 + 60, &["commit", "-q", "-m", "second"]);
    git_ok(&dir, &["switch", "-q", "main"]);
    dir
}

/// A hard link keeps the content of the other name: the old name is removed, never written into.
#[test]
fn a_hard_link_keeps_the_content_of_its_other_name() {
    let sb = Sandbox::new("inplace_hardlink");
    let dir = repository(&sb, "r");
    let other_name = dir.join("linked.txt");
    std::fs::hard_link(dir.join("a.txt"), &other_name).unwrap();
    switch_branch(&native(), &location(&dir), "other", &Cancel::new()).expect("the switch");
    assert_eq!(read(&dir, "a.txt"), "two\n");
    assert_eq!(std::fs::read_to_string(&other_name).unwrap(), "one\n", "the other name keeps its bytes");
}

/// A file another program holds open with delete sharing: replaced (Windows 10+ frees the name at once), or, where the
/// removal stays pending and the create is refused, tried again briefly and then named in a notice. The rest of the move
/// is done either way.
#[cfg(windows)]
#[test]
fn a_file_held_open_with_delete_sharing_is_named_when_it_cannot_be_replaced() {
    use std::os::windows::fs::OpenOptionsExt;
    let sb = Sandbox::new("inplace_delete_pending");
    let dir = repository(&sb, "r");
    // 7 = read, write and delete sharing: the delete succeeds and the name stays taken until the handle is closed
    let held = std::fs::OpenOptions::new().read(true).share_mode(7).open(dir.join("a.txt")).unwrap();
    let outcome = switch_branch_with_notices(&native(), &location(&dir), "other", &Cancel::new());
    let notices = match outcome {
        Ok(notices) => notices,
        Err(error) => vec![format!("{error:#}")],
    };
    drop(held);
    let said = notices.join("\n");
    // Windows 10 and later delete with POSIX semantics, so the name is free at once and the file is replaced; on a system
    // where it stays pending, the file must be named instead. Either way nothing is silently wrong.
    assert!(read(&dir, "a.txt") == "two\n" || said.contains("a.txt"), "replaced or named: {said}");
    // the file that could be written was written
    assert_eq!(read(&dir, "sub/b.txt"), "BEE\n");
}

/// The writer relies on `create_new` alone to keep a write inside the working folder when a link stands at the target's
/// name: it must be refused for a link whose target is missing, and make nothing at the target. A plain create does go
/// through such a link (shown here too), so an answer that came from following it would be seen. Windows answers
/// "access denied" instead of "exists" for a name a folder has, and so for a junction and a link to a folder.
#[test]
fn an_exclusive_create_does_not_go_through_a_dangling_link() {
    use std::io::ErrorKind::{AlreadyExists, PermissionDenied};
    let folder_there = if cfg!(windows) { PermissionDenied } else { AlreadyExists };
    let sb = Sandbox::new("inplace_dangling");
    let (inside, outside) = (sb.path("inside"), sb.path("outside"));
    std::fs::create_dir_all(&inside).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let is_empty = |what: &str| {
        assert!(std::fs::read_dir(&outside).unwrap().next().is_none(), "{what}: something was made at the target");
    };
    let exclusive = |link: &std::path::Path, what: &str, kind: std::io::ErrorKind| {
        assert!(!link.exists() && std::fs::symlink_metadata(link).is_ok(), "{what}: a dangling link is there");
        let answer = std::fs::OpenOptions::new().write(true).create_new(true).open(link);
        assert_eq!(answer.err().map(|error| error.kind()), Some(kind), "{what}: create_new");
        let answer = std::fs::create_dir(link);
        assert_eq!(answer.err().map(|error| error.kind()), Some(AlreadyExists), "{what}: create_dir");
        is_empty(what);
        assert!(std::fs::symlink_metadata(link).is_ok(), "{what}: the link is still there");
    };

    // what an ordinary folder answers, for comparison
    let folder = inside.join("folder");
    std::fs::create_dir(&folder).unwrap();
    let answer = std::fs::OpenOptions::new().write(true).create_new(true).open(&folder);
    assert_eq!(answer.err().map(|error| error.kind()), Some(folder_there), "an ordinary folder: create_new");

    #[cfg(windows)]
    {
        // a junction needs no right of its own
        let (gone, junction) = (outside.join("gone"), inside.join("junction"));
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([&junction, &gone])
            .stdout(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        assert!(made, "the junction is made");
        exclusive(&junction, "a dangling junction", folder_there);
    }

    #[cfg(windows)]
    let link_file = |target: &std::path::Path, link: &std::path::Path| std::os::windows::fs::symlink_file(target, link);
    #[cfg(unix)]
    let link_file = |target: &std::path::Path, link: &std::path::Path| std::os::unix::fs::symlink(target, link);
    let (target, link) = (outside.join("new.txt"), inside.join("link.txt"));
    if let Err(error) = link_file(&target, &link) {
        evidence("dangling link", format!("symbolic links not tried: this account cannot make them ({error})"));
        return;
    }
    exclusive(&link, "a dangling link to a file", AlreadyExists);
    #[cfg(windows)]
    {
        let link = inside.join("folder-link");
        std::os::windows::fs::symlink_dir(outside.join("gone"), &link).unwrap();
        exclusive(&link, "a dangling link to a folder", folder_there);
    }
    // the control: without `create_new` the same open follows the link
    std::fs::File::create(&link).expect("a plain create goes through the link");
    assert!(target.is_file(), "the control shows that following the link is noticed");
    evidence("dangling link", "symbolic links tried, the control followed one");
}

/// A link's target is bytes, not text: one that is not UTF-8, and one with a `\` (a letter like any other here), are made
/// as Git makes them, and a link that was made again with the same target is still the branch's.
#[cfg(unix)]
#[test]
fn links_to_names_that_are_not_text_or_hold_a_backslash_are_gits() {
    use std::os::unix::ffi::OsStrExt;
    let sb = Sandbox::new("inplace_links");
    let targets: [&[u8]; 2] = [b"caf\xe9", b"a\\b"];
    let make = |dir: &std::path::Path| {
        for (number, target) in targets.iter().enumerate() {
            let link = dir.join(format!("link{number}"));
            let _ = std::fs::remove_file(&link);
            std::os::unix::fs::symlink(std::ffi::OsStr::from_bytes(target), link).unwrap();
        }
    };
    let state = |dir: &std::path::Path| {
        let links: Vec<_> = (0..targets.len()).map(|n| std::fs::read_link(dir.join(format!("link{n}"))).ok()).collect();
        let status = git_ok(dir, &["status", "--porcelain"]);
        (links, git_ok(dir, &["symbolic-ref", "HEAD"]), git_ok(dir, &["ls-files", "-s"]), status)
    };
    let (theirs, ours) = (repository(&sb, "git"), repository(&sb, "ours"));
    for dir in [&theirs, &ours] {
        git_ok(dir, &["switch", "-q", "-c", "links"]);
        make(dir);
        git_ok(dir, &["add", "."]);
        git_dated_ok(dir, T0 + 120, &["commit", "-q", "-m", "links"]);
        git_ok(dir, &["switch", "-q", "main"]);
    }
    for (branch, there) in [("links", true), ("main", false)] {
        git_ok(&theirs, &["switch", "-q", branch]);
        let notices = switch_branch_with_notices(&native(), &location(&ours), branch, &Cancel::new()).expect(branch);
        assert!(notices.is_empty(), "{notices:?}");
        assert_eq!(state(&ours), state(&theirs), "{branch} (right: Git's)");
        assert_eq!(state(&ours).0.iter().all(Option::is_some), there);
        if there {
            // the same links, made again: their stat data no longer vouches for them, so the target is compared
            make(&theirs);
            make(&ours);
        }
    }
}
