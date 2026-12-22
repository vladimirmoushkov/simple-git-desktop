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
